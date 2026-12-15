mod arithmetic;
mod arity;
mod bodies;
mod calls;
mod checkpoint;
pub use checkpoint::Checkpoint;
/// LLVM Code Generation for Clorus
mod closures;
mod core_calls;
mod declarations;
mod ffi_calls;
mod functions;
mod go_plan;
mod go_machine;
mod patterns;
mod quotes;
mod rust_library;
mod rust_methods;
mod symbols;
#[cfg(test)]
mod tests;

use clorus_syntax::{Expr, Pattern};
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{
    BasicMetadataValueEnum, FloatValue, FunctionValue, GlobalValue, PhiValue, PointerValue,
};
use inkwell::AddressSpace;
use inkwell::IntPredicate;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

// Import namespace context
use crate::namespace_context::NamespaceContext;
use symbols::Symbols;

/// Rust FFI library metadata
#[derive(Debug, Clone)]
pub struct RustLibrary {
    pub name: String,
    pub functions: Vec<RustFunction>,
}

#[derive(Debug, Clone)]
pub struct RustFunction {
    pub name: String,
    pub params: Vec<RustParam>,
    pub return_type: String,
}

#[derive(Debug, Clone)]
pub struct RustParam {
    pub name: String,
    pub type_name: String,
}

/// A recur target: the innermost `loop`, or the function body (see
/// `bodies.rs`).
#[derive(Clone)]
struct LoopContext<'ctx> {
    /// Where `recur` jumps.
    loop_start: BasicBlock<'ctx>,
    /// One phi per binding, carrying its current value: the loop's
    /// bindings, or the function's parameters (its rest seq last).
    phi_nodes: Vec<PhiValue<'ctx>>,
    /// How many `owned_locals` were bound outside the target: `recur`
    /// releases the ones after them.
    owned_depth: usize,
    /// `recur_barriers` at the target: `recur` may not cross another.
    barrier_depth: usize,
    /// `temporaries` at the target: more means `recur` is in an argument.
    temporaries: usize,
    /// Set when some `recur` jumps here.
    recurred: std::rc::Rc<std::cell::Cell<bool>>,
}

/// Where a raised exception goes: store it in `slot`, branch to `block`.
#[derive(Clone, Copy)]
pub(super) struct ExceptionTarget<'ctx> {
    function: FunctionValue<'ctx>,
    slot: PointerValue<'ctx>,
    block: inkwell::basic_block::BasicBlock<'ctx>,
    /// How many `temporaries` were pending when the target was made: a
    /// raise to it releases the ones after them.
    temporaries: usize,
}

pub struct CodeGen<'ctx> {
    context: &'ctx Context,
    module: Module<'ctx>,
    builder: Builder<'ctx>,
    /// Symbol table mapping variable names to their alloca pointers (local variables)
    variables: HashMap<String, PointerValue<'ctx>>,
    /// Global variables defined with (def ...)
    globals: Symbols<GlobalValue<'ctx>>,
    /// Function table mapping function names to their LLVM functions
    functions: Symbols<FunctionValue<'ctx>>,
    /// Function signature metadata for direct-call argument shaping
    /// Maps function name -> (fixed_param_count, has_rest_param)
    function_signatures: HashMap<String, (usize, bool)>,
    /// Uniform call-frame adapters for compiler-generated functions.
    /// Direct calls keep using `functions`; values passed through locals or
    /// higher-order APIs use these adapters instead.
    function_call_frames: Symbols<FunctionValue<'ctx>>,
    /// Rust FFI libraries available for use
    rust_libraries: HashMap<String, RustLibrary>,
    /// Namespace context for symbol resolution
    namespace: NamespaceContext,
    /// Sanitized module prefix for generated internal symbols.
    generated_symbol_prefix: String,
    /// Counter for generating unique lambda names
    lambda_counter: usize,
    /// Current loop context (for loop/recur)
    loop_context: Option<LoopContext<'ctx>>,
    /// Slots of the `let` and `letfn` locals in scope, which their scope
    /// owns, innermost last.
    owned_locals: Vec<PointerValue<'ctx>>,
    /// How many forms that `recur` may not cross (`try`, `binding`,
    /// `dosync`) enclose the code being compiled, in this function.
    recur_barriers: usize,
    /// Owned argument values awaiting the call that borrows them, innermost
    /// last (see `compile_argument`).
    temporaries: Vec<PointerValue<'ctx>>,
    /// Forward declared functions (from declare form) - allows mutual recursion
    forward_declarations: HashSet<String>,
    /// Innermost-last stack of exception targets (see `raise_if_exception`).
    exception_handlers: Vec<ExceptionTarget<'ctx>>,
    /// Per-function exit that returns a raised exception to the caller.
    function_exception_exits: HashMap<FunctionValue<'ctx>, ExceptionTarget<'ctx>>,
    /// Namespaces provided by .clip packages (Phase 4)
    clip_namespaces: HashSet<String>,
    /// Compilation start time for timeout detection
    compile_start: Instant,
    /// Compilation timeout duration
    compile_timeout: Duration,
    /// Number of expressions compiled (for progress tracking)
    expr_count: usize,
    /// Lazy global init function for top-level defs in REPL/JIT
    global_init_fn: Option<FunctionValue<'ctx>>,
    global_init_block: Option<BasicBlock<'ctx>>,
    /// Symbols defined in modules already finished by `take_module`. A
    /// redefinition gets a fresh symbol, so it doesn't clash at link time
    /// with the earlier definition, which code compiled before it keeps
    /// calling (as LLVM renames a duplicate within one module).
    finished_symbols: HashSet<String>,
}

impl<'ctx> CodeGen<'ctx> {
    fn sanitize_symbol_fragment(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        for ch in input.chars() {
            if ch.is_ascii_alphanumeric() {
                out.push(ch);
            } else {
                out.push('_');
            }
        }

        if out.is_empty() {
            "module".to_string()
        } else {
            out
        }
    }

    /// True if `name` is a namespace/alias-qualified reference (`ns/sym`),
    /// as opposed to a bare symbol. A plain `.contains('/')` check is wrong
    /// here: the bare symbol `/` (division) trivially "contains" a slash
    /// without being qualified by anything, so every qualified-name check in
    /// this file must special-case it rather than repeat the mistake.
    fn is_qualified_name(name: &str) -> bool {
        name.contains('/') && name != "/"
    }

    fn next_generated_name(&mut self, kind: &str) -> String {
        let name = format!(
            "__clorus_{}_{}_{}",
            self.generated_symbol_prefix, kind, self.lambda_counter
        );
        self.lambda_counter += 1;
        name
    }

    pub fn new(context: &'ctx Context, module_name: &str) -> Self {
        let module = context.create_module(module_name);
        let builder = context.create_builder();

        let mut codegen = CodeGen {
            context,
            module,
            builder,
            variables: HashMap::new(),
            globals: Symbols::default(),
            functions: Symbols::default(),
            function_signatures: HashMap::new(),
            function_call_frames: Symbols::default(),
            rust_libraries: HashMap::new(),
            namespace: NamespaceContext::default_namespace(),
            generated_symbol_prefix: Self::sanitize_symbol_fragment(module_name),
            lambda_counter: 0,
            loop_context: None,
            owned_locals: Vec::new(),
            recur_barriers: 0,
            temporaries: Vec::new(),
            forward_declarations: HashSet::new(),
            exception_handlers: Vec::new(),
            function_exception_exits: HashMap::new(),
            clip_namespaces: HashSet::new(),
            compile_start: Instant::now(),
            compile_timeout: Duration::from_secs(60), // 60 second default timeout
            expr_count: 0,
            global_init_fn: None,
            global_init_block: None,
            finished_symbols: HashSet::new(),
        };

        // Declare runtime functions
        codegen.declare_runtime_functions();

        // Declare core library functions (I/O, etc.)
        codegen.declare_core_functions();

        codegen
    }

    /// Ensure a valid insertion block for top-level expressions (REPL/JIT).
    fn ensure_global_init_block(&mut self) {
        if self.builder.get_insert_block().is_some() {
            return;
        }

        if self.global_init_fn.is_none() {
            let value_ptr_type = self.context.ptr_type(AddressSpace::default());
            let fn_type = value_ptr_type.fn_type(&[], false);
            let func = self
                .module
                .add_function("__clorus_global_init", fn_type, None);
            let entry = self.context.append_basic_block(func, "entry");
            self.global_init_fn = Some(func);
            self.global_init_block = Some(entry);
        }

        if let Some(block) = self.global_init_block {
            self.builder.position_at_end(block);
        }
    }

    /// Finalize the lazy global init block by adding a return if needed.
    pub fn finalize_global_init(&mut self) {
        if let Some(block) = self.global_init_block {
            if block.get_terminator().is_none() {
                let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                self.builder.position_at_end(block);
                let _ = self
                    .builder
                    .build_return(Some(&value_ptr_type.const_null()));
            }
        }
    }

    /// The compiled function a direct call to `name` with `arg_count`
    /// arguments goes to: the matching fixed arity, else a variadic arity
    /// that accepts that many, else -- only when `name` has no arity
    /// variants -- its single function. `Ok(None)` when `name` defines
    /// nothing; an error when it has arities but none accepts the call.
    fn resolve_static_function(
        &self,
        name: &str,
        arg_count: usize,
    ) -> Result<Option<(String, FunctionValue<'ctx>)>, String> {
        let fixed = format!("{}_arity_{}", name, arg_count);
        if let Some(f) = self.functions.get(&fixed, &self.module) {
            return Ok(Some((fixed, f)));
        }
        if let Some(variadic) = self.find_variadic_arity_variant(name, arg_count) {
            return match self.functions.get(&variadic, &self.module) {
                Some(f) => Ok(Some((variadic, f))),
                None => Err(format!("Undefined variadic function variant: {variadic}")),
            };
        }
        if self.has_any_arity_variants(name) {
            return Err(format!("Arity mismatch: function '{}' has no {}-arity variant", name, arg_count));
        }
        Ok(self.functions.get(name, &self.module).map(|f| (name.to_string(), f)))
    }

    /// A direct call of the compiled function `function` (registered as
    /// `resolved_name`) with `arg_values`, the arguments pending since `mark`:
    /// a variadic function gets its extra arguments as one rest seq, and
    /// every function a null environment. The arguments are released once
    /// the call returns.
    fn compile_static_call(
        &mut self,
        mark: usize,
        resolved_name: &str,
        function: FunctionValue<'ctx>,
        mut arg_values: Vec<PointerValue<'ctx>>,
    ) -> Result<PointerValue<'ctx>, String> {
        // The signature is keyed by the registered name, never by
        // `function.get_name()`: LLVM renames a global that collides with
        // one already in the module, and that name was never registered.
        if let Some((fixed_params, has_rest)) = self.function_signatures.get(resolved_name).copied() {
            if has_rest {
                if arg_values.len() < fixed_params {
                    return Err(format!(
                        "Arity mismatch: function '{}' expects at least {} argument(s), got {}",
                        resolved_name,
                        fixed_params,
                        arg_values.len()
                    ));
                }
                let rest_vec = self.build_rest_args(&arg_values[fixed_params..])?;
                self.hold_temporary(rest_vec);
                arg_values.truncate(fixed_params);
                arg_values.push(rest_vec);
            } else if arg_values.len() != fixed_params {
                return Err(format!(
                    "Arity mismatch: function '{}' expects {}, got {}",
                    resolved_name,
                    fixed_params,
                    arg_values.len()
                ));
            }
        }
        arg_values.push(self.context.ptr_type(AddressSpace::default()).const_null());
        let call_args: Vec<BasicMetadataValueEnum> = arg_values.iter().map(|v| (*v).into()).collect();
        let result = self
            .builder
            .build_call(function, &call_args, "call")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();
        self.release_arguments(mark)?;
        Ok(result)
    }

    /// The namespace the startup stdlib (core.clr) is compiled into: it has
    /// no `ns` form, so its definitions live in the root namespace.
    pub(super) const CORE_NAMESPACE: &'static str = "user";

    /// Runtime primitives the stdlib is written on. `(__clorus_x a b)`
    /// calls the named runtime function with its arguments and returns its
    /// result; nothing else is special about them. Add a row here (and the
    /// runtime function) rather than a hand-written compiler case.
    /// Protocol and type forms are rewritten by `clorus_syntax::protocols`
    /// before code generation; reaching one here is a compiler bug.
    const UNLOWERED_PROTOCOLS: &'static str =
        "internal error: protocol and type forms must be lowered before code generation";

    /// `(f args)` -> `f` called with the items of `args`: `apply`.
    pub(super) const APPLY_PRIMITIVE: &'static str = "__clorus_apply";

    pub(super) const RUNTIME_PRIMITIVES: &'static [(&'static str, &'static str, usize)] = &[
        (Self::APPLY_PRIMITIVE, "clorus_apply", 2),
        // () -> values allocated and not freed (debug-rc builds), else nil
        ("__clorus_live_values", "clorus_debug_live_values", 0),
        // (args) -> readable forms joined by spaces: pr-str, pr, prn
        ("__clorus_pr_str", "clorus_pr_str_args", 1),
        // (timeout-ms agent) -> whether its actions finished in time
        ("__clorus_await_for", "clorus_await_for", 2),
        // (args) -> display forms joined by spaces: print-str, print
        ("__clorus_print_str", "clorus_print_str_args", 1),
        // (args vector) -> str, print and println of the arguments
        ("__clorus_str_vec", "clorus_str", 1),
        ("__clorus_print_vec", "clorus_print_variadic", 1),
        ("__clorus_println_vec", "clorus_println_variadic", 1),
        // (string) -> writes it to stdout as is, no newline
        ("__clorus_write_out", "clorus_print", 1),
        // () -> flushes stdout
        ("__clorus_flush", "clorus_flush", 0),
        // Exact integer division and absolute value: quot, rem, abs
        ("__clorus_quot", "clorus_quot", 2),
        ("__clorus_rem", "clorus_rem", 2),
        ("__clorus_abs", "clorus_abs", 1),
        // Bit operations: longs only
        ("__clorus_bit_and", "clorus_bit_and", 2),
        ("__clorus_bit_or", "clorus_bit_or", 2),
        ("__clorus_bit_xor", "clorus_bit_xor", 2),
        ("__clorus_bit_not", "clorus_bit_not", 1),
        ("__clorus_bit_shift_left", "clorus_bit_shift_left", 2),
        ("__clorus_bit_shift_right", "clorus_bit_shift_right", 2),
        ("__clorus_unsigned_bit_shift_right", "clorus_unsigned_bit_shift_right", 2),
        // Protocols (see clorus_syntax::protocols)
        ("__clorus_protocol_extend", "clorus_protocol_extend", 3),
        ("__clorus_protocol_invoke", "clorus_protocol_invoke", 2),
        ("__clorus_protocol_satisfies", "clorus_protocol_satisfies", 2),
        ("__clorus_protocol_extends", "clorus_protocol_extends", 2),
        // Types: class, instance?
        ("__clorus_type_name", "clorus_type_name", 1),
        ("__clorus_instance_of", "clorus_instance_of", 2),
        ("__clorus_define_type", "clorus_define_type", 5),
        ("__clorus_new_instance", "clorus_new_instance", 2),
        // Atoms
        ("__clorus_compare_and_set", "clorus_compare_and_set", 3),
        ("__clorus_identical", "clorus_identical", 2),
        // delay, promise, future, volatile! (see clorus_runtime::deferred)
        ("__clorus_delay_new", "clorus_delay_new", 1),
        ("__clorus_promise_new", "clorus_promise_new", 0),
        ("__clorus_promise_deliver", "clorus_promise_deliver", 2),
        ("__clorus_future_new", "clorus_future_new", 1),
        ("__clorus_future_cancel", "clorus_future_cancel", 1),
        ("__clorus_future_cancelled", "clorus_future_cancelled", 1),
        ("__clorus_volatile_new", "clorus_volatile_new", 1),
        ("__clorus_vreset", "clorus_vreset", 2),
        ("__clorus_deref_timeout", "clorus_deref_timeout", 3),
        ("__clorus_realized", "clorus_realized", 1),
        ("__clorus_deferred_kind", "clorus_deferred_kind", 1),
        // Regular expressions (see clorus_runtime::regex)
        ("__clorus_re_pattern", "clorus_re_pattern", 1),
        ("__clorus_re_find", "clorus_re_find", 2),
        ("__clorus_re_matches", "clorus_re_matches", 2),
        ("__clorus_re_seq", "clorus_re_seq", 2),
        // clojure.string (see clorus_runtime::text and stdlib/clorus/string.clr)
        ("__clorus_text_upper_case", "clorus_text_upper_case", 1),
        ("__clorus_text_lower_case", "clorus_text_lower_case", 1),
        ("__clorus_text_trim", "clorus_text_trim", 2),
        ("__clorus_text_contains", "clorus_text_contains", 3),
        ("__clorus_text_index_of", "clorus_text_index_of", 3),
        ("__clorus_text_last_index_of", "clorus_text_last_index_of", 3),
        ("__clorus_text_split", "clorus_text_split", 3),
        ("__clorus_text_replace", "clorus_text_replace", 4),
        ("__clorus_text_join", "clorus_join", 2),
        // Hierarchies
        ("derive", "clorus_derive", 2),
        ("underive", "clorus_underive", 2),
        ("assoc-in", "clorus_map_assoc_in", 3),
        // Reduced values are kernel control markers consumed by reduce.
        // The public `reduced` wrapper delegates to this explicit
        // intrinsic, keeping one canonical runtime representation.
        ("__clorus_reduced", "clorus_reduced", 1),
        ("first", "clorus_first", 1),
        ("rest", "clorus_rest", 1),
        ("seq", "clorus_seq", 1),
        ("last", "clorus_last", 1),
        ("empty", "clorus_empty", 1),
        // Internal stdlib primitive: construct one sequence step while
        // preserving a lazy tail. It is deliberately not public API.
        ("__clorus_seq_cons", "clorus_seq_cons", 2),
        // Builtins that are variadic, or whose arguments differ from the
        // runtime's (merge, interleave, interpose), have their own lowering;
        // keys and vals are core.clr functions, which check the argument.
        ("parents", "clorus_parents", 1),
        ("ancestors", "clorus_ancestors", 1),
        ("descendants", "clorus_descendants", 1),
        // File and TCP I/O: failures are exception values. stdlib net.clr
        // builds the higher-level API on the TCP ones.
        ("slurp", "clorus_slurp", 1),
        ("spit", "clorus_spit", 2),
        ("tcp-listen", "clorus_tcp_listen", 1),
        ("tcp-connect", "clorus_tcp_connect", 2),
        ("tcp-accept", "clorus_tcp_accept", 1),
        ("tcp-read", "clorus_tcp_read", 2),
        ("tcp-write", "clorus_tcp_write", 2),
        ("tcp-close", "clorus_tcp_close", 1),
    ];

    pub(super) fn runtime_primitive(func: &str) -> Option<(&'static str, usize)> {
        Self::RUNTIME_PRIMITIVES
            .iter()
            .find(|(name, _, _)| *name == func)
            .map(|(_, runtime, arity)| (*runtime, *arity))
    }

    /// Core functions the compiler compiles itself.
    const CORE_FUNCTIONS: &'static [&'static str] = &[
        "slurp",
        "spit",
        "get",
        "nth",
        "first",
        "rest",
        "last",
        "count",
        "empty",
        "inc",
        "dec",
        "zero?",
        "list",
        "conj",
        "cons",
        "disj",
        "contains?",
        "concat",
        "assoc",
        "dissoc",
        "meta",
        "with-meta",
        "vary-meta",
        "reset-meta!",
        "alter-meta!",
        "var",
        // Hierarchy
        "derive",
        "underive",
        "isa?",
        "parents",
        "ancestors",
        "descendants",
        // Protocol introspection
        // Agent operations
        "agent",
        "send",
        "await",
        "agent-error",
        // Atom operations
        "atom",
        "reset!",
        "swap!",
        // STM / refs
        "ref",
        "ref-set",
        "alter",
        "commute",
        "ensure",
        // Channel operations (CSP)
        "chan",
        ">!!",
        "<!!",
        "<!",
        ">!",
        "alts!",
        "close!",
        "alts!!",
        // Go blocks
        "go",
        // String operations
        "str",
        "subs",
        "compare",
        "__clorus_compare_values",
        "__clorus_conj",
        "__clorus_seq_cons",
        "gensym",
        "string?",
        "char?",
        "keyword",
        "symbol",
        "name",
        "namespace",
        // Type predicates (public)
        "string?",
        "number?",
        "vector?",
        "list?",
        "map?",
        "set?",
        "keyword?",
        "symbol?",
        "nil?",
        "boolean?",
        "bool?",
        "seq?",
        "coll?",
        "fn?",
        // Type predicates (internal runtime-backed helpers for stdlib wrappers)
        "__clorus_is_string",
        "__clorus_is_char",
        "__clorus_is_number",
        "__clorus_is_vector",
        "__clorus_is_list",
        "__clorus_is_map",
        "__clorus_is_set",
        "__clorus_is_keyword",
        "__clorus_is_symbol",
        "__clorus_is_nil",
        "__clorus_is_bool",
        "__clorus_is_seq",
        "__clorus_is_coll",
        "__clorus_is_fn",
        "__clorus_reduced",
        "lazy-seq",
        "seq",
        // Collection helpers
        "get-in",
        "assoc-in",
        "update-in",
        "interleave",
        "interpose",
        // These public APIs are dispatched here only to rewrite them to
        // their source-level lazy state machines in `compile_core_call`.
        // They are not runtime builtins.
        "distinct",
        "dedupe",
        // I/O operations
        "print",
        "println",
        // TCP socket primitives
        "tcp-listen",
        "tcp-connect",
        "tcp-accept",
        "tcp-read",
        "tcp-write",
        "tcp-close",
    ];

    fn is_core_function(&self, func: &str) -> bool {
        if Self::runtime_primitive(func).is_some()
            || func == clorus_syntax::parser::DEFONCE_VALUE
            || func == clorus_syntax::protocols::NS_CLASS_PREFIX
            || func == clorus_syntax::protocols::NS_QUALIFIED
        {
            return true;
        }
        Self::CORE_FUNCTIONS.contains(&func)
    }

    /// Set the namespace context
    pub fn set_namespace(&mut self, namespace: NamespaceContext) {
        self.namespace = namespace;
    }

    /// Get the current namespace context
    pub fn get_namespace(&self) -> &NamespaceContext {
        &self.namespace
    }

    /// Get mutable namespace context
    pub fn get_namespace_mut(&mut self) -> &mut NamespaceContext {
        &mut self.namespace
    }

    /// Set compilation timeout duration
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.compile_timeout = timeout;
    }

    /// Reset compilation timer (call when starting a new compilation unit)
    pub fn reset_timer(&mut self) {
        self.compile_start = Instant::now();
        self.expr_count = 0;
    }

    /// Check if compilation has exceeded timeout
    /// Returns error if timeout exceeded
    fn check_timeout(&self) -> Result<(), String> {
        let elapsed = self.compile_start.elapsed();
        if elapsed > self.compile_timeout {
            return Err(format!(
                "Compilation timeout after {} seconds.\n\
                 Compiled {} expressions before timeout.\n\
                 Possible infinite loop during compilation or overly complex code.\n\
                 Hint: Check for infinite recursion or simplify complex expressions.",
                elapsed.as_secs(),
                self.expr_count
            ));
        }
        Ok(())
    }


    /// A stack slot for a Value* local; see `entry_alloca`.
    fn create_entry_block_alloca(&self, name: &str) -> PointerValue<'ctx> {
        self.entry_alloca(self.context.ptr_type(AddressSpace::default()), name)
    }

    /// A stack slot of type `ty` in the current function's entry block. A
    /// slot allocated where code runs repeatedly (in a loop, or before each
    /// call) would take new stack space every time; in the entry block it is
    /// one slot per call of the function, which each use overwrites.
    /// `verify_static_allocas` checks that every fixed-size slot is here.
    pub(super) fn entry_alloca<T: inkwell::types::BasicType<'ctx>>(&self, ty: T, name: &str) -> PointerValue<'ctx> {
        let builder = self.context.create_builder();
        let function = self
            .builder
            .get_insert_block()
            .and_then(|block| block.get_parent())
            .expect("a stack slot is allocated inside a function");
        let entry = function.get_first_basic_block().expect("a function being compiled has an entry block");
        match entry.get_first_instruction() {
            Some(first) => builder.position_before(&first),
            None => builder.position_at_end(entry),
        }
        builder.build_alloca(ty, name).expect("alloca in the entry block")
    }

    /// If the given value is a Var, auto-deref to its root value.
    /// Symbol reads should behave as var dereference by default.
    fn maybe_deref_var_value(
        &mut self,
        val_ptr: PointerValue<'ctx>,
        label: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let deref_fn = self
            .module
            .get_function("clorus_deref_var_value")
            .ok_or("clorus_deref_var_value not declared")?;
        let result = self
            .builder
            .build_call(deref_fn, &[val_ptr.into()], &format!("{}_deref_var", label))
            .unwrap();
        Ok(result
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value())
    }

    /// Invoke a runtime function value when the callee is an expression
    /// rather than a statically resolvable symbol, such as `((juxt inc dec) 3)`.
    /// Releases the arguments pending since `mark`, which include the callee
    /// when this code owns it, once the call returns.
    fn compile_function_value_call(
        &mut self,
        mark: usize,
        function_value: PointerValue<'ctx>,
        args: &[Expr],
        label: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
        let arg_values = self.compile_arguments(args)?;

        let args_array_ptr = if arg_values.is_empty() {
            self.context.ptr_type(AddressSpace::default()).const_null()
        } else {
            let array_type = value_ptr_type.array_type(arg_values.len() as u32);
            let array_alloca = self.entry_alloca(array_type, &format!("{}_args", label));

            for (index, arg_value) in arg_values.iter().enumerate() {
                let element_ptr = unsafe {
                    self.builder
                        .build_gep(
                            array_type,
                            array_alloca,
                            &[
                                self.context.i32_type().const_zero(),
                                self.context.i32_type().const_int(index as u64, false),
                            ],
                            &format!("{}_arg_{}", label, index),
                        )
                        .unwrap()
                };
                self.builder.build_store(element_ptr, *arg_value).unwrap();
            }

            self.builder
                .build_pointer_cast(
                    array_alloca,
                    self.context.ptr_type(AddressSpace::default()),
                    &format!("{}_args_cast", label),
                )
                .unwrap()
        };

        let function_call_fn = self
            .module
            .get_function("clorus_function_call")
            .ok_or("clorus_function_call not declared")?;
        let arg_count = self.context.i32_type().const_int(arg_values.len() as u64, false);
        let call_result = self
            .builder
            .build_call(
                function_call_fn,
                &[function_value.into(), args_array_ptr.into(), arg_count.into()],
                label,
            )
            .unwrap();
        self.release_arguments(mark)?;

        Ok(call_result
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value())
    }

    /// Whether `expr` evaluates to a value borrowed from where it is stored,
    /// rather than one this code owns. Only reads of locals (and `set!`,
    /// which yields the place it assigned) borrow: a global's value is read
    /// retained, since another thread may replace it, and every other form
    /// builds or returns an owned value. An `if` borrows only when both
    /// branches do; when one does and the other owns, the `if` retains the
    /// borrowed branch, so its result is owned either way. Decided in the
    /// scope where `expr` is evaluated.
    pub(super) fn borrows(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Symbol(name) => self.variables.contains_key(name),
            Expr::SetBang { .. } => true,
            Expr::If { then_branch, else_branch, .. } => self.borrows(then_branch) && self.borrows(else_branch),
            Expr::Do { exprs } => exprs.last().is_some_and(|last| self.borrows(last)),
            _ => false,
        }
    }

    /// Make `value`, the result of `source_expr`, owned: retain it when the
    /// expression borrows it (see `borrows`). Where a value outlives the
    /// expression -- bound by `let` or `loop`, passed to `recur`, returned
    /// from a function or scope -- it must be owned, or its eventual release
    /// takes a reference the code never had.
    pub(super) fn retain_if_bare_symbol_alias(
        &mut self,
        source_expr: &Expr,
        value: PointerValue<'ctx>,
    ) -> Result<(), String> {
        if self.borrows(source_expr) {
            let retain_fn = self
                .module
                .get_function("clorus_retain")
                .ok_or("clorus_retain not declared")?;
            self.builder
                .build_call(retain_fn, &[value.into()], "retain_alias")
                .unwrap();
        }
        Ok(())
    }

    /// Run `expr` for its effects: its value, unused, is released.
    pub(super) fn compile_discarded(&mut self, expr: &Expr) -> Result<(), String> {
        let value = self.compile_expr(expr)?;
        let reachable = self.builder.get_insert_block().and_then(|b| b.get_terminator()).is_none();
        if reachable && !self.borrows(expr) {
            self.release_value(value)?;
        }
        Ok(())
    }

    /// Compile an expression to a Value*.
    ///
    /// Exceptions are values tagged `Exception`. Any expression that can
    /// raise one (a call, `throw`, `try` without a matching catch, `deref`)
    /// is followed by a check that transfers control to the innermost
    /// handler, so an exception never flows onward as an ordinary argument.
    pub fn compile_expr(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        // As in Clojure, `recur` may not jump out of a form that must run
        // code on the way out (see `compile_recur`).
        let barrier = usize::from(matches!(expr, Expr::Try { .. } | Expr::Binding { .. } | Expr::Dosync { .. }));
        self.recur_barriers += barrier;
        let value = self.compile_expr_inner(expr);
        self.recur_barriers -= barrier;
        let value = value?;
        let can_raise = matches!(
            expr,
            Expr::Call { .. } | Expr::Throw { .. } | Expr::Try { .. } | Expr::Deref { .. }
        ) || matches!(expr, Expr::List(items) if !items.is_empty());
        if can_raise {
            self.raise_if_exception(value);
        }
        Ok(value)
    }

    /// Branch to the innermost exception target when `value` is an
    /// exception: the enclosing `try` in this function, or else an exit that
    /// returns the exception to the caller. Functions that do not return a
    /// Value* (such as `main`) have no exception exit and are left as-is.
    pub(super) fn raise_if_exception(&mut self, value: PointerValue<'ctx>) {
        let Some(block) = self.builder.get_insert_block() else { return };
        if block.get_terminator().is_some() {
            return;
        }
        let Some(function) = block.get_parent() else { return };
        let Some(target) = self.current_exception_target() else { return };

        let i8_type = self.context.i8_type();
        let null = self.context.ptr_type(AddressSpace::default()).const_null();
        let check_tag = self.context.append_basic_block(function, "exc_check_tag");
        let raise = self.context.append_basic_block(function, "exc_raise");
        let cont = self.context.append_basic_block(function, "exc_cont");

        let is_null = self
            .builder
            .build_int_compare(IntPredicate::EQ, value, null, "exc_is_null")
            .unwrap();
        self.builder.build_conditional_branch(is_null, cont, check_tag).unwrap();

        self.builder.position_at_end(check_tag);
        let offset = self.context.i64_type().const_int(clorus_runtime::value::VALUE_TAG_OFFSET as u64, false);
        let tag_ptr = unsafe { self.builder.build_gep(i8_type, value, &[offset], "exc_tag_ptr") }.unwrap();
        let tag = self.builder.build_load(i8_type, tag_ptr, "exc_tag").unwrap().into_int_value();
        let exception_tag = i8_type.const_int(clorus_runtime::value::ValueTag::Exception as u64, false);
        let is_exception = self
            .builder
            .build_int_compare(IntPredicate::EQ, tag, exception_tag, "exc_is_exception")
            .unwrap();
        self.builder.build_conditional_branch(is_exception, raise, cont).unwrap();

        self.builder.position_at_end(raise);
        self.release_pending(target.temporaries, self.temporaries.len());
        self.builder.build_store(target.slot, value).unwrap();
        self.builder.build_unconditional_branch(target.block).unwrap();

        self.builder.position_at_end(cont);
    }

    fn release_locals(
        &self,
        release_fn: FunctionValue<'ctx>,
        value_ptr_type: inkwell::types::PointerType<'ctx>,
        locals: &[(String, PointerValue<'ctx>)],
    ) {
        for (name, slot) in locals {
            let value = self
                .builder
                .build_load(value_ptr_type, *slot, &format!("{name}_cleanup"))
                .unwrap()
                .into_pointer_value();
            self.builder
                .build_call(release_fn, &[value.into()], &format!("release_{name}"))
                .unwrap();
        }
    }

    /// Emit the block for an unwind handler pushed with
    /// `push_exception_handler` (and already popped): run `cleanup`, then
    /// pass the exception to the next target outward. In a function with no
    /// exception exit the exception instead becomes the form's value: the
    /// block branches to `merge` and is recorded in `incoming`.
    pub(super) fn emit_unwind(
        &mut self,
        unwind: ExceptionTarget<'ctx>,
        merge: BasicBlock<'ctx>,
        incoming: &mut Vec<(PointerValue<'ctx>, BasicBlock<'ctx>)>,
        cleanup: impl FnOnce(&mut Self),
    ) {
        self.builder.position_at_end(unwind.block);
        let ptr = self.context.ptr_type(AddressSpace::default());
        let exception = self
            .builder
            .build_load(ptr, unwind.slot, "unwinding")
            .unwrap()
            .into_pointer_value();
        cleanup(self);
        match self.current_exception_target() {
            Some(next) => {
                // Arguments pending outside this handler belong to calls the
                // exception abandons.
                self.release_pending(next.temporaries, unwind.temporaries);
                self.builder.build_store(next.slot, exception).unwrap();
                self.builder.build_unconditional_branch(next.block).unwrap();
            }
            None => {
                self.builder.build_unconditional_branch(merge).unwrap();
                incoming.push((exception, self.builder.get_insert_block().unwrap()));
            }
        }
    }

    /// The innermost exception target for the function being compiled.
    fn current_exception_target(&mut self) -> Option<ExceptionTarget<'ctx>> {
        let function = self.builder.get_insert_block()?.get_parent()?;
        match self.exception_handlers.last() {
            Some(handler) if handler.function == function => Some(*handler),
            _ => self.function_exception_exit(function),
        }
    }

    /// The block that returns a raised exception from `function`, created on
    /// first use. None when the function does not return a Value*.
    fn function_exception_exit(&mut self, function: FunctionValue<'ctx>) -> Option<ExceptionTarget<'ctx>> {
        if let Some(exit) = self.function_exception_exits.get(&function) {
            return Some(*exit);
        }
        let returns_value = matches!(
            function.get_type().get_return_type(),
            Some(inkwell::types::BasicTypeEnum::PointerType(_))
        );
        if !returns_value {
            return None;
        }
        let saved = self.builder.get_insert_block();
        let slot = self.create_entry_block_alloca("__exception");
        let block = self.context.append_basic_block(function, "exc_return");
        self.builder.position_at_end(block);
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let raised = self.builder.build_load(ptr_type, slot, "exc_raised").unwrap();
        self.builder.build_return(Some(&raised)).unwrap();
        if let Some(saved) = saved {
            self.builder.position_at_end(saved);
        }
        let exit = ExceptionTarget { function, slot, block, temporaries: 0 };
        self.function_exception_exits.insert(function, exit);
        Some(exit)
    }

    /// Push a handler for the current function; raises inside jump to the
    /// returned block, where the exception can be loaded from `slot`.
    pub(super) fn push_exception_handler(&mut self, name: &str) -> ExceptionTarget<'ctx> {
        let function = self
            .builder
            .get_insert_block()
            .and_then(|b| b.get_parent())
            .expect("exception handler outside a function");
        let slot = self.create_entry_block_alloca("__exception");
        let block = self.context.append_basic_block(function, name);
        let target = ExceptionTarget { function, slot, block, temporaries: self.temporaries.len() };
        self.exception_handlers.push(target);
        target
    }

    fn compile_expr_inner(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        // Check for compilation timeout
        self.check_timeout()?;

        // Increment expression counter for progress tracking
        self.expr_count += 1;

        // Ensure we have an insertion point for top-level expressions (REPL/JIT).
        self.ensure_global_init_block();

        // Show progress every 100 expressions (disabled for cleaner output)
        // Uncomment for debugging large compilations
        // if self.expr_count % 100 == 0 {
        //     let elapsed = self.compile_start.elapsed();
        //     eprintln!("   [PROGRESS] Compiled {} expressions ({:.1}s elapsed)",
        //              self.expr_count, elapsed.as_secs_f32());
        // }

        match expr {
            Expr::Long(n) => {
                // Box long integer into Value* using clorus_value_long
                let value_long_fn = self
                    .module
                    .get_function("clorus_value_long")
                    .ok_or("clorus_value_long not declared")?;
                let long_val = self.context.i64_type().const_int(*n as u64, false);
                let result = self
                    .builder
                    .build_call(value_long_fn, &[long_val.into()], "value_long")
                    .unwrap();
                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            Expr::Double(n) => {
                // Box double into Value* using clorus_value_double
                let float_val = self.context.f64_type().const_float(*n);
                Ok(self.box_number(float_val))
            }

            Expr::Symbol(name) => {
                // Variable reference - check LOCALS first (to allow shadowing), then globals, then functions
                // Variables now store Value* instead of f64

                // First, try to resolve qualified names (namespace/var or alias/var)
                // Globals are now namespace-mangled like functions
                let resolved_name = if Self::is_qualified_name(name) {
                    let parts: Vec<&str> = name.split('/').collect();
                    if parts.len() == 2 {
                        let namespace_or_alias = parts[0];
                        let var_name = parts[1];

                        // Resolve alias to actual namespace
                        let resolved_namespace = self
                            .namespace
                            .aliases
                            .get(namespace_or_alias)
                            .map(|s| s.as_str())
                            .unwrap_or(namespace_or_alias);

                        // const/PADDING-SMALL with const=utils.constants
                        // -> clorus_utils_constants_PADDING_SMALL
                        self.qualified_target(resolved_namespace, var_name)
                    } else {
                        name.clone()
                    }
                } else {
                    // Unqualified name - first honor :refer/:rename imports, then current namespace
                    if let Some(binding) = self.namespace.imports.get(name) {
                        Self::qualified_symbol(&binding.namespace, &binding.symbol)
                    } else {
                        // As clojure.core is referred into every namespace:
                        // a name not defined here is the core definition.
                        let own = Self::mangle_symbol(&self.namespace.current, &name);
                        let core = Self::mangle_symbol(Self::CORE_NAMESPACE, &name);
                        if !self.globals.contains_key(&own) && self.globals.contains_key(&core) {
                            core
                        } else {
                            own
                        }
                    }
                };

                // BUGFIX: Check LOCALS first to allow shadowing of globals
                // Locals are never namespace-mangled (always use simple name)
                if let Some(ptr) = self.variables.get(name) {
                    // Load Value* from local variable
                    let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                    let val = self.builder.build_load(value_ptr_type, *ptr, name).unwrap();
                    let val_ptr = val.into_pointer_value();
                    Ok(val_ptr)
                } else if let Some(global) = self.globals.get(&resolved_name, &self.module) {
                    // Load Value* from global variable (namespace-mangled)
                    let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                    let val = self
                        .builder
                        .build_load(value_ptr_type, global.as_pointer_value(), &resolved_name)
                        .unwrap();
                    let val_ptr = val.into_pointer_value();
                    self.maybe_deref_var_value(val_ptr, "symbol_global")
                } else {
                    // An arithmetic or comparison operator, bare or core-qualified
                    // as syntax-quote writes it (`clojure.core/+`), as a value: its
                    // variadic runtime function, which takes any number of arguments
                    // as a call frame, so a call through it builds no rest seq.
                    if let Some((_, variadic)) =
                        self.core_operator_name(name).and_then(Self::numeric_op)
                    {
                        let ptr = self.context.ptr_type(AddressSpace::default());
                        let function = self
                            .module
                            .get_function(variadic)
                            .ok_or_else(|| format!("{variadic} not declared"))?;
                        let new_fn = self
                            .module
                            .get_function("clorus_function_new_call_frame")
                            .ok_or("clorus_function_new_call_frame not declared")?;
                        let any_arity = self.context.i32_type().const_int(Self::runtime_arity(0, true) as u64, true);
                        return Ok(self
                            .builder
                            .build_call(
                                new_fn,
                                &[
                                    function.as_global_value().as_pointer_value().into(),
                                    any_arity.into(),
                                    ptr.const_null().into(),
                                    self.context.i32_type().const_zero().into(),
                                ],
                                "operator_value",
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value());
                    }

                    // Try to find function - check both unmangled and mangled names
                    // Also handle qualified names (namespace/function or alias/function)
                    let function = if Self::is_qualified_name(name) {
                        // Qualified name - resolve alias and look up function
                        let parts: Vec<&str> = name.split('/').collect();
                        if parts.len() == 2 {
                            let namespace_or_alias = parts[0];
                            let func_name = parts[1];

                            // Resolve alias to actual namespace
                            let resolved_namespace = self
                                .namespace
                                .aliases
                                .get(namespace_or_alias)
                                .map(|s| s.as_str())
                                .unwrap_or(namespace_or_alias);

                            // demos.textfield-demo/render -> clorus_demos_textfield_demo_render
                            let mangled_name = self.qualified_target(resolved_namespace, func_name);

                            self.functions
                                .get(&mangled_name, &self.module)
                                .map(|f| (mangled_name, f))
                        } else {
                            None
                        }
                    } else {
                        // Unqualified name - try direct lookup first, then mangled for current namespace.
                        // Resolve to (lookup_key, FunctionValue) rather than just FunctionValue: the
                        // lookup key is what's used below to find this function's calling convention
                        // in function_signatures. function.get_name() is NOT a safe substitute for it --
                        // if this name collides with an already-defined LLVM global (e.g. redefining a
                        // name the auto-loaded stdlib already used), LLVM silently renames the new
                        // global to keep module-wide names unique, and that renamed name was never a
                        // function_signatures key.
                        // A local defn in the current namespace must shadow
                        // a :refer/:rename import of the same name (matching
                        // Clojure: a namespace's own definitions always win
                        // over anything referred in) -- so the current-
                        // namespace mangled lookup has to be tried BEFORE
                        // falling back to imports, not after. Getting this
                        // order backwards meant `(defn union [...] ...)`
                        // shadowing a `:refer [union]` from clorus.set was
                        // silently ignored: every unqualified call to
                        // `union` kept resolving to the imported one.
                        self.functions
                            .get(name, &self.module)
                            .map(|f| (name.to_string(), f))
                            .or_else(|| {
                                // Try mangled name for current namespace
                                let mangled_name = Self::mangle_symbol(&self.namespace.current, &name);
                                self.functions
                                    .get(&mangled_name, &self.module)
                                    .map(|f| (mangled_name, f))
                            })
                            .or_else(|| {
                                if let Some(binding) = self.namespace.imports.get(name) {
                                    let mangled_name = Self::qualified_symbol(&binding.namespace, &binding.symbol);
                                    self.functions
                                        .get(&mangled_name, &self.module)
                                        .map(|f| (mangled_name, f))
                                } else {
                                    None
                                }
                            })
                    };

                    if let Some((resolved_name, function)) = function {
                        // A `defn` owns a Var-backed global function value.
                        // Loading that value is essential for multi-arity
                        // definitions: the bare entry in `self.functions`
                        // intentionally points at one implementation variant
                        // for static calls, whereas the global contains the
                        // complete dispatcher.  Wrapping that last variant
                        // made a value such as `get` or `take-nth` accept only
                        // one of its legal arities when passed to higher-order
                        // code.  Prefer the global whenever it is available;
                        // direct list calls still take the static fast path.
                        if let Some(global) = self.globals.get(&resolved_name, &self.module) {
                            let value_ptr_type =
                                self.context.ptr_type(AddressSpace::default());
                            let value = self
                                .builder
                                .build_load(
                                    value_ptr_type,
                                    global.as_pointer_value(),
                                    &format!("{}_function_var", resolved_name),
                                )
                                .unwrap()
                                .into_pointer_value();
                            return self.maybe_deref_var_value(value, "symbol_function_global");
                        }

                        // Function reference - wrap in function value.
                        // Compiled functions (known signature) are passed as
                        // values through a call-frame adapter, created on
                        // first reference: it takes any number of arguments.
                        // Native runtime functions keep their explicit ABI
                        // through the direct constructor.
                        let call_frame = match self.function_call_frames.get(&resolved_name, &self.module) {
                            Some(adapter) => Some(adapter),
                            None => match self.function_signatures.get(&resolved_name).copied() {
                                Some((fixed_params, has_rest)) => {
                                    let adapter = self.create_call_frame_adapter(function, fixed_params, has_rest)?;
                                    self.function_call_frames.insert(resolved_name.clone(), adapter);
                                    Some(adapter)
                                }
                                None => None,
                            },
                        };
                        let func_new_fn = self
                            .module
                            .get_function(if call_frame.is_some() {
                                "clorus_function_new_call_frame"
                            } else {
                                "clorus_function_new"
                            })
                            .ok_or("function constructor not declared")?;

                        // Get function pointer (cast to *const u8)
                        let func_ptr = call_frame.unwrap_or(function).as_global_value().as_pointer_value();
                        let i8_ptr_type = self.context.ptr_type(AddressSpace::default());
                        let func_ptr_cast = self
                            .builder
                            .build_pointer_cast(func_ptr, i8_ptr_type, "func_ptr_cast")
                            .unwrap();

                        let (fixed_params, has_rest) = self
                            .function_signatures
                            .get(&resolved_name)
                            .copied()
                            .unwrap_or_else(|| {
                                // Fallback for externally declared functions
                                let fn_type = function.get_type();
                                let param_count = fn_type.count_param_types();
                                let fixed = if param_count > 0 {
                                    (param_count - 1) as usize
                                } else {
                                    0
                                };
                                (fixed, false)
                            });
                        let runtime_arity = Self::runtime_arity(fixed_params, has_rest);
                        let arity_val = self
                            .context
                            .i32_type()
                            .const_int(runtime_arity as u64, true);

                        // Empty environment (nullptr)
                        let value_ptr_type =
                            self.context.ptr_type(AddressSpace::default());
                        let env_ptr = value_ptr_type.const_null();

                        // env_size = 0
                        let env_size = self.context.i32_type().const_int(0, false);

                        // Call clorus_function_new
                        let func_val = self
                            .builder
                            .build_call(
                                func_new_fn,
                                &[
                                    func_ptr_cast.into(),
                                    arity_val.into(),
                                    env_ptr.into(),
                                    env_size.into(),
                                ],
                                "func_value",
                            )
                            .unwrap();

                        Ok(func_val
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value())
                    } else {
                        Err(format!("Undefined variable: {}", name))
                    }
                }
            }

            Expr::SetBang { target, value } => {
                // Ownership: the assigned place takes one reference to the
                // new value and releases the value it replaces. Like a
                // variable read, `set!` yields a borrowed reference to the
                // stored value (see `borrows`).
                let new_value = self.compile_expr(value)?;
                self.retain_if_bare_symbol_alias(value, new_value)?;
                let release_fn = self
                    .module
                    .get_function("clorus_release")
                    .ok_or("clorus_release not declared")?;

                // Local assignment path (including binding-expanded locals).
                if let Some(slot) = self.variables.get(target).copied() {
                    let old = self
                        .builder
                        .build_load(self.context.ptr_type(AddressSpace::default()), slot, "set_old_local")
                        .unwrap();
                    self.builder.build_store(slot, new_value).unwrap();
                    self.builder.build_call(release_fn, &[old.into()], "set_release_old").unwrap();
                    return Ok(new_value);
                }

                // Resolve global target (qualified, imported, or current namespace).
                let resolved_name = if Self::is_qualified_name(target) {
                    let parts: Vec<&str> = target.split('/').collect();
                    if parts.len() == 2 {
                        let namespace_or_alias = parts[0];
                        let var_name = parts[1];
                        let resolved_namespace = self
                            .namespace
                            .aliases
                            .get(namespace_or_alias)
                            .map(|s| s.as_str())
                            .unwrap_or(namespace_or_alias);
                        Self::mangle_symbol(&resolved_namespace, &var_name)
                    } else {
                        target.clone()
                    }
                } else if let Some(binding) = self.namespace.imports.get(target) {
                    Self::qualified_symbol(&binding.namespace, &binding.symbol)
                } else { Self::mangle_symbol(&self.namespace.current, &target) };

                let global = self
                    .globals
                    .get(&resolved_name, &self.module)
                    .ok_or_else(|| format!("set! target is not assignable: {}", target))?;
                let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                let current_raw = self
                    .builder
                    .build_load(
                        value_ptr_type,
                        global.as_pointer_value(),
                        &format!("set_current_{}", resolved_name),
                    )
                    .unwrap()
                    .into_pointer_value();

                // If global contains a Var wrapper, mutate root via clorus_var_set.
                let is_var_fn = self
                    .module
                    .get_function("clorus_is_var_i32")
                    .ok_or("clorus_is_var_i32 not declared")?;
                let as_var_fn = self
                    .module
                    .get_function("clorus_value_as_var")
                    .ok_or("clorus_value_as_var not declared")?;
                let var_set_fn = self
                    .module
                    .get_function("clorus_var_set")
                    .ok_or("clorus_var_set not declared")?;

                let is_var_i32 = self
                    .builder
                    .build_call(is_var_fn, &[current_raw.into()], "set_is_var_i32")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let is_var = self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        is_var_i32,
                        self.context.i32_type().const_zero(),
                        "set_is_var",
                    )
                    .unwrap();

                let current_fn = self
                    .builder
                    .get_insert_block()
                    .and_then(|bb| bb.get_parent())
                    .ok_or("No parent function for set!")?;
                let then_bb = self.context.append_basic_block(current_fn, "set_var_then");
                let else_bb = self.context.append_basic_block(current_fn, "set_var_else");
                let merge_bb = self.context.append_basic_block(current_fn, "set_var_merge");
                self.builder
                    .build_conditional_branch(is_var, then_bb, else_bb)
                    .unwrap();

                self.builder.position_at_end(then_bb);
                let var_ptr = self
                    .builder
                    .build_call(as_var_fn, &[current_raw.into()], "set_var_ptr")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                // clorus_var_set takes its own reference and releases the
                // replaced root, so ours is released afterwards.
                self.builder
                    .build_call(var_set_fn, &[var_ptr.into(), new_value.into()], "set_var_root")
                    .unwrap();
                self.builder
                    .build_call(release_fn, &[new_value.into()], "set_var_release_ours")
                    .unwrap();
                self.builder.build_unconditional_branch(merge_bb).unwrap();

                self.builder.position_at_end(else_bb);
                self.builder
                    .build_store(global.as_pointer_value(), new_value)
                    .unwrap();
                self.builder
                    .build_call(release_fn, &[current_raw.into()], "set_release_old_global")
                    .unwrap();
                self.builder.build_unconditional_branch(merge_bb).unwrap();

                self.builder.position_at_end(merge_bb);
                Ok(new_value)
            }

            Expr::Var { name } => {
                // Return Var object itself (no auto-deref).
                // Supports #'x / #'ns/x for metadata and var operations.
                let resolved_name = if Self::is_qualified_name(name) {
                    let parts: Vec<&str> = name.split('/').collect();
                    if parts.len() == 2 {
                        let namespace_or_alias = parts[0];
                        let var_name = parts[1];
                        let resolved_namespace = self
                            .namespace
                            .aliases
                            .get(namespace_or_alias)
                            .map(|s| s.as_str())
                            .unwrap_or(namespace_or_alias);

                        Self::mangle_symbol(&resolved_namespace, &var_name)
                    } else {
                        name.clone()
                    }
                } else { Self::mangle_symbol(&self.namespace.current, &name) };

                if let Some(global) = self.globals.get(&resolved_name, &self.module) {
                    let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                    let val = self
                        .builder
                        .build_load(
                            value_ptr_type,
                            global.as_pointer_value(),
                            &format!("{}_var", resolved_name),
                        )
                        .unwrap()
                        .into_pointer_value();

                    let is_var_fn = self
                        .module
                        .get_function("clorus_is_var_i32")
                        .ok_or("clorus_is_var_i32 not declared")?;
                    let retain_fn = self
                        .module
                        .get_function("clorus_retain")
                        .ok_or("clorus_retain not declared")?;
                    let var_new_fn = self
                        .module
                        .get_function("clorus_var_new")
                        .ok_or("clorus_var_new not declared")?;
                    let value_from_var_fn = self
                        .module
                        .get_function("clorus_value_from_var")
                        .ok_or("clorus_value_from_var not declared")?;

                    let is_var = self
                        .builder
                        .build_call(is_var_fn, &[val.into()], "is_var_quote")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_int_value();
                    let zero = self.context.i32_type().const_zero();
                    let is_var_bool = self
                        .builder
                        .build_int_compare(IntPredicate::NE, is_var, zero, "is_var_quote_bool")
                        .unwrap();

                    let current_fn = self
                        .builder
                        .get_insert_block()
                        .unwrap()
                        .get_parent()
                        .unwrap();
                    let then_block = self.context.append_basic_block(current_fn, "varq_is_var");
                    let else_block = self.context.append_basic_block(current_fn, "varq_make_var");
                    let merge_block = self.context.append_basic_block(current_fn, "varq_merge");

                    self.builder
                        .build_conditional_branch(is_var_bool, then_block, else_block)
                        .unwrap();

                    self.builder.position_at_end(then_block);
                    self.builder
                        .build_call(retain_fn, &[val.into()], "retain_existing_var")
                        .unwrap();
                    self.builder
                        .build_unconditional_branch(merge_block)
                        .unwrap();
                    let then_end = self.builder.get_insert_block().unwrap();

                    self.builder.position_at_end(else_block);
                    let string_fn = self
                        .module
                        .get_function("clorus_value_string")
                        .ok_or("clorus_value_string not declared")?;
                    let name_cstr = self
                        .builder
                        .build_global_string_ptr(name, "var_name_cstr")
                        .expect("Failed to build var name");
                    let name_val_ptr = self
                        .builder
                        .build_call(
                            string_fn,
                            &[name_cstr.as_pointer_value().into()],
                            "var_name_val",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                    let var_ptr = self
                        .builder
                        .build_call(
                            var_new_fn,
                            &[name_val_ptr.into(), val.into()],
                            "varq_new_var",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                    let wrapped = self
                        .builder
                        .build_call(value_from_var_fn, &[var_ptr.into()], "varq_wrapped")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                    self.builder
                        .build_unconditional_branch(merge_block)
                        .unwrap();
                    let else_end = self.builder.get_insert_block().unwrap();

                    self.builder.position_at_end(merge_block);
                    let phi = self
                        .builder
                        .build_phi(value_ptr_type, "varq_result")
                        .unwrap();
                    phi.add_incoming(&[(&val, then_end), (&wrapped, else_end)]);
                    Ok(phi.as_basic_value().into_pointer_value())
                } else {
                    Err(format!("Undefined var: {}", name))
                }
            }

            Expr::String(s) => {
                // String literals now work! Box them into Value*
                let c_str = self.builder.build_global_string_ptr(s, "str").unwrap();
                Ok(self.box_string(c_str.as_pointer_value()))
            }

            Expr::Char(ch) => self.box_char(*ch),

            Expr::Keyword(k) => {
                // Keywords use interning for fast equality
                let c_str = self.builder.build_global_string_ptr(k, "keyword").unwrap();

                // Call clorus_keyword(name) to get the interned keyword
                let keyword_fn = self
                    .module
                    .get_function("clorus_keyword")
                    .ok_or("clorus_keyword not declared")?;

                let call_result = self
                    .builder
                    .build_call(keyword_fn, &[c_str.as_pointer_value().into()], "keyword")
                    .unwrap();

                Ok(call_result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            Expr::Nil => self.nil_value(),

            Expr::Bool(b) => {
                // Bool represented as boxed bool value
                let bool_fn = self
                    .module
                    .get_function("clorus_value_bool")
                    .ok_or("clorus_value_bool not declared")?;
                let bool_val = if *b { 1.0 } else { 0.0 };
                let float_val = self.context.f64_type().const_float(bool_val);
                let call_result = self
                    .builder
                    .build_call(bool_fn, &[float_val.into()], "bool_value")
                    .unwrap();
                Ok(call_result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            Expr::Vector(elements) => self.compile_collection("clorus_vector_of", elements.iter(), elements.len()),

            Expr::Map(entries) => self.compile_collection(
                "clorus_map_of",
                entries.iter().flat_map(|(key, value)| [key, value]),
                entries.len(),
            ),

            Expr::Set(elements) => self.compile_collection("clorus_set_of", elements.iter(), elements.len()),

            Expr::Let { bindings, body } => {
                let saved_vars = self.variables.clone();
                let release_fn = self
                    .module
                    .get_function("clorus_release")
                    .ok_or("clorus_release not declared")?;
                let value_ptr_type = self.context.ptr_type(AddressSpace::default());

                // Each binding's locals get an unwind handler, pushed once
                // they are bound. A raise anywhere later lands in the
                // innermost one, which releases that binding's locals and
                // passes the exception outward to the next, so exactly the
                // locals bound so far are released.
                // The scope owns each binding's value; `recur` out of the
                // body releases them too (see `owned_locals`).
                let owned_depth = self.owned_locals.len();
                let mut local_vars = Vec::new();
                let mut unwinds = Vec::new();
                for (pattern, value_expr) in bindings {
                    let value = self.compile_expr(value_expr)?;
                    self.retain_if_bare_symbol_alias(value_expr, value)?;
                    let pattern_bindings = self.destructure_pattern(pattern, value)?;
                    self.owned_locals.extend(pattern_bindings.iter().map(|(_, slot)| *slot));
                    local_vars.extend(pattern_bindings);
                    let unwind = self.push_exception_handler("let_unwind");
                    unwinds.push((unwind, local_vars.len()));
                }

                let body_result = self.compile_expr(body);
                for _ in &unwinds {
                    self.exception_handlers.pop();
                }
                self.owned_locals.truncate(owned_depth);
                let result = body_result?;

                // The result is owned before the locals it may read are
                // released, and whether it borrows is decided in the body's
                // scope.
                self.retain_if_bare_symbol_alias(body, result)?;
                self.release_locals(release_fn, value_ptr_type, &local_vars);
                self.variables = saved_vars;

                let normal_end = self.builder.get_insert_block().unwrap();
                let function = normal_end.get_parent().expect("let outside a function");
                let merge_bb = self.context.append_basic_block(function, "let_merge");
                self.builder.build_unconditional_branch(merge_bb).unwrap();
                let mut incoming = vec![(result, normal_end)];

                // Unwind blocks, innermost first, each releasing the locals
                // bound by then. Functions with no exception exit (only
                // `main`) yield the exception as the let's value instead.
                for (unwind, bound) in unwinds.into_iter().rev() {
                    let locals = local_vars[..bound].to_vec();
                    self.emit_unwind(unwind, merge_bb, &mut incoming, |this| {
                        this.release_locals(release_fn, value_ptr_type, &locals)
                    });
                }

                self.builder.position_at_end(merge_bb);
                let phi = self.builder.build_phi(value_ptr_type, "let_result").unwrap();
                for (value, block) in &incoming {
                    phi.add_incoming(&[(value, *block)]);
                }
                Ok(phi.as_basic_value().into_pointer_value())
            }

            Expr::Binding { bindings, body } => {
                let as_var_fn = self
                    .module
                    .get_function("clorus_value_as_var")
                    .ok_or("clorus_value_as_var not declared")?;
                let push_binding_fn = self
                    .module
                    .get_function("clorus_var_push_binding")
                    .ok_or("clorus_var_push_binding not declared")?;
                let pop_binding_fn = self
                    .module
                    .get_function("clorus_var_pop_binding")
                    .ok_or("clorus_var_pop_binding not declared")?;
                let retain_fn = self
                    .module
                    .get_function("clorus_retain")
                    .ok_or("clorus_retain not declared")?;

                // As in Clojure, every init expression is evaluated before any
                // binding takes effect, so inits see the outer values.
                let mut pending = Vec::with_capacity(bindings.len());
                for (name, value_expr) in bindings {
                    let var_value = self.compile_expr(&Expr::Var { name: name.clone() })?;
                    let var_ptr = self
                        .builder
                        .build_call(as_var_fn, &[var_value.into()], "binding_var_ptr")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                    let new_value = self.compile_expr(value_expr)?;
                    pending.push((var_ptr, new_value));
                }
                for (var_ptr, new_value) in &pending {
                    self.builder
                        .build_call(
                            push_binding_fn,
                            &[(*var_ptr).into(), (*new_value).into()],
                            "binding_push",
                        )
                        .unwrap();
                }
                let bound_vars: Vec<_> = pending.into_iter().map(|(var_ptr, _)| var_ptr).collect();
                let pop_all = |this: &mut Self| {
                    for var_ptr in bound_vars.iter().rev() {
                        this.builder
                            .build_call(pop_binding_fn, &[(*var_ptr).into()], "binding_pop")
                            .unwrap();
                    }
                };

                // The bindings are popped on every exit, including a raise.
                let unwind = self.push_exception_handler("binding_unwind");
                let body_result = self.compile_expr(body);
                self.exception_handlers.pop();
                let result = body_result?;
                self.builder
                    .build_call(retain_fn, &[result.into()], "retain_binding_result")
                    .unwrap();
                pop_all(self);

                let normal_end = self.builder.get_insert_block().unwrap();
                let function = normal_end.get_parent().expect("binding outside a function");
                let merge_bb = self.context.append_basic_block(function, "binding_merge");
                self.builder.build_unconditional_branch(merge_bb).unwrap();
                let mut incoming = vec![(result, normal_end)];
                self.emit_unwind(unwind, merge_bb, &mut incoming, pop_all);

                self.builder.position_at_end(merge_bb);
                let phi = self
                    .builder
                    .build_phi(self.context.ptr_type(AddressSpace::default()), "binding_result")
                    .unwrap();
                for (value, block) in &incoming {
                    phi.add_incoming(&[(value, *block)]);
                }
                Ok(phi.as_basic_value().into_pointer_value())
            }

            Expr::Letfn { bindings, body } => self.compile_letfn(bindings, body),

            Expr::Def {
                name,
                value,
                metadata,
            } => {
                // Intern the global before compiling the init expression, as
                // Clojure interns the var first: deferred self-references
                // such as (def fibs (lazy-seq ... fibs ...)) or
                // (def f (fn [n] ... (f ...))) then resolve to it.
                let mangled_name = Self::mangle_symbol(&self.namespace.current, name);
                self.global_slot(&mangled_name);
                let val = self.compile_expr(value)?;
                let var = self.define_var(name, val, metadata)?;
                self.release_value(val)?;
                Ok(var)
            }

            Expr::Defn {
                name,
                params,
                rest_param,
                body,
                metadata,
            } => self.compile_defn_expr(name, params, rest_param, body, metadata),

            Expr::DefnMulti {
                name,
                arities,
                metadata,
            } => self.compile_defn_multi_expr(name, arities, metadata),

            Expr::Fn {
                params,
                rest_param,
                body,
            } => {
                // Generate unique lambda name
                let lambda_name = self.next_generated_name("lambda");

                // Find free variables (captured from outer scope)
                // Build bound set: function parameters + rest param
                let mut bound = HashSet::new();
                for param in params {
                    for name in Self::collect_pattern_names(param) {
                        bound.insert(name);
                    }
                }
                if let Some(rest_name) = rest_param {
                    bound.insert(rest_name.clone());
                }

                // Find free variables in body
                let mut free_vars: Vec<String> = Vec::new();
                let mut seen = HashSet::new();
                self.collect_free_vars(body, &mut free_vars, &mut seen, &bound);

                // Create function type: all parameters are Value*, plus environment parameter as LAST arg
                let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                let mut param_types: Vec<_> =
                    params.iter().map(|_| value_ptr_type.into()).collect();

                if rest_param.is_some() {
                    param_types.push(value_ptr_type.into());
                }

                // Add environment parameter as the LAST parameter
                param_types.push(value_ptr_type.into());

                let fn_type = value_ptr_type.fn_type(&param_types, false);
                let function = self.add_defined_function(&Self::symbol_name(&lambda_name), fn_type);
                let call_frame =
                    self.create_call_frame_adapter(function, params.len(), rest_param.is_some())?;

                // Add function to table (for potential recursive calls)
                self.functions.insert(lambda_name.clone(), function);

                self.compile_function_body(
                    function,
                    bodies::Arity { params, rest_param: rest_param.as_ref(), body },
                    |this, env| {
                        this.bind_captures(env, &free_vars);
                        Ok(Vec::new())
                    },
                )?;
                let env_ptr = self.capture_environment(&free_vars)?;

                // Create a proper Function value using clorus_function_new
                // clorus_function_new(func_ptr: *const u8, arity: i32, env: *const *mut Value, env_size: u32) -> *mut Value
                let function_new_fn = self
                    .module
                    .get_function("clorus_function_new_call_frame")
                    .ok_or("clorus_function_new_call_frame not declared")?;

                let fn_ptr = call_frame.as_global_value().as_pointer_value();
                let runtime_arity = Self::runtime_arity(params.len(), rest_param.is_some());
                let arity = self
                    .context
                    .i32_type()
                    .const_int(runtime_arity as u64, true);
                let env_size = self
                    .context
                    .i32_type()
                    .const_int(free_vars.len() as u64, false);

                let func_val = self
                    .builder
                    .build_call(
                        function_new_fn,
                        &[fn_ptr.into(), arity.into(), env_ptr.into(), env_size.into()],
                        "new_function",
                    )
                    .unwrap();

                Ok(func_val
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            Expr::FnMulti { arities } => {
                // Multi-arity anonymous function
                // Generate one function per arity with unique lambda names

                let base_lambda_name = self.next_generated_name("lambda");

                // Find free variables captured from outer scope (shared across all arities)
                // Build bound set from ALL arities' parameters
                let mut all_bound = HashSet::new();
                for arity in arities {
                    for param in &arity.params {
                        match param {
                            Pattern::Symbol(name) => {
                                all_bound.insert(name.clone());
                            }
                            _ => {}
                        }
                    }
                    if let Some(rest_name) = &arity.rest_param {
                        all_bound.insert(rest_name.clone());
                    }
                }

                // Collect free variables from ALL arities
                let mut free_vars: Vec<String> = Vec::new();
                let mut seen = HashSet::new();
                for arity in arities {
                    self.collect_free_vars(&arity.body, &mut free_vars, &mut seen, &all_bound);
                }

                let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                let mut arity_functions = Vec::new();

                // Generate a function for each arity
                for arity in arities.iter() {
                    let arity_name = Self::arity_variant_name(
                        &base_lambda_name,
                        arity.params.len(),
                        arity.rest_param.is_some(),
                    );

                    // Create parameter types for this arity
                    let mut param_types: Vec<_> =
                        arity.params.iter().map(|_| value_ptr_type.into()).collect();

                    if arity.rest_param.is_some() {
                        param_types.push(value_ptr_type.into());
                    }

                    // Add environment parameter as the LAST parameter (for captured variables)
                    param_types.push(value_ptr_type.into());

                    let fn_type = value_ptr_type.fn_type(&param_types, false);
                    let function = self.add_defined_function(&Self::symbol_name(&arity_name), fn_type);
                    let call_frame = self.create_call_frame_adapter(
                        function,
                        arity.params.len(),
                        arity.rest_param.is_some(),
                    )?;

                    self.compile_function_body(
                        function,
                        bodies::Arity { params: &arity.params, rest_param: arity.rest_param.as_ref(), body: &arity.body },
                        |this, env| {
                            this.bind_captures(env, &free_vars);
                            Ok(Vec::new())
                        },
                    )?;

                    // Store function with its arity
                    let arity_count =
                        Self::runtime_arity(arity.params.len(), arity.rest_param.is_some());
                    arity_functions.push((arity_count, function, call_frame));
                }

                let env_ptr = self.capture_environment(&free_vars)?;

                // Create ArityVariant array
                // struct ArityVariant { arity: i32, func_ptr: *const u8 }
                let i32_type = self.context.i32_type();
                let arity_variant_type = self
                    .context
                    .struct_type(&[i32_type.into(), value_ptr_type.into()], false);
                let arity_variants_array_type =
                    arity_variant_type.array_type(arity_functions.len() as u32);
                let arity_variants_array = self.entry_alloca(arity_variants_array_type, "arity_variants");

                for (i, (arity_count, _function, call_frame)) in arity_functions.iter().enumerate() {
                    // Create ArityVariant struct: { arity: i32, func_ptr: *const u8 }
                    let variant_ptr = unsafe {
                        self.builder
                            .build_gep(
                                arity_variants_array_type,
                                arity_variants_array,
                                &[i32_type.const_zero(), i32_type.const_int(i as u64, false)],
                                &format!("variant_{}", i),
                            )
                            .unwrap()
                    };

                    // Store arity (field 0)
                    let arity_field_ptr = unsafe {
                        self.builder
                            .build_gep(
                                arity_variant_type,
                                variant_ptr,
                                &[i32_type.const_zero(), i32_type.const_zero()],
                                "arity_field",
                            )
                            .unwrap()
                    };
                    let arity_val = i32_type.const_int(*arity_count as u64, true); // signed
                    self.builder
                        .build_store(arity_field_ptr, arity_val)
                        .unwrap();

                    // Store func_ptr (field 1)
                    let func_ptr_field_ptr = unsafe {
                        self.builder
                            .build_gep(
                                arity_variant_type,
                                variant_ptr,
                                &[i32_type.const_zero(), i32_type.const_int(1, false)],
                                "func_ptr_field",
                            )
                            .unwrap()
                    };
                    let fn_ptr = call_frame.as_global_value().as_pointer_value();
                    self.builder
                        .build_store(func_ptr_field_ptr, fn_ptr)
                        .unwrap();
                }

                // Cast arity variants array to *const ArityVariant (*const u8 for FFI)
                let arities_ptr = self
                    .builder
                    .build_pointer_cast(arity_variants_array, value_ptr_type, "arities_ptr")
                    .unwrap();

                // Call clorus_multi_arity_function_new
                let multi_arity_function_new_fn = self
                    .module
                    .get_function("clorus_multi_arity_function_new_call_frame")
                    .ok_or("clorus_multi_arity_function_new_call_frame not declared")?;

                let arity_count = i32_type.const_int(arity_functions.len() as u64, false);
                let env_size = i32_type.const_int(free_vars.len() as u64, false);

                let func_val = self
                    .builder
                    .build_call(
                        multi_arity_function_new_fn,
                        &[
                            arities_ptr.into(),
                            arity_count.into(),
                            env_ptr.into(),
                            env_size.into(),
                        ],
                        "new_multi_arity_function",
                    )
                    .unwrap();

                Ok(func_val
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            Expr::Do { exprs } => {
                // Statements run in order and the last value is the result.
                // A statement that raises transfers control through
                // `compile_expr`'s exception check, so nothing after it runs.
                let (last, statements) = exprs
                    .split_last()
                    .ok_or("do expression cannot be empty")?;
                for statement in statements {
                    self.compile_discarded(statement)?;
                }
                self.compile_expr(last)
            }

            Expr::Dosync { exprs } => {
                // Transaction block: begin, execute, commit with retry.
                // The body is compiled once into LLVM blocks; on conflict we branch back
                // to the retry block so the full transaction body re-executes at runtime.
                if exprs.is_empty() {
                    return Err("dosync expression cannot be empty".to_string());
                }

                let tx_begin_fn = self
                    .module
                    .get_function("clorus_tx_begin")
                    .ok_or("clorus_tx_begin not declared")?;
                let tx_commit_fn = self
                    .module
                    .get_function("clorus_tx_commit")
                    .ok_or("clorus_tx_commit not declared")?;
                let tx_abort_fn = self
                    .module
                    .get_function("clorus_tx_abort")
                    .ok_or("clorus_tx_abort not declared")?;
                let release_fn = self
                    .module
                    .get_function("clorus_release")
                    .ok_or("clorus_release not declared")?;
                let value_ptr_type = self.context.ptr_type(AddressSpace::default());

                let current_fn = self
                    .builder
                    .get_insert_block()
                    .and_then(|b| b.get_parent())
                    .ok_or("Dosync must be inside a function")?;

                let retry_block = self.context.append_basic_block(current_fn, "dosync_retry");
                let retry_cleanup_block =
                    self.context.append_basic_block(current_fn, "dosync_retry_cleanup");
                let continue_block = self
                    .context
                    .append_basic_block(current_fn, "dosync_continue");

                self.builder
                    .build_unconditional_branch(retry_block)
                    .unwrap();

                self.builder.position_at_end(retry_block);
                self.builder
                    .build_call(tx_begin_fn, &[], "dosync_begin")
                    .unwrap();

                // A raise inside the transaction aborts it (nothing it wrote
                // is committed) and continues outward.
                let unwind = self.push_exception_handler("dosync_unwind");
                let mut body = Ok(None);
                for expr in exprs {
                    body = self.compile_expr(expr).map(Some);
                    if body.is_err() {
                        break;
                    }
                }
                self.exception_handlers.pop();
                let body_result = body?.expect("dosync body is not empty");

                let commit_success = self
                    .builder
                    .build_call(tx_commit_fn, &[], "dosync_commit")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();

                let zero = self.context.bool_type().const_zero();
                let commit_failed = self
                    .builder
                    .build_int_compare(IntPredicate::EQ, commit_success, zero, "commit_failed")
                    .unwrap();
                let body_end_block = self
                    .builder
                    .get_insert_block()
                    .ok_or("Dosync body must end in a basic block")?;

                self.builder
                    .build_conditional_branch(commit_failed, retry_cleanup_block, continue_block)
                    .unwrap();

                self.builder.position_at_end(retry_cleanup_block);
                self.builder
                    .build_call(release_fn, &[body_result.into()], "dosync_retry_release")
                    .unwrap();
                self.builder
                    .build_call(tx_abort_fn, &[], "dosync_abort_call")
                    .unwrap();
                self.builder
                    .build_unconditional_branch(retry_block)
                    .unwrap();

                let mut incoming = vec![(body_result, body_end_block)];
                self.emit_unwind(unwind, continue_block, &mut incoming, |this| {
                    this.builder.build_call(tx_abort_fn, &[], "dosync_abort_raised").unwrap();
                });

                self.builder.position_at_end(continue_block);
                let result_phi = self
                    .builder
                    .build_phi(value_ptr_type, "dosync_result")
                    .unwrap();
                for (value, block) in &incoming {
                    result_phi.add_incoming(&[(value, *block)]);
                }

                Ok(result_phi.as_basic_value().into_pointer_value())
            }

            Expr::Loop { bindings, body } => self.compile_loop(bindings, body),

            Expr::Recur { args } => self.compile_recur(args),

            Expr::Defmacro { .. } => {
                // A macro definition is compile-time only: its value is nil.
                self.nil_value()
            }

            Expr::Defprotocol { .. }
            | Expr::ExtendType { .. }
            | Expr::Defrecord { .. }
            | Expr::Deftype { .. }
            | Expr::Defmulti { .. }
            | Expr::Defmethod { .. } => {
                Err(Self::UNLOWERED_PROTOCOLS.to_string())
            }

            Expr::Quote { expr } => {
                // Quote prevents evaluation - return the expression as data
                self.compile_quoted(expr)
            }

            Expr::SyntaxQuote { expr } => {
                // Syntax-quote: like quote but processes unquotes
                self.compile_syntax_quoted(expr)
            }

            Expr::Unquote { .. } => {
                // Unquote outside syntax-quote is an error
                Err("Unquote (~) can only be used inside syntax-quote (`)".to_string())
            }

            Expr::UnquoteSplicing { .. } => {
                // Unquote-splicing outside syntax-quote is an error
                Err("Unquote-splicing (~@) can only be used inside syntax-quote (`)".to_string())
            }

            Expr::Try {
                body,
                catch_clauses,
                finally_block,
            } => {
                // Language-level exceptions are regular Value* wrappers (ValueTag::Exception).
                // try/catch inspects the body result and dispatches to catch handlers.

                let saved_vars = self.variables.clone();

                // The body's value and anything it raises both arrive at
                // `body_done`, where the catch clauses dispatch on it.
                let body_done = self.push_exception_handler("try_body_done");
                let body_value = self.compile_expr(body);
                self.exception_handlers.pop();
                let body_value = body_value?;
                if self.builder.get_insert_block().is_some_and(|b| b.get_terminator().is_none()) {
                    self.builder.build_store(body_done.slot, body_value).unwrap();
                    self.builder.build_unconditional_branch(body_done.block).unwrap();
                }
                self.builder.position_at_end(body_done.block);
                let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                let body_result = self
                    .builder
                    .build_load(value_ptr_type, body_done.slot, "try_body_result")
                    .unwrap()
                    .into_pointer_value();

                // A raise inside a catch handler still runs `finally`.
                let finally_raise = finally_block
                    .as_ref()
                    .map(|_| self.push_exception_handler("try_finally_raise"));

                let mut result_value = body_result;

                if !catch_clauses.is_empty() {
                    let is_exception_fn = self
                        .module
                        .get_function("clorus_is_exception_i32")
                        .ok_or("clorus_is_exception_i32 not declared")?;
                    let is_exception = self
                        .builder
                        .build_call(is_exception_fn, &[body_result.into()], "try_is_exception")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_int_value();

                    let is_exception_bool = self
                        .builder
                        .build_int_compare(
                            inkwell::IntPredicate::NE,
                            is_exception,
                            self.context.i32_type().const_zero(),
                            "try_is_exception_bool",
                        )
                        .unwrap();

                    let function = self
                        .builder
                        .get_insert_block()
                        .and_then(|block| block.get_parent())
                        .expect("No parent function");

                    let catch_dispatch_bb = self
                        .context
                        .append_basic_block(function, "try_catch_dispatch");
                    let no_catch_bb = self.context.append_basic_block(function, "try_no_catch");
                    let merge_bb = self.context.append_basic_block(function, "try_merge");

                    self.builder
                        .build_conditional_branch(is_exception_bool, catch_dispatch_bb, no_catch_bb)
                        .unwrap();

                    self.builder.position_at_end(no_catch_bb);
                    self.builder.build_unconditional_branch(merge_bb).unwrap();
                    let no_catch_bb_end = self.builder.get_insert_block().unwrap();

                    self.builder.position_at_end(catch_dispatch_bb);
                    let payload_fn = self
                        .module
                        .get_function("clorus_exception_payload")
                        .ok_or("clorus_exception_payload not declared")?;
                    let payload = self
                        .builder
                        .build_call(payload_fn, &[body_result.into()], "catch_payload")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    let mut incoming: Vec<(
                        PointerValue<'ctx>,
                        inkwell::basic_block::BasicBlock<'ctx>,
                    )> = vec![(body_result, no_catch_bb_end)];
                    let mut current_check_bb = catch_dispatch_bb;

                    for (i, catch_clause) in catch_clauses.iter().enumerate() {
                        self.builder.position_at_end(current_check_bb);

                        let type_match = if let Some(exception_type) = &catch_clause.exception_type
                        {
                            let simple = exception_type
                                .rsplit(['.', '/'])
                                .next()
                                .unwrap_or(exception_type)
                                .to_ascii_lowercase();

                            let predicate_name = match simple.as_str() {
                                "string" => Some("clorus_is_string_i32"),
                                "number" | "long" | "double" | "int" | "float" => {
                                    Some("clorus_is_number_i32")
                                }
                                "vector" => Some("clorus_is_vector_i32"),
                                "list" => Some("clorus_is_list_i32"),
                                "map" | "hashmap" => Some("clorus_is_map_i32"),
                                "set" | "hashset" => Some("clorus_is_set_i32"),
                                "keyword" => Some("clorus_is_keyword_i32"),
                                "symbol" => Some("clorus_is_symbol_i32"),
                                "nil" => Some("clorus_is_nil_i32"),
                                "bool" | "boolean" => Some("clorus_is_bool_i32"),
                                "seq" => Some("clorus_is_seq_i32"),
                                "coll" | "collection" => Some("clorus_is_coll_i32"),
                                "fn" | "function" => Some("clorus_is_fn_i32"),
                                // In current language-level model, Exception/Error/Throwable are catch-all.
                                "exception" | "error" | "throwable" | "object" | "any" => None,
                                _ => Some("__clorus_unknown_catch_type__"),
                            };

                            match predicate_name {
                                None => self.context.bool_type().const_int(1, false),
                                Some("__clorus_unknown_catch_type__") => {
                                    self.context.bool_type().const_zero()
                                }
                                Some(pred) => {
                                    let pred_fn = self
                                        .module
                                        .get_function(pred)
                                        .ok_or(format!("{} not declared", pred))?;
                                    let pred_i32 = self
                                        .builder
                                        .build_call(
                                            pred_fn,
                                            &[payload.into()],
                                            &format!("catch_match_{}_i32", i),
                                        )
                                        .unwrap()
                                        .try_as_basic_value()
                                        .left()
                                        .unwrap()
                                        .into_int_value();
                                    self.builder
                                        .build_int_compare(
                                            inkwell::IntPredicate::NE,
                                            pred_i32,
                                            self.context.i32_type().const_zero(),
                                            &format!("catch_match_{}", i),
                                        )
                                        .unwrap()
                                }
                            }
                        } else {
                            self.context.bool_type().const_int(1, false)
                        };

                        let handler_bb = self
                            .context
                            .append_basic_block(function, &format!("try_handler_{}", i));
                        let next_check_bb = if i == catch_clauses.len() - 1 {
                            self.context.append_basic_block(function, "try_no_match")
                        } else {
                            self.context
                                .append_basic_block(function, &format!("try_check_next_{}", i + 1))
                        };

                        self.builder
                            .build_conditional_branch(type_match, handler_bb, next_check_bb)
                            .unwrap();

                        self.builder.position_at_end(handler_bb);
                        // The handler consumes the exception: it holds it
                        // (and so the payload it binds) until it is done,
                        // or until it raises.
                        let caught = self.temporaries.len();
                        self.hold_temporary(body_result);
                        let catch_saved_vars = self.variables.clone();
                        let catch_alloca = self.create_entry_block_alloca(&catch_clause.binding);
                        self.builder.build_store(catch_alloca, payload).unwrap();
                        self.variables
                            .insert(catch_clause.binding.clone(), catch_alloca);

                        let handler_value = self.compile_expr(&catch_clause.handler)?;
                        if self.builder.get_insert_block().is_some_and(|b| b.get_terminator().is_none()) {
                            self.retain_if_bare_symbol_alias(&catch_clause.handler, handler_value)?;
                            self.release_arguments(caught)?;
                        } else {
                            self.temporaries.truncate(caught);
                        }
                        self.variables = catch_saved_vars;

                        let handler_end = self.builder.get_insert_block().unwrap();
                        if handler_end.get_terminator().is_none() {
                            self.builder.build_unconditional_branch(merge_bb).unwrap();
                            let handler_after_branch = self.builder.get_insert_block().unwrap();
                            incoming.push((handler_value, handler_after_branch));
                        }

                        current_check_bb = next_check_bb;
                    }

                    // No catch clause matched: propagate original exception wrapper.
                    self.builder.position_at_end(current_check_bb);
                    self.builder.build_unconditional_branch(merge_bb).unwrap();
                    let no_match_end = self.builder.get_insert_block().unwrap();
                    incoming.push((body_result, no_match_end));

                    self.builder.position_at_end(merge_bb);
                    let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                    let phi = self
                        .builder
                        .build_phi(value_ptr_type, "try_result")
                        .unwrap();
                    for (val, bb) in incoming {
                        phi.add_incoming(&[(&val, bb)]);
                    }
                    result_value = phi.as_basic_value().into_pointer_value();
                }

                if let (Some(finally_expr), Some(raised)) = (finally_block, finally_raise) {
                    self.exception_handlers.pop();
                    let function = raised.function;
                    let merge_bb = self.context.append_basic_block(function, "try_finally_merge");
                    let mut incoming = Vec::new();

                    self.compile_discarded(finally_expr)?;
                    if let Some(end) = self.builder.get_insert_block().filter(|b| b.get_terminator().is_none()) {
                        self.builder.build_unconditional_branch(merge_bb).unwrap();
                        incoming.push((result_value, end));
                    }

                    self.builder.position_at_end(raised.block);
                    let exception = self
                        .builder
                        .build_load(value_ptr_type, raised.slot, "try_raised")
                        .unwrap()
                        .into_pointer_value();
                    self.compile_discarded(finally_expr)?;
                    if let Some(end) = self.builder.get_insert_block().filter(|b| b.get_terminator().is_none()) {
                        self.builder.build_unconditional_branch(merge_bb).unwrap();
                        incoming.push((exception, end));
                    }

                    // The merged value is re-raised by `compile_expr` when it
                    // is an exception, so the raise continues outward.
                    self.builder.position_at_end(merge_bb);
                    let phi = self.builder.build_phi(value_ptr_type, "try_finally_result").unwrap();
                    for (value, block) in &incoming {
                        phi.add_incoming(&[(value, *block)]);
                    }
                    result_value = phi.as_basic_value().into_pointer_value();
                }

                self.variables = saved_vars;
                Ok(result_value)
            }

            Expr::Throw { expr } => {
                // throw returns a language-level exception wrapper that
                // propagates through expressions. The wrapper takes its own
                // reference to the payload.
                let mark = self.temporaries.len();
                let payload = self.compile_argument(expr)?;
                let wrap_fn = self
                    .module
                    .get_function("clorus_value_exception")
                    .ok_or("clorus_value_exception not declared")?;
                let wrapped = self
                    .builder
                    .build_call(wrap_fn, &[payload.into()], "throw_exception_value")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                self.release_arguments(mark)?;
                Ok(wrapped)
            }

            Expr::Deref { expr } => {
                // Deref: @my-atom => (deref my-atom)
                let atom_val = self.compile_expr(expr)?;

                let deref_fn = self
                    .module
                    .get_function("clorus_deref")
                    .ok_or("clorus_deref not declared")?;

                let result = self
                    .builder
                    .build_call(deref_fn, &[atom_val.into()], "deref_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            Expr::Call { func, args } => {
                // `lazy-seq` delays its body, so it has to be handled before
                // the ordinary call path would compile every argument.
                if func == "lazy-seq" {
                    return self.compile_core_call(func, args);
                }

                // Arithmetic, bare or core-qualified as syntax-quote writes
                // it (`clorus.core/+`), compiles inline.
                let operator = func.strip_prefix("clorus.core/").unwrap_or(func);
                if let Some((binary, variadic)) = Self::numeric_op(operator) {
                    return self.compile_numeric_op(binary, variadic, args);
                }
                if operator == "mod" {
                    return self.compile_mod(args);
                }

                // Check if this is a qualified call (namespace/function or alias/function)
                if Self::is_qualified_name(func) {
                    let parts: Vec<&str> = func.split('/').collect();
                    if parts.len() == 2 {
                        let namespace_or_alias = parts[0];
                        let func_name = parts[1];

                        // First check if this is a Clorus namespace (aliased or direct)
                        let resolved_namespace = self
                            .namespace
                            .aliases
                            .get(namespace_or_alias)
                            .map(|s| s.as_str())
                            .unwrap_or(namespace_or_alias);

                        // Support explicit clorus.core qualification/aliasing for core intrinsics.
                        // Example: (:require [clorus.core :as core]) then (core/zero? x), (core/dec x)
                        if (namespace_or_alias == "core"
                            || namespace_or_alias == "clorus.core"
                            || resolved_namespace == "clorus.core")
                            && self.is_core_function(func_name)
                        {
                            return self.compile_core_call(func_name, args);
                        }

                        // Try to find it as a Clorus function first
                        // Generate mangled name: math/add -> clorus_math_add.
                        // The startup stdlib (core.clr) is compiled into the
                        // root namespace, so `clorus.core/f` names the root
                        // definition of `f`, whatever locals shadow `f`.
                        let mangled_name = {
                            let qualified = Self::qualified_symbol(&resolved_namespace, &func_name);
                            if resolved_namespace == "clorus.core"
                                && !self.functions.contains_key(&qualified)
                            {
                                Self::mangle_symbol(Self::CORE_NAMESPACE, func_name)
                            } else {
                                qualified
                            }
                        };

                        if self.functions.contains_key(&mangled_name) {
                            let mark = self.temporaries.len();
                            let arg_values = self.compile_arguments(args)?;
                            let (resolved_name, function) = self
                                .resolve_static_function(&mangled_name, arg_values.len())?
                                .ok_or_else(|| format!("Undefined function: {func}"))?;
                            return self.compile_static_call(mark, &resolved_name, function, arg_values);
                        }

                        // Not a Clorus function - try Rust FFI libraries
                        let rust_lib =
                            self.resolve_rust_library(namespace_or_alias).or_else(|| {
                                // Check if this is an alias for a rust.* module.
                                self.namespace
                                    .aliases
                                    .get(namespace_or_alias)
                                    .and_then(|resolved| self.resolve_rust_library(resolved))
                            });

                        if let Some(lib) = rust_lib {
                            return self.compile_rust_library_call(&lib, func_name, args);
                        }

                        // Not a plain Rust library call either -- try `lib.TypeName/method`,
                        // a Rust-interop instance method or associated function.
                        if let Some(result) = self.try_compile_rust_type_method_call(
                            namespace_or_alias,
                            func_name,
                            args,
                        ) {
                            return result;
                        }
                    }

                    // Check if this function is from a .clip package (Phase 4)
                    if let Some(namespace_or_alias) = func.split('/').next() {
                        let func_name = func.split('/').nth(1);

                        // Resolve alias to actual namespace
                        let resolved_namespace = self
                            .namespace
                            .aliases
                            .get(namespace_or_alias)
                            .map(|s| s.as_str())
                            .unwrap_or(namespace_or_alias);

                        // Check if this namespace is from a .clip package
                        if self.is_clip_namespace(resolved_namespace) {
                            let i8_ptr_type = self.context.ptr_type(inkwell::AddressSpace::default());

                            // Auto-declare function from .clip package
                            // Use FULL resolved namespace for mangling
                            let full_func_name = if let Some(fname) = func_name {
                                format!("{}/{}", resolved_namespace, fname)
                            } else {
                                func.to_string()
                            };

                            let mangled_name = format!(
                                "clorus_{}",
                                full_func_name
                                    .replace('/', "_")
                                    .replace('.', "_")
                                    .replace('-', "_")
                            );

                            // Declare if not already declared
                            if self.module.get_function(&mangled_name).is_none() {
                                // All Clorus functions: (Value*, ..., Value*) -> Value*
                                // Plus environment parameter as last arg
                                let param_types: Vec<inkwell::types::BasicMetadataTypeEnum> =
                                    std::iter::repeat(i8_ptr_type.into())
                                        .take(args.len() + 1) // +1 for environment
                                        .collect();

                                let fn_type = i8_ptr_type.fn_type(&param_types, false);
                                self.module.add_function(&mangled_name, fn_type, None);

                                // Debug: Auto-declared .clip function
                                // eprintln!("   [DEBUG] Auto-declared .clip function: {} -> {}",
                                //     func, mangled_name);
                            }

                            // Now call it like a normal Clorus function
                            if let Some(function) = self.module.get_function(&mangled_name) {
                                let mark = self.temporaries.len();
                                let mut arg_values: Vec<inkwell::values::BasicMetadataValueEnum> =
                                    self.compile_arguments(args)?.into_iter().map(Into::into).collect();

                                // Add NULL environment (no captured variables for .clip functions)
                                let null_env = i8_ptr_type.const_null();
                                arg_values.push(null_env.into());

                                let call_result = self
                                    .builder
                                    .build_call(function, &arg_values, "call")
                                    .unwrap();
                                self.release_arguments(mark)?;

                                return Ok(call_result
                                    .try_as_basic_value()
                                    .left()
                                    .unwrap()
                                    .into_pointer_value());
                            }
                        }
                    }

                    // A qualified var holding a value rather than a defn -- a
                    // MultiFn, a function stored with def, a callable
                    // collection -- is called through the value.
                    let mark = self.temporaries.len();
                    if let Ok(value) = self.compile_argument(&Expr::Symbol(func.clone())) {
                        return self.compile_function_value_call(mark, value, args, "qualified_value_call");
                    }
                    return Err(format!(
                        "Unknown function: {}. Did you (use rust.{})?",
                        func,
                        func.split('/').next().unwrap()
                    ));
                }

                // Check if this is a clorus.core function call
                if self.is_core_function(func) {
                    return self.compile_core_call(func, args);
                }

                // Check if function name is a local variable (first-class functions)
                // This allows: (fn [f] (f 42))
                let func_var_ptr = self.variables.get(func).cloned();

                if let Some(var_ptr) = func_var_ptr {
                    // It's a variable - use dynamic dispatch via clorus_function_call
                    let i8_ptr_type = self.context.ptr_type(AddressSpace::default());
                    let raw_func_val = self
                        .builder
                        .build_load(i8_ptr_type, var_ptr, "load_func_var")
                        .unwrap()
                        .into_pointer_value();
                    let deref_fn = self
                        .module
                        .get_function("clorus_deref_var_value")
                        .ok_or("clorus_deref_var_value not declared")?;
                    let func_val = self
                        .builder
                        .build_call(deref_fn, &[raw_func_val.into()], "deref_func_var")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // The deref retains the callee.
                    let mark = self.temporaries.len();
                    self.hold_temporary(func_val);
                    return self.compile_function_value_call(mark, func_val, args, "dynamic_call");
                }

                // A local defn in the current namespace must shadow a
                // :refer/:rename import of the same name (matching Clojure:
                // a namespace's own definitions always win over anything
                // referred in), so the current-namespace mangled name has
                // to be tried BEFORE falling back to imports -- not after.
                // Checking imports first meant `(defn union [...] ...)`
                // shadowing a `:refer [union]` from clorus.set was silently
                // ignored: every direct call `(union a b)` kept resolving
                // to the imported one instead of the local definition.
                let current_ns_mangled = Self::mangle_symbol(&self.namespace.current, &func);
                let function_to_lookup = if self.functions.contains_key(&current_ns_mangled) {
                    current_ns_mangled
                } else if let Some(binding) = self.namespace.imports.get(func) {
                    // This is a referred symbol - create the mangled name
                    Self::qualified_symbol(&binding.namespace, &binding.symbol)
                } else {
                    current_ns_mangled
                };

                // Prefer direct/static function calls when possible (important for defn->defn calls),
                // and only fall back to global dynamic dispatch when no static target exists.
                let arity_variant = format!("{}_arity_{}", function_to_lookup, args.len());
                let fallback_arity_variant = format!("{}_arity_{}", func, args.len());
                let variadic_variant =
                    self.find_variadic_arity_variant(&function_to_lookup, args.len());
                let fallback_variadic_variant = if function_to_lookup != *func {
                    self.find_variadic_arity_variant(func, args.len())
                } else {
                    None
                };
                let has_static_target = self.functions.contains_key(&arity_variant)
                    || self.functions.contains_key(&fallback_arity_variant)
                    || variadic_variant
                        .as_ref()
                        .map(|name| self.functions.contains_key(name))
                        .unwrap_or(false)
                    || fallback_variadic_variant
                        .as_ref()
                        .map(|name| self.functions.contains_key(name))
                        .unwrap_or(false)
                    || self.functions.contains_key(&function_to_lookup)
                    || self.functions.contains_key(func);
                if !has_static_target {
                    let resolved_name = if Self::is_qualified_name(func) {
                        let parts: Vec<&str> = func.split('/').collect();
                        if parts.len() == 2 {
                            let namespace_or_alias = parts[0];
                            let var_name = parts[1];
                            let resolved_namespace = self
                                .namespace
                                .aliases
                                .get(namespace_or_alias)
                                .map(|s| s.as_str())
                                .unwrap_or(namespace_or_alias);
                            Self::mangle_symbol(&resolved_namespace, &var_name)
                        } else {
                            func.clone()
                        }
                    } else { Self::mangle_symbol(&self.namespace.current, &func) };

                    if let Some(global_ptr) = self
                        .globals
                        .get(&resolved_name, &self.module)
                        .map(|g| g.as_pointer_value())
                    {
                        let i8_ptr_type = self.context.ptr_type(AddressSpace::default());
                        let raw_func_val = self
                            .builder
                            .build_load(i8_ptr_type, global_ptr, "load_global_func_var")
                            .unwrap()
                            .into_pointer_value();
                        let deref_fn = self
                            .module
                            .get_function("clorus_deref_var_value")
                            .ok_or("clorus_deref_var_value not declared")?;
                        let func_val = self
                            .builder
                            .build_call(deref_fn, &[raw_func_val.into()], "deref_global_func_var")
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();

                        // The deref retains the callee.
                        let mark = self.temporaries.len();
                        self.hold_temporary(func_val);
                        return self.compile_function_value_call(mark, func_val, args, "global_dynamic_call");
                    }
                }

                // Look up the function (clone to avoid borrow issues)
                // Try the resolved name first, then fall back to simple name
                // For multi-arity functions, try to find the specific arity variant
                let mark = self.temporaries.len();
                let function = {
                    // Compile arguments first to know the count
                    let arg_values = self.compile_arguments(args)?;

                    // Resolve each candidate name completely, in priority
                    // order -- this namespace's own definition, then the
                    // referred or core one -- so a namespace's single-arity
                    // `max` is not passed over for core's `max_arity_2`.
                    let mut candidates = vec![function_to_lookup.clone()];
                    if function_to_lookup != *func {
                        candidates.push(func.clone());
                    }
                    let mut found = None;
                    for candidate in &candidates {
                        if let Some(resolved) = self.resolve_static_function(candidate, arg_values.len())? {
                            found = Some(resolved);
                            break;
                        }
                    }
                    let (resolved_name, f) = found.ok_or_else(|| {
                        format!(
                            "Undefined function: {} (tried {} and multi-arity variants)",
                            func, function_to_lookup
                        )
                    })?;
                    (resolved_name, f, arg_values)
                };

                let (resolved_name, function, arg_values) = function;
                self.compile_static_call(mark, &resolved_name, function, arg_values)
            }

            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                // Compile condition (returns Value*)
                let cond_val_ptr = self.compile_expr(condition)?;

                // An exception in the condition itself must propagate
                // immediately, never reach clorus_is_truthy (which would
                // just treat the exception wrapper as an ordinary, always-
                // truthy value -- confirmed: `(if (raises-exception) "then"
                // "else")` silently ran the "then" branch instead of
                // aborting). Neither branch gets evaluated in that case.
                let is_exception_fn = self
                    .module
                    .get_function("clorus_is_exception_i32")
                    .ok_or("clorus_is_exception_i32 not declared")?;
                let cond_is_exception = self
                    .builder
                    .build_call(is_exception_fn, &[cond_val_ptr.into()], "if_cond_is_exception")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let cond_is_exception_bool = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        cond_is_exception,
                        self.context.i32_type().const_zero(),
                        "if_cond_is_exception_bool",
                    )
                    .unwrap();

                let function = self
                    .builder
                    .get_insert_block()
                    .and_then(|block| block.get_parent())
                    .expect("No parent function");

                let cond_exception_bb = self.context.append_basic_block(function, "if_cond_exception");
                let cond_normal_bb = self.context.append_basic_block(function, "if_cond_normal");
                self.builder
                    .build_conditional_branch(cond_is_exception_bool, cond_exception_bb, cond_normal_bb)
                    .unwrap();

                self.builder.position_at_end(cond_normal_bb);

                // Use clorus_is_truthy to check if condition is truthy
                let is_truthy_fn = self
                    .module
                    .get_function("clorus_is_truthy")
                    .ok_or("clorus_is_truthy not declared")?;
                let truthy_result = self
                    .builder
                    .build_call(is_truthy_fn, &[cond_val_ptr.into()], "is_truthy")
                    .unwrap();
                let truthy_i32 = truthy_result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                if !self.borrows(condition) {
                    self.release_value(cond_val_ptr)?;
                }

                // Convert i32 to i1 (bool) for conditional branch
                let cond_bool = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        truthy_i32,
                        self.context.i32_type().const_int(0, false),
                        "ifcond",
                    )
                    .unwrap();

                // Create basic blocks
                let then_bb = self.context.append_basic_block(function, "then");
                let else_bb = self.context.append_basic_block(function, "else");
                let merge_bb = self.context.append_basic_block(function, "ifcont");

                // Build conditional branch
                self.builder
                    .build_conditional_branch(cond_bool, then_bb, else_bb)
                    .unwrap();

                // A branch that borrows, beside one that owns, is retained:
                // the `if` then owns its result on both paths (see `borrows`).
                let retain_then = self.borrows(then_branch) && !self.borrows(else_branch);
                let retain_else = self.borrows(else_branch) && !self.borrows(then_branch);

                // Build then block
                self.builder.position_at_end(then_bb);
                let then_val = self.compile_expr(then_branch)?;
                if retain_then {
                    self.retain_all(&[then_val])?;
                }

                // Only branch to merge if block doesn't already have a terminator (from recur/return/throw)
                let then_bb_after = self.builder.get_insert_block().unwrap();
                let then_has_terminator = then_bb_after.get_terminator().is_some();
                if !then_has_terminator {
                    self.builder.build_unconditional_branch(merge_bb).unwrap();
                }
                let then_bb = self.builder.get_insert_block().unwrap();

                // Build else block
                self.builder.position_at_end(else_bb);
                let else_val = self.compile_expr(else_branch)?;
                if retain_else {
                    self.retain_all(&[else_val])?;
                }

                // Only branch to merge if block doesn't already have a terminator
                let else_bb_after = self.builder.get_insert_block().unwrap();
                let else_has_terminator = else_bb_after.get_terminator().is_some();
                if !else_has_terminator {
                    self.builder.build_unconditional_branch(merge_bb).unwrap();
                }
                let else_bb = self.builder.get_insert_block().unwrap();

                // The condition-is-exception path always reaches merge_bb
                // unconditionally (it never touches then/else at all), so
                // merge_bb is always reachable now regardless of whether
                // the then/else branches themselves terminate abnormally.
                self.builder.position_at_end(cond_exception_bb);
                self.builder.build_unconditional_branch(merge_bb).unwrap();

                // Build merge block with phi node (phi node type is now Value*)
                self.builder.position_at_end(merge_bb);

                let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                let phi = self.builder.build_phi(value_ptr_type, "iftmp").unwrap();
                phi.add_incoming(&[(&cond_val_ptr, cond_exception_bb)]);
                if !then_has_terminator {
                    phi.add_incoming(&[(&then_val, then_bb)]);
                }
                if !else_has_terminator {
                    phi.add_incoming(&[(&else_val, else_bb)]);
                }

                Ok(phi.as_basic_value().into_pointer_value())
            }

            Expr::Ns {
                name,
                requires,
                rust_imports,
            } => {
                // Update namespace context
                self.namespace.current = name.clone();

                for spec in requires {
                    self.namespace.apply_require(spec)?;
                }

                // Process rust imports - register aliases AND declare FFI functions
                for rust_import in rust_imports {
                    if let Some(ref alias) = rust_import.alias {
                        // Register as rust.library format (keep hyphens as-is for lookup)
                        let rust_module = format!("rust.{}", rust_import.library);
                        self.namespace.aliases.insert(alias.clone(), rust_module);
                    }

                    // Declare FFI functions for this library
                    if let Some(lib) = self.resolve_rust_library(&rust_import.library) {
                        self.declare_rust_library_functions(&lib)?;
                    }
                }

                self.nil_value()
            }

            Expr::Require { specs } => {
                for spec in specs {
                    self.namespace.apply_require(spec)?;
                }

                self.nil_value()
            }

            Expr::Declare { names } => {
                // As in Clojure, declare interns vars without values. Calls
                // compiled before the definition go through the var.
                for name in names {
                    self.add_forward_declaration(name);
                }
                self.nil_value()
            }

            Expr::Use { module, imports: _ } => {
                // Check if this is a registered Rust FFI library
                if module.starts_with("rust.") {
                    let lib_name = module.strip_prefix("rust.").unwrap();

                    if let Some(lib) = self.resolve_rust_library(lib_name) {
                        // Auto-declare all functions from this library
                        self.declare_rust_library_functions(&lib)?;
                    } else {
                        return Err(format!(
                            "Unknown rust module: {}. Add it to rust-dependencies in Clorus.toml.",
                            module
                        ));
                    }
                } else if module == "clorus.core" {
                    self.declare_core_functions();
                } else if self.is_clip_namespace(module) {
                    // Module is from a .clip package or registered local module
                    // Functions from these modules are available at runtime via FFI
                    // No need to declare anything here
                } else {
                    return Err(format!("Unknown module: {}", module));
                }

                self.nil_value()
            }

            Expr::List(list) if !list.is_empty() => {
                // Handle keyword calls: (:key map) => (get map :key)
                if let Expr::Keyword(key) = &list[0] {
                    if list.len() == 2 {
                        // Keyword call with one argument: (:key map) => (get map :key)
                        return self.compile_core_call(
                            "get",
                            &[list[1].clone(), Expr::Keyword(key.clone())],
                        );
                    } else if list.len() == 3 {
                        // Keyword call with default: (:key map default) => (get map :key default)
                        return self.compile_core_call(
                            "get",
                            &[list[1].clone(), Expr::Keyword(key.clone()), list[2].clone()],
                        );
                    } else {
                        return Err(format!("Keyword call {:?} requires 1 or 2 arguments", key));
                    }
                }

                // Handle (op arg1 arg2 ...)
                if let Expr::Symbol(op) = &list[0] {
                    match Self::numeric_op(op) {
                        Some((binary, variadic)) => self.compile_numeric_op(binary, variadic, &list[1..]),
                        None if op == "mod" => self.compile_mod(&list[1..]),
                        None => Err(format!("Unknown operator: {}", op)),
                    }
                } else {
                    let mark = self.temporaries.len();
                    let function_value = self.compile_argument(&list[0])?;
                    self.compile_function_value_call(
                        mark,
                        function_value,
                        &list[1..],
                        "expression_function_call",
                    )
                }
            }

            // `()` evaluates to the empty list, as in Clojure.
            Expr::List(_) => {
                let empty = self
                    .module
                    .get_function("clorus_list_empty")
                    .ok_or("clorus_list_empty not declared")?;
                Ok(self
                    .builder
                    .build_call(empty, &[], "empty_list")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

        }
    }

    pub fn get_module(&self) -> &Module<'ctx> {
        &self.module
    }

    /// Finish the module being compiled and continue in a new, empty one
    /// named `name`, as a program loads form by form. Forms compiled next
    /// refer to what earlier modules defined through declarations, which
    /// the JIT links by symbol; the runtime and library declarations carry
    /// over. The caller keeps the finished module alive, normally by adding
    /// it to the execution engine: later modules refer to its definitions.
    pub fn take_module(&mut self, name: &str) -> Module<'ctx> {
        let next = self.context.create_module(name);
        let finished = std::mem::replace(&mut self.module, next);
        for function in finished.get_functions() {
            let symbol = function.get_name().to_str().expect("LLVM symbol names are UTF-8");
            if function.count_basic_blocks() > 0 {
                self.finished_symbols.insert(symbol.to_string());
            } else if self.module.get_function(symbol).is_none() {
                self.module.add_function(symbol, function.get_type(), None);
            }
        }
        for global in finished.get_globals() {
            if global.get_initializer().is_some() {
                let symbol = global.get_name().to_str().expect("LLVM symbol names are UTF-8");
                self.finished_symbols.insert(symbol.to_string());
            }
        }
        // Top-level code goes into a function of the new module.
        self.global_init_fn = None;
        self.global_init_block = None;
        self.builder.clear_insertion_position();
        finished
    }

    /// The LLVM symbol of the global that holds the value of the var
    /// `namespace/name` (a `def` or `defn`), if it is defined.
    pub fn var_symbol(&self, namespace: &str, name: &str) -> Option<String> {
        self.globals.symbol(&Self::mangle_symbol(namespace, name))
    }

    /// The global slot of `mangled_name`, created (holding null) if new.
    pub(super) fn global_slot(&mut self, mangled_name: &str) -> GlobalValue<'ctx> {
        if let Some(global) = self.globals.get(mangled_name, &self.module) {
            return global;
        }
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
        let global = self.module.add_global(
            value_ptr_type,
            Some(AddressSpace::default()),
            &Self::symbol_name(mangled_name),
        );
        global.set_initializer(&value_ptr_type.const_null());
        self.globals.insert(mangled_name.to_string(), global);
        global
    }

    /// A new reference to nil.
    pub(super) fn nil_value(&self) -> Result<PointerValue<'ctx>, String> {
        let nil_fn = self.module.get_function("clorus_value_nil").ok_or("clorus_value_nil not declared")?;
        let call = self.builder.build_call(nil_fn, &[], "nil").map_err(|e| e.to_string())?;
        Ok(call.try_as_basic_value().left().ok_or("clorus_value_nil returns no value")?.into_pointer_value())
    }

    /// Release a value this code owns.
    pub(super) fn release_value(&self, value: PointerValue<'ctx>) -> Result<(), String> {
        let release = self.module.get_function("clorus_release").ok_or("clorus_release not declared")?;
        self.builder.build_call(release, &[value.into()], "release").unwrap();
        Ok(())
    }

    /// `def` of `name` in the current namespace: its var, with root `value`
    /// (borrowed) and `metadata`, interned in the var's global; returns the
    /// var, which `def` evaluates to.
    pub(super) fn define_var(
        &mut self,
        name: &str,
        value: PointerValue<'ctx>,
        metadata: &Option<Vec<(Expr, Expr)>>,
    ) -> Result<PointerValue<'ctx>, String> {
        let mangled_name = Self::mangle_symbol(&self.namespace.current, name);
        let global = self.global_slot(&mangled_name);
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
        let meta = match metadata {
            Some(entries) if !entries.is_empty() => Some(self.compile_expr(&Expr::Map(entries.clone()))?),
            _ => None,
        };
        let qualified = format!("{}/{}", self.namespace.current, name);
        let name_str = self.builder.build_global_string_ptr(&qualified, "var_name").unwrap();
        let define = self
            .module
            .get_function("clorus_define_var")
            .ok_or("clorus_define_var not declared")?;
        let var = self
            .builder
            .build_call(
                define,
                &[
                    global.as_pointer_value().into(),
                    name_str.as_pointer_value().into(),
                    value.into(),
                    meta.unwrap_or(value_ptr_type.const_null()).into(),
                ],
                "var",
            )
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();
        if let Some(meta) = meta {
            self.release_value(meta)?;
        }
        Ok(var)
    }

    /// `name` without its namespace when it names a core var: unqualified,
    /// or qualified with the core namespace or an alias of it.
    fn core_operator_name<'n>(&self, name: &'n str) -> Option<&'n str> {
        match name.split_once('/') {
            Some((namespace, bare)) if !namespace.is_empty() && !bare.is_empty() => {
                let namespace = self.namespace.aliases.get(namespace).map(|s| s.as_str()).unwrap_or(namespace);
                matches!(namespace, "clorus.core" | "clojure.core").then_some(bare)
            }
            _ => Some(name),
        }
    }

    /// The names of the core functions the compiler compiles itself
    /// (`count`, `+`, ...), as opposed to those the startup stdlib defines.
    pub fn intrinsic_names() -> impl Iterator<Item = &'static str> {
        Self::CORE_FUNCTIONS
            .iter()
            .copied()
            .chain(Self::NUMERIC_OPS.iter().map(|(symbol, _, _)| *symbol))
            .chain(Self::RUNTIME_PRIMITIVES.iter().map(|(name, _, _)| *name))
    }

    /// Whether `name` is a core var: defined by the startup stdlib, or
    /// compiled by the compiler itself (`+`, `count`, ...).
    pub fn is_core_name(&self, name: &str) -> bool {
        self.globals.contains_key(&Self::mangle_symbol(Self::CORE_NAMESPACE, name))
            || self.functions.contains_key(&Self::mangle_symbol(Self::CORE_NAMESPACE, name))
            || Self::numeric_op(name).is_some()
            || self.is_core_function(name)
    }

    /// Whether the module being compiled defines anything yet.
    pub fn has_definitions(&self) -> bool {
        self.module.get_functions().any(|f| f.count_basic_blocks() > 0)
            || self.module.get_globals().any(|g| g.get_initializer().is_some())
    }

    /// Whether a module finished by `take_module` defines `symbol`.
    pub fn defines_symbol(&self, symbol: &str) -> bool {
        self.finished_symbols.contains(symbol)
    }

    /// Add a function the current module defines, under `symbol` unless an
    /// earlier module defined that symbol (see `finished_symbols`).
    pub(super) fn add_defined_function(
        &mut self,
        symbol: &str,
        fn_type: inkwell::types::FunctionType<'ctx>,
    ) -> FunctionValue<'ctx> {
        if !self.finished_symbols.contains(symbol) {
            return self.module.add_function(symbol, fn_type, None);
        }
        let fresh = (1..)
            .map(|n| format!("{symbol}.{n}"))
            .find(|candidate| {
                !self.finished_symbols.contains(candidate)
                    && self.module.get_function(candidate).is_none()
            })
            .expect("an unused symbol exists");
        self.module.add_function(&fresh, fn_type, None)
    }

    pub fn get_builder(&self) -> &Builder<'ctx> {
        &self.builder
    }

    /// Check the module being compiled; see `verify_module`.
    pub fn verify(&self) -> Result<(), String> {
        Self::verify_module(&self.module)
    }

    /// Check `module` with LLVM's verifier, and that every stack slot is in
    /// its function's entry block (see `entry_alloca`). Either failing is a
    /// compiler bug; reporting it here turns a crash in instruction
    /// selection, or a stack that grows on every loop iteration, into an
    /// error that names the problem.
    pub fn verify_module(module: &Module<'ctx>) -> Result<(), String> {
        module.verify().map_err(|error| {
            format!("internal compiler error: invalid LLVM IR\n{}", error.to_string().trim_end())
        })?;
        for function in module.get_functions() {
            for block in function.get_basic_blocks().into_iter().skip(1) {
                let mut instruction = block.get_first_instruction();
                while let Some(current) = instruction {
                    if current.get_opcode() == inkwell::values::InstructionOpcode::Alloca {
                        return Err(format!(
                            "internal compiler error: stack slot {:?} of {} is not in its entry block",
                            current.get_name().unwrap_or_default(),
                            function.get_name().to_string_lossy()
                        ));
                    }
                    instruction = current.get_next_instruction();
                }
            }
        }
        Ok(())
    }

    pub fn add_function(&mut self, name: String, function: FunctionValue<'ctx>) {
        self.functions.insert(name, function);
    }

    /// Intern a var for `name` in the current namespace without a value,
    /// as `(declare name)` does. References compiled before the definition
    /// load the var at run time; the later `def`/`defn` stores into the same
    /// slot. No placeholder LLVM function is created, so nothing compiled
    /// earlier can be left calling a deleted prototype.
    pub fn add_forward_declaration(&mut self, name: &str) {
        self.forward_declarations.insert(name.to_string());
        let mangled_name = Self::mangle_symbol(&self.namespace.current, name);
        if self.globals.contains_key(&mangled_name) {
            return;
        }
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
        // Distinct LLVM name: functions and globals share one symbol table.
        let global = self.module.add_global(
            value_ptr_type,
            Some(AddressSpace::default()),
            &Self::symbol_name(&format!("{mangled_name}.var")),
        );
        global.set_initializer(&value_ptr_type.const_null());
        self.globals.insert(mangled_name, global);
    }

    /// Symbol for `name` defined in `namespace`: unchanged in `user`,
    /// otherwise `clorus_<ns>_<name>` with `.` and `-` mapped to `_`.
    /// The definition a namespace-qualified symbol names. `clorus.core`
    /// (`clojure.core`) is the startup stdlib, compiled into the root
    /// namespace, unless the name is defined under `clorus.core` itself.
    pub(super) fn qualified_target(&self, namespace: &str, name: &str) -> String {
        let own = Self::mangle_symbol(namespace, name);
        if namespace == "clorus.core"
            && !self.functions.contains_key(&own)
            && !self.globals.contains_key(&own)
        {
            Self::mangle_symbol(Self::CORE_NAMESPACE, name)
        } else {
            own
        }
    }

    /// The object-file symbol of a function compiled from Clorus source.
    /// Names of the root namespace are bare (`send`, `read`), and would
    /// otherwise bind to, or replace, the C library functions of the same
    /// name when the program is linked; qualified names already carry the
    /// `clorus_` prefix.
    pub(super) fn symbol_name(name: &str) -> String {
        if name.starts_with("clorus_") {
            name.to_string()
        } else {
            format!("clorus_user_{name}")
        }
    }

    pub(super) fn mangle_symbol(namespace: &str, name: &str) -> String {
        if namespace == "user" {
            name.to_string()
        } else {
            Self::qualified_symbol(namespace, name)
        }
    }

    /// `clorus_<ns>_<name>` with `.` and `-` mapped to `_`.
    pub(super) fn qualified_symbol(namespace: &str, name: &str) -> String {
        format!(
            "clorus_{}_{}",
            namespace.replace('.', "_").replace('-', "_"),
            name.replace('-', "_")
        )
    }
}
