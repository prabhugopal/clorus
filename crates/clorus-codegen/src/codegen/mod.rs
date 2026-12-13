mod arithmetic;
mod arity;
mod calls;
/// LLVM Code Generation for Clorus
mod closures;
mod core_calls;
mod declarations;
mod ffi_calls;
mod functions;
mod go_plan;
mod go_machine;
mod multimethods;
mod patterns;
mod quotes;
mod rust_library;
mod rust_methods;
#[cfg(test)]
mod tests;

use clorus_syntax::{Expr, MapPatternKey, Pattern};
use clorus_types::{FfiFunction, FfiType};
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{
    BasicMetadataValueEnum, FloatValue, FunctionValue, GlobalValue, IntValue, PhiValue,
    PointerValue,
};
use inkwell::AddressSpace;
use inkwell::{FloatPredicate, IntPredicate};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

// Import namespace context
use crate::namespace_context::NamespaceContext;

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

/// Context for loop/recur compilation
#[derive(Clone)]
struct LoopContext<'ctx> {
    /// The basic block to jump to when recur is called
    loop_start: BasicBlock<'ctx>,
    /// The basic block after the loop (for normal exit)
    loop_end: BasicBlock<'ctx>,
    /// The binding variable names in order
    binding_names: Vec<String>,
    /// Phi nodes for loop parameters (for proper recur updates)
    phi_nodes: Vec<PhiValue<'ctx>>,
    /// Set only for a variadic function's implicit self-loop (see
    /// setup_fn_recur_loop): a phi node carrying the rest-param vector.
    /// When present, recur may pass more args than phi_nodes.len() --
    /// the extras get packed into a fresh vector fed to this phi, matching
    /// how a normal call to this function packs trailing args. Real `loop`
    /// forms never set this; their recur must match binding count exactly.
    rest_phi: Option<PhiValue<'ctx>>,
}

#[derive(Clone)]
struct RecurFnContext {
    name: String,
    fixed_param_count: usize,
    has_rest_param: bool,
}

#[derive(Debug, Clone)]
struct MultimethodMethod<'ctx> {
    dispatch_value: Expr,
    function: FunctionValue<'ctx>,
    arity: usize,
}

pub struct CodeGen<'ctx> {
    context: &'ctx Context,
    module: Module<'ctx>,
    builder: Builder<'ctx>,
    /// Symbol table mapping variable names to their alloca pointers (local variables)
    variables: HashMap<String, PointerValue<'ctx>>,
    /// Global variables defined with (def ...)
    globals: HashMap<String, GlobalValue<'ctx>>,
    /// Function table mapping function names to their LLVM functions
    functions: HashMap<String, FunctionValue<'ctx>>,
    /// Function signature metadata for direct-call argument shaping
    /// Maps function name -> (fixed_param_count, has_rest_param)
    function_signatures: HashMap<String, (usize, bool)>,
    /// Uniform call-frame adapters for compiler-generated functions.
    /// Direct calls keep using `functions`; values passed through locals or
    /// higher-order APIs use these adapters instead.
    function_call_frames: HashMap<String, FunctionValue<'ctx>>,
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
    /// Current named function context for recur fallback outside loop.
    current_recur_fn: Option<RecurFnContext>,
    /// Forward declared functions (from declare form) - allows mutual recursion
    forward_declarations: HashSet<String>,
    /// Namespaces provided by .clip packages (Phase 4)
    clip_namespaces: HashSet<String>,
    /// Parameter context for nested closures to capture defn parameters
    parameter_context: HashMap<String, PointerValue<'ctx>>,
    /// Compilation start time for timeout detection
    compile_start: Instant,
    /// Compilation timeout duration
    compile_timeout: Duration,
    /// Number of expressions compiled (for progress tracking)
    expr_count: usize,
    /// Protocol methods for automatic dispatch
    /// Maps method_name -> (protocol_name, param_count)
    protocol_methods: HashMap<String, (String, usize)>,
    /// Multimethod dispatch expressions by multimethod name
    multimethod_dispatch: HashMap<String, Expr>,
    /// Registered multimethod methods by multimethod name
    multimethod_methods: HashMap<String, Vec<MultimethodMethod<'ctx>>>,
    /// Preference pairs (preferred, over) by multimethod name
    multimethod_preferences: HashMap<String, Vec<(Expr, Expr)>>,
    /// Lazy global init function for top-level defs in REPL/JIT
    global_init_fn: Option<FunctionValue<'ctx>>,
    global_init_block: Option<BasicBlock<'ctx>>,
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
            globals: HashMap::new(),
            functions: HashMap::new(),
            function_signatures: HashMap::new(),
            function_call_frames: HashMap::new(),
            rust_libraries: HashMap::new(),
            namespace: NamespaceContext::default_namespace(),
            generated_symbol_prefix: Self::sanitize_symbol_fragment(module_name),
            lambda_counter: 0,
            loop_context: None,
            current_recur_fn: None,
            forward_declarations: HashSet::new(),
            clip_namespaces: HashSet::new(),
            parameter_context: HashMap::new(),
            compile_start: Instant::now(),
            compile_timeout: Duration::from_secs(60), // 60 second default timeout
            expr_count: 0,
            protocol_methods: HashMap::new(),
            multimethod_dispatch: HashMap::new(),
            multimethod_methods: HashMap::new(),
            multimethod_preferences: HashMap::new(),
            global_init_fn: None,
            global_init_block: None,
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
            let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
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
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                self.builder.position_at_end(block);
                let _ = self
                    .builder
                    .build_return(Some(&value_ptr_type.const_null()));
            }
        }
    }

    fn is_core_function(&self, func: &str) -> bool {
        const CORE_FUNCTIONS: &[&str] = &[
            "slurp",
            "spit",
            "get",
            "nth",
            "first",
            "rest",
            "last",
            "count",
            "empty",
            "reduce",
            "apply",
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
            "satisfies?",
            "extends?",
            "implements?",
            // Agent operations
            "agent",
            "send",
            "await",
            "await-for",
            "agent-error",
            // Atom operations
            "atom",
            "reset!",
            "swap!",
            "deref",
            "compare-and-set!",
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
            "split",
            "join",
            "upper-case",
            "lower-case",
            "trim",
            "trim-left",
            "trim-right",
            "replace",
            "replace-first",
            "compare",
            "__clorus_compare_values",
            "__clorus_conj",
            "__clorus_seq_cons",
            "re-find",
            "re-matches",
            "re-seq",
            "re-replace",
            "re-replace-first",
            "gensym",
            "string?",
            "char?",
            "starts-with?",
            "ends-with?",
            "includes?",
            "char-at",
            "index-of",
            "last-index-of",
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
            "__clorus_regex_valid",
            "__clorus_reduced",
            "lazy-seq",
            "seq",
            // Collection helpers
            "merge",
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
            "flatten",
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

        CORE_FUNCTIONS.contains(&func)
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


    /// Create a stack allocation for a variable (stores Value*)
    fn create_entry_block_alloca(&self, name: &str) -> PointerValue<'ctx> {
        let builder = self.context.create_builder();

        // Find the entry block of the current function
        let function = self
            .builder
            .get_insert_block()
            .and_then(|block| block.get_parent())
            .expect("No parent function");

        let entry = function.get_first_basic_block().unwrap();

        match entry.get_first_instruction() {
            Some(first_instr) => builder.position_before(&first_instr),
            None => builder.position_at_end(entry),
        }

        // Allocate Value* pointer (i8* in LLVM)
        let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
        builder.build_alloca(value_ptr_type, name).unwrap()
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
    fn compile_function_value_call(
        &mut self,
        function_value: PointerValue<'ctx>,
        args: &[Expr],
        label: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
        let mut arg_values = Vec::with_capacity(args.len());
        for arg in args {
            arg_values.push(self.compile_expr(arg)?);
        }

        let args_array_ptr = if arg_values.is_empty() {
            value_ptr_type.ptr_type(AddressSpace::default()).const_null()
        } else {
            let array_type = value_ptr_type.array_type(arg_values.len() as u32);
            let array_alloca = self
                .builder
                .build_alloca(array_type, &format!("{}_args", label))
                .unwrap();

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
                    value_ptr_type.ptr_type(AddressSpace::default()),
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

        Ok(call_result
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value())
    }

    /// True if `expr`, in tail position, might evaluate to a bare symbol
    /// read (a *borrowed* alias of an existing binding -- see
    /// retain_if_bare_symbol_alias) rather than a freshly-created value.
    /// Looks through `if`/`do` tail positions (the common "validate and
    /// return unchanged" shape, e.g. `(if (number? n) n (throw ...))`)
    /// without trying to prove anything about non-tail positions or other
    /// expression kinds -- conservative in the "might retain a value that
    /// didn't strictly need it" direction, never in the direction that
    /// misses a real alias.
    fn expr_may_yield_bare_symbol(expr: &Expr) -> bool {
        match expr {
            Expr::Symbol(_) => true,
            Expr::If {
                then_branch,
                else_branch,
                ..
            } => {
                Self::expr_may_yield_bare_symbol(then_branch)
                    || Self::expr_may_yield_bare_symbol(else_branch)
            }
            Expr::Do { exprs } => exprs
                .last()
                .map(Self::expr_may_yield_bare_symbol)
                .unwrap_or(false),
            // `let`/`letfn` don't create a new ownership boundary -- their
            // tail position is whatever their body's tail position is (e.g.
            // `(let [v (if override (get override k :__missing) :__missing)]
            // (if (= v :__missing) (get @active-theme k default) v))`, whose
            // outer body must be inspected the same as a bare `if`).
            Expr::Let { body, .. } => Self::expr_may_yield_bare_symbol(body),
            Expr::Letfn { body, .. } => Self::expr_may_yield_bare_symbol(body),
            _ => false,
        }
    }

    /// Retain `value` if `source_expr` might evaluate (in tail position) to
    /// a bare symbol read.
    ///
    /// Compiling `Expr::Symbol` for a local/global never retains -- it's
    /// just a load, a *borrowed* read (see the Expr::Symbol case above),
    /// which is correct for most uses (arithmetic operands, call arguments,
    /// etc.) since those don't keep the value around past the read.
    ///
    /// But two call sites give a borrowed read its own independent,
    /// unconditionally-released lifetime instead of just using it in place:
    /// a `let` binding whose value expression is a bare symbol (aliasing an
    /// existing, still-live binding into a new name), and a function body
    /// whose top-level expression resolves to a bare symbol (returning a
    /// parameter or other local directly, which the caller then treats as
    /// an owned return value) -- including through an `if`/`do` guard
    /// clause like `ensure-number`'s `(if (number? n) n (throw ...))`. In
    /// both cases, without retaining here first, the eventual release drops
    /// a reference the alias was never entitled to -- which can free the
    /// value out from under whoever else still holds it (the original
    /// binding, or the caller's own argument). Reproduced as a crash inside
    /// clorus_sub when the freed memory gets reused before the original
    /// holder reads it again; see tests/language/test-numeric.clr and its
    /// `round` -> `floor` -> `ensure-number` call chain.
    pub(super) fn retain_if_bare_symbol_alias(
        &mut self,
        source_expr: &Expr,
        value: PointerValue<'ctx>,
    ) -> Result<(), String> {
        if Self::expr_may_yield_bare_symbol(source_expr) {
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

    /// Set up exception handling personality function for a function
    fn set_personality_function(&self, function: FunctionValue<'ctx>) {
        let personality_fn = self
            .module
            .get_function("__gxx_personality_v0")
            .expect("__gxx_personality_v0 not declared");
        function.set_personality_function(personality_fn);
    }


    /// Compile an expression to a Value*
    /// All expressions now return boxed values
    pub fn compile_expr(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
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

                        // Generate mangled name for global lookup
                        // const/PADDING-SMALL with const=utils.constants
                        // -> clorus_utils_constants_PADDING_SMALL
                        if resolved_namespace == "user" {
                            var_name.to_string()
                        } else {
                            format!(
                                "clorus_{}_{}",
                                resolved_namespace.replace('.', "_").replace('-', "_"),
                                var_name.replace('-', "_")
                            )
                        }
                    } else {
                        name.clone()
                    }
                } else {
                    // Unqualified name - first honor :refer/:rename imports, then current namespace
                    if let Some(binding) = self.namespace.imports.get(name) {
                        format!(
                            "clorus_{}_{}",
                            binding.namespace.replace('.', "_").replace('-', "_"),
                            binding.symbol.replace('-', "_")
                        )
                    } else if self.namespace.current == "user" {
                        name.clone()
                    } else {
                        format!(
                            "clorus_{}_{}",
                            self.namespace.current.replace('.', "_").replace('-', "_"),
                            name.replace('-', "_")
                        )
                    }
                };

                // BUGFIX: Check LOCALS first to allow shadowing of globals
                // Locals are never namespace-mangled (always use simple name)
                if let Some(ptr) = self.variables.get(name) {
                    // Load Value* from local variable
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let val = self.builder.build_load(value_ptr_type, *ptr, name).unwrap();
                    let val_ptr = val.into_pointer_value();
                    Ok(val_ptr)
                } else if let Some(global) = self.globals.get(&resolved_name) {
                    // Load Value* from global variable (namespace-mangled)
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let val = self
                        .builder
                        .build_load(value_ptr_type, global.as_pointer_value(), &resolved_name)
                        .unwrap();
                    let val_ptr = val.into_pointer_value();
                    self.maybe_deref_var_value(val_ptr, "symbol_global")
                } else {
                    // Built-in arithmetic/comparison operators as first-class function values.
                    // This enables forms like `(reduce + [1 2 3])` with Clojure-like semantics.
                    // These wrap the *_variadic runtime functions, not the raw 2-arg
                    // primitives (clorus_add etc.) directly: real Clojure's `+`/`-`/`*`//`/
                    // `=`/`<`/`>`/`<=`/`>=` all accept 0, 1, or N arguments with real
                    // semantics at each arity (e.g. `(+ 5)` => 5, `(< 1 2 3)` => true),
                    // and clorus_function_call enforces an exact arity match for any
                    // non-variadic function value -- wrapping the 2-arg primitive as a
                    // fixed arity=2 value would make `(reduce + coll)` silently return nil
                    // the moment coll has anything other than exactly 2 elements. The
                    // negative arity encodes "0 fixed args, then a rest vector" per
                    // clorus_function_call's variadic calling convention.
                    if !Self::is_qualified_name(name) {
                        let builtin_fn = match name.as_str() {
                            "+" => Some(("clorus_add_variadic", -1)),
                            "-" => Some(("clorus_sub_variadic", -1)),
                            "*" => Some(("clorus_mul_variadic", -1)),
                            "/" => Some(("clorus_div_variadic", -1)),
                            "=" => Some(("clorus_eq_variadic", -1)),
                            "<" => Some(("clorus_lt_variadic", -1)),
                            ">" => Some(("clorus_gt_variadic", -1)),
                            "<=" => Some(("clorus_lte_variadic", -1)),
                            ">=" => Some(("clorus_gte_variadic", -1)),
                            _ => None,
                        };

                        if let Some((runtime_name, arity)) = builtin_fn {
                            if let Some(function) = self.module.get_function(runtime_name) {
                                let func_new_fn = self
                                    .module
                                    .get_function("clorus_function_new")
                                    .ok_or("clorus_function_new not declared")?;

                                let func_ptr = function.as_global_value().as_pointer_value();
                                let i8_ptr_type =
                                    self.context.i8_type().ptr_type(AddressSpace::default());
                                let func_ptr_cast = self
                                    .builder
                                    .build_pointer_cast(
                                        func_ptr,
                                        i8_ptr_type,
                                        "builtin_func_ptr_cast",
                                    )
                                    .unwrap();

                                let arity_val =
                                    self.context.i32_type().const_int(arity as u64, true);
                                let value_ptr_type =
                                    self.context.i8_type().ptr_type(AddressSpace::default());
                                let env_ptr = value_ptr_type.const_null();
                                let env_size = self.context.i32_type().const_int(0, false);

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
                                        "builtin_func_value",
                                    )
                                    .unwrap();

                                return Ok(func_val
                                    .try_as_basic_value()
                                    .left()
                                    .unwrap()
                                    .into_pointer_value());
                            }
                        }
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

                            // Generate mangled name: demos.textfield-demo/render -> clorus_demos_textfield_demo_render
                            let mangled_name = format!(
                                "clorus_{}_{}",
                                resolved_namespace.replace('.', "_").replace('-', "_"),
                                func_name.replace('-', "_")
                            );

                            self.functions
                                .get(&mangled_name)
                                .map(|f| (mangled_name, *f))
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
                            .get_key_value(name)
                            .map(|(k, f)| (k.clone(), *f))
                            .or_else(|| {
                                // Try mangled name for current namespace
                                let mangled_name = if self.namespace.current == "user" {
                                    name.clone()
                                } else {
                                    format!(
                                        "clorus_{}_{}",
                                        self.namespace.current.replace('.', "_").replace('-', "_"),
                                        name.replace('-', "_")
                                    )
                                };
                                self.functions
                                    .get(&mangled_name)
                                    .map(|f| (mangled_name, *f))
                            })
                            .or_else(|| {
                                if let Some(binding) = self.namespace.imports.get(name) {
                                    let mangled_name = format!(
                                        "clorus_{}_{}",
                                        binding.namespace.replace('.', "_").replace('-', "_"),
                                        binding.symbol.replace('-', "_")
                                    );
                                    self.functions
                                        .get(&mangled_name)
                                        .map(|f| (mangled_name, *f))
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
                        if let Some(global) = self.globals.get(&resolved_name).copied() {
                            let value_ptr_type =
                                self.context.i8_type().ptr_type(AddressSpace::default());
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

                        // Function reference - wrap in function value
                        // Compiler-generated functions use a call-frame adapter
                        // when passed as values. Native runtime functions retain
                        // their explicit ABI through the legacy constructor.
                        let call_frame = self.function_call_frames.get(&resolved_name).copied();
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
                        let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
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
                            self.context.i8_type().ptr_type(AddressSpace::default());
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
                let new_value = self.compile_expr(value)?;

                // Local assignment path (including binding-expanded locals).
                if let Some(ptr) = self.variables.get(target) {
                    self.builder.build_store(*ptr, new_value).unwrap();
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
                        if resolved_namespace == "user" {
                            var_name.to_string()
                        } else {
                            format!(
                                "clorus_{}_{}",
                                resolved_namespace.replace('.', "_").replace('-', "_"),
                                var_name.replace('-', "_")
                            )
                        }
                    } else {
                        target.clone()
                    }
                } else if let Some(binding) = self.namespace.imports.get(target) {
                    format!(
                        "clorus_{}_{}",
                        binding.namespace.replace('.', "_").replace('-', "_"),
                        binding.symbol.replace('-', "_")
                    )
                } else if self.namespace.current == "user" {
                    target.clone()
                } else {
                    format!(
                        "clorus_{}_{}",
                        self.namespace.current.replace('.', "_").replace('-', "_"),
                        target.replace('-', "_")
                    )
                };

                let global = self
                    .globals
                    .get(&resolved_name)
                    .ok_or_else(|| format!("set! target is not assignable: {}", target))?;
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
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
                let set_res = self
                    .builder
                    .build_call(
                        var_set_fn,
                        &[var_ptr.into(), new_value.into()],
                        "set_var_root",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                let then_end = self.builder.get_insert_block().unwrap();
                self.builder.build_unconditional_branch(merge_bb).unwrap();

                self.builder.position_at_end(else_bb);
                self.builder
                    .build_store(global.as_pointer_value(), new_value)
                    .unwrap();
                let else_end = self.builder.get_insert_block().unwrap();
                self.builder.build_unconditional_branch(merge_bb).unwrap();

                self.builder.position_at_end(merge_bb);
                let assigned = self
                    .builder
                    .build_phi(value_ptr_type, "set_assigned")
                    .unwrap();
                assigned.add_incoming(&[(&set_res, then_end), (&new_value, else_end)]);
                Ok(assigned.as_basic_value().into_pointer_value())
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

                        if resolved_namespace == "user" {
                            var_name.to_string()
                        } else {
                            format!(
                                "clorus_{}_{}",
                                resolved_namespace.replace('.', "_").replace('-', "_"),
                                var_name.replace('-', "_")
                            )
                        }
                    } else {
                        name.clone()
                    }
                } else if self.namespace.current == "user" {
                    name.clone()
                } else {
                    format!(
                        "clorus_{}_{}",
                        self.namespace.current.replace('.', "_").replace('-', "_"),
                        name.replace('-', "_")
                    )
                };

                if let Some(global) = self.globals.get(&resolved_name) {
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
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

            Expr::Nil => {
                // Nil represented as boxed nil value
                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let call_result = self.builder.build_call(nil_fn, &[], "nil_value").unwrap();
                Ok(call_result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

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

            Expr::Vector(elements) => {
                // Vector literals: [1 2 3]
                // Create empty vector
                let vec_empty_fn = self
                    .module
                    .get_function("clorus_vector_empty")
                    .ok_or("clorus_vector_empty not declared")?;
                let empty_vec_call = self
                    .builder
                    .build_call(vec_empty_fn, &[], "vec_empty")
                    .unwrap();
                let mut vec_val = empty_vec_call
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // Add each element using clorus_vector_conj
                let vec_conj_fn = self
                    .module
                    .get_function("clorus_vector_conj")
                    .ok_or("clorus_vector_conj not declared")?;

                for (i, elem) in elements.iter().enumerate() {
                    // Compile the element
                    let elem_val = self.compile_expr(elem)?;

                    // Call clorus_vector_conj(vec, elem) -> new_vec
                    let conj_call = self
                        .builder
                        .build_call(
                            vec_conj_fn,
                            &[vec_val.into(), elem_val.into()],
                            &format!("vec_conj_{}", i),
                        )
                        .unwrap();

                    // Update vec_val to the new vector
                    vec_val = conj_call
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                Ok(vec_val)
            }

            Expr::Map(entries) => {
                // Map literals: {:key1 val1 :key2 val2}
                // Create empty map
                let map_empty_fn = self
                    .module
                    .get_function("clorus_map_empty")
                    .ok_or("clorus_map_empty not declared")?;
                let empty_map_call = self
                    .builder
                    .build_call(map_empty_fn, &[], "map_empty")
                    .unwrap();
                let mut map_val = empty_map_call
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // Add each key-value pair using clorus_map_assoc
                let map_assoc_fn = self
                    .module
                    .get_function("clorus_map_assoc")
                    .ok_or("clorus_map_assoc not declared")?;

                for (i, (key_expr, val_expr)) in entries.iter().enumerate() {
                    // Compile the key
                    let key_val = self.compile_expr(key_expr)?;

                    // Compile the value
                    let val_val = self.compile_expr(val_expr)?;

                    // Call clorus_map_assoc(map, key, val) -> new_map
                    let assoc_call = self
                        .builder
                        .build_call(
                            map_assoc_fn,
                            &[map_val.into(), key_val.into(), val_val.into()],
                            &format!("map_assoc_{}", i),
                        )
                        .unwrap();

                    // Update map_val to the new map
                    map_val = assoc_call
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                Ok(map_val)
            }

            Expr::Set(elements) => {
                // Set literals: #{1 2 3}
                // Create empty set
                let set_empty_fn = self
                    .module
                    .get_function("clorus_set_empty")
                    .ok_or("clorus_set_empty not declared")?;
                let empty_set_call = self
                    .builder
                    .build_call(set_empty_fn, &[], "set_empty")
                    .unwrap();
                let mut set_val = empty_set_call
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // Add each element using clorus_set_conj
                let set_conj_fn = self
                    .module
                    .get_function("clorus_set_conj")
                    .ok_or("clorus_set_conj not declared")?;

                for (i, elem) in elements.iter().enumerate() {
                    // Compile the element
                    let elem_val = self.compile_expr(elem)?;

                    // Call clorus_set_conj(set, elem) -> new_set
                    let conj_call = self
                        .builder
                        .build_call(
                            set_conj_fn,
                            &[set_val.into(), elem_val.into()],
                            &format!("set_conj_{}", i),
                        )
                        .unwrap();

                    // Update set_val to the new set
                    set_val = conj_call
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                Ok(set_val)
            }

            Expr::Let { bindings, body } => {
                // Save current variable scope
                let saved_vars = self.variables.clone();

                // Track local variables for cleanup
                let mut local_vars = Vec::new();

                let is_exception_fn = self
                    .module
                    .get_function("clorus_is_exception_i32")
                    .ok_or("clorus_is_exception_i32 not declared")?;
                let release_fn = self
                    .module
                    .get_function("clorus_release")
                    .ok_or("clorus_release not declared")?;
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());

                let function = self
                    .builder
                    .get_insert_block()
                    .and_then(|block| block.get_parent())
                    .expect("No parent function");
                let exception_bb = self.context.append_basic_block(function, "let_exception");
                let mut exception_incoming: Vec<(
                    PointerValue<'ctx>,
                    inkwell::basic_block::BasicBlock<'ctx>,
                )> = Vec::new();

                // Process each binding with destructuring. An exception in a
                // binding's own value must abort the whole `let` immediately
                // (never destructure it, never compile later bindings or the
                // body) instead of being destructured/bound like ordinary
                // data -- see the session finding that exceptions only ever
                // propagated through Do and try/catch, silently passing
                // through everywhere else (let, if, call arguments) as if
                // they were plain values.
                for (pattern, value_expr) in bindings {
                    let value = self.compile_expr(value_expr)?;

                    let is_exception = self
                        .builder
                        .build_call(is_exception_fn, &[value.into()], "let_binding_is_exception")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_int_value();
                    let is_exception_bool = self
                        .builder
                        .build_int_compare(
                            IntPredicate::NE,
                            is_exception,
                            self.context.i32_type().const_zero(),
                            "let_binding_is_exception_bool",
                        )
                        .unwrap();

                    let continue_bb = self.context.append_basic_block(function, "let_continue");
                    self.builder
                        .build_conditional_branch(is_exception_bool, exception_bb, continue_bb)
                        .unwrap();
                    exception_incoming.push((value, self.builder.get_insert_block().unwrap()));

                    self.builder.position_at_end(continue_bb);

                    // See retain_if_bare_symbol_alias's doc comment: a let
                    // binding that's a bare symbol read gives an existing,
                    // still-live value a second independent lifetime, which
                    // this scope's cleanup below releases unconditionally.
                    self.retain_if_bare_symbol_alias(value_expr, value)?;

                    // Destructure pattern and bind variables
                    let pattern_bindings = self.destructure_pattern(pattern, value)?;
                    local_vars.extend(pattern_bindings);
                }

                // Compile the body with bindings in scope
                let result = self.compile_expr(body)?;

                // Phase C-1: Scope-based memory management
                // Retain the return value so it survives scope cleanup
                let retain_fn = self
                    .module
                    .get_function("clorus_retain")
                    .ok_or("clorus_retain not declared")?;
                self.builder
                    .build_call(retain_fn, &[result.into()], "retain_result")
                    .unwrap();

                // Release local variables before exiting scope
                for (var_name, var_ptr) in &local_vars {
                    // Load the Value* from the variable
                    let val = self
                        .builder
                        .build_load(value_ptr_type, *var_ptr, &format!("{}_cleanup", var_name))
                        .unwrap()
                        .into_pointer_value();

                    // Call clorus_release(val)
                    self.builder
                        .build_call(release_fn, &[val.into()], &format!("release_{}", var_name))
                        .unwrap();
                }

                // Restore previous scope (let creates local scope)
                self.variables = saved_vars;

                let normal_bb = self.builder.get_insert_block().unwrap();
                let merge_bb = self.context.append_basic_block(function, "let_merge");
                self.builder.build_unconditional_branch(merge_bb).unwrap();

                self.builder.position_at_end(exception_bb);
                // Note: locals bound by earlier bindings before the one
                // that raised are intentionally not released here (which
                // binding actually failed, and therefore how many locals
                // exist, differs per incoming branch, so a single shared
                // cleanup can't target the right subset without a separate
                // exception path per binding). This is a bounded, error-
                // path-only leak, not a correctness bug -- the exception is
                // about to propagate upward regardless.
                let exception_phi = self
                    .builder
                    .build_phi(value_ptr_type, "let_exception_value")
                    .unwrap();
                for (val, bb) in &exception_incoming {
                    exception_phi.add_incoming(&[(val, *bb)]);
                }
                self.builder.build_unconditional_branch(merge_bb).unwrap();
                let exception_end_bb = self.builder.get_insert_block().unwrap();

                self.builder.position_at_end(merge_bb);
                let phi = self.builder.build_phi(value_ptr_type, "let_result").unwrap();
                phi.add_incoming(&[
                    (&result, normal_bb),
                    (&exception_phi.as_basic_value().into_pointer_value(), exception_end_bb),
                ]);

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

                // Track pushed var pointers so we can restore in reverse order.
                let mut bound_vars = Vec::with_capacity(bindings.len());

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

                    self.builder
                        .build_call(
                            push_binding_fn,
                            &[var_ptr.into(), new_value.into()],
                            "binding_push",
                        )
                        .unwrap();
                    bound_vars.push(var_ptr);
                }

                let result = self.compile_expr(body)?;
                self.builder
                    .build_call(retain_fn, &[result.into()], "retain_binding_result")
                    .unwrap();

                // Restore bindings in reverse order.
                for var_ptr in bound_vars.iter().rev() {
                    self.builder
                        .build_call(pop_binding_fn, &[(*var_ptr).into()], "binding_pop")
                        .unwrap();
                }

                Ok(result)
            }

            Expr::Letfn { bindings, body } => {
                // letfn creates local function bindings with mutual recursion support
                // Strategy:
                // 1. Save current variable scope
                // 2. Create function prototypes for all letfn functions (so they can reference each other)
                // 3. Compile all function bodies
                // 4. Create function Value* objects and bind to variables
                // 5. Compile letfn body
                // 6. Cleanup and restore scope

                // Save current variable scope
                let saved_vars = self.variables.clone();
                let saved_recur_ctx = self.current_recur_fn.clone();
                let saved_loop_context = self.loop_context.clone();
                let mut local_vars = Vec::new();

                // Step 1: Create function prototypes (declarations)
                let mut fn_values = Vec::new();
                for (name, params, rest_param, _body) in bindings {
                    // Use the same calling convention as defn/fn:
                    // Value* fn(Value* arg1, ..., Value* rest_vec?, Value* env)
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let mut param_types: Vec<_> =
                        params.iter().map(|_| value_ptr_type.into()).collect();

                    if rest_param.is_some() {
                        param_types.push(value_ptr_type.into());
                    }

                    // Environment parameter (unused for letfn; kept for ABI consistency)
                    param_types.push(value_ptr_type.into());

                    let fn_type = value_ptr_type.fn_type(&param_types, false);

                    // Create function with unique name
                    let fn_name = format!("letfn_{}_{}", name, self.module.get_functions().count());
                    let function = self.module.add_function(&fn_name, fn_type, None);

                    fn_values.push((name.clone(), function, params.clone(), rest_param.clone()));
                }

                let mut fn_call_frames = Vec::with_capacity(fn_values.len());
                for (_name, function, params, rest_param) in &fn_values {
                    fn_call_frames.push(self.create_call_frame_adapter(
                        *function,
                        params.len(),
                        rest_param.is_some(),
                    )?);
                }

                // `letfn` functions are closures just like anonymous `fn`s:
                // they may refer to bindings from the enclosing lexical
                // scope. Use one shared, stable capture layout for every
                // function in the group so mutual recursive calls can pass
                // their received environment straight through unchanged.
                let mut letfn_free_vars = Vec::new();
                let mut letfn_free_seen = HashSet::new();
                let letfn_names: HashSet<String> = bindings
                    .iter()
                    .map(|(name, _, _, _)| name.clone())
                    .collect();
                for (_name, params, rest_param, fn_body) in bindings {
                    let mut bound = letfn_names.clone();
                    for pattern in params {
                        for name in Self::collect_pattern_names(pattern) {
                            bound.insert(name);
                        }
                    }
                    if let Some(rest_name) = rest_param {
                        bound.insert(rest_name.clone());
                    }
                    self.collect_free_vars(
                        fn_body,
                        &mut letfn_free_vars,
                        &mut letfn_free_seen,
                        &bound,
                    );
                }
                let letfn_env_size = self
                    .context
                    .i32_type()
                    .const_int(letfn_free_vars.len() as u64, false);

                // Step 2: Compile function bodies
                for (i, (_name, function, params, rest_param)) in fn_values.iter().enumerate() {
                    let (_fn_name, _fn_params, _fn_rest, fn_body) = &bindings[i];

                    // Create entry block for function
                    let entry_block = self.context.append_basic_block(*function, "entry");
                    let saved_block = self.builder.get_insert_block();
                    self.builder.position_at_end(entry_block);

                    // Compile in an isolated function scope. The previous
                    // implementation copied `saved_vars` here, which let an
                    // LLVM instruction from the enclosing function leak into
                    // this function whenever a letfn body referenced an outer
                    // local. Captures must instead be unpacked from `env`.
                    let saved_fn_vars = self.variables.clone();
                    self.variables.clear();

                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let env_param_index = params.len() + if rest_param.is_some() { 1 } else { 0 };
                    let env_param = function
                        .get_nth_param(env_param_index as u32)
                        .unwrap()
                        .into_pointer_value();

                    for (capture_index, capture_name) in letfn_free_vars.iter().enumerate() {
                        let offset = self
                            .context
                            .i64_type()
                            .const_int(capture_index as u64, false);
                        let capture_ptr = unsafe {
                            self.builder
                                .build_gep(
                                    value_ptr_type,
                                    env_param,
                                    &[offset],
                                    &format!("letfn_env_{}", capture_name),
                                )
                                .unwrap()
                        };
                        let capture_value = self
                            .builder
                            .build_load(
                                value_ptr_type,
                                capture_ptr,
                                &format!("letfn_load_{}", capture_name),
                            )
                            .unwrap()
                            .into_pointer_value();
                        let capture_alloca = self.create_entry_block_alloca(capture_name);
                        self.builder.build_store(capture_alloca, capture_value).unwrap();
                        self.variables.insert(capture_name.clone(), capture_alloca);
                    }

                    // Make all letfn functions visible to each other during compilation
                    // Create function Value* objects for each letfn function
                    let clorus_make_fn = self
                        .module
                        .get_function("clorus_function_new_call_frame")
                        .ok_or("clorus_function_new_call_frame not declared")?;

                    for (fn_index, (letfn_name, _letfn_fn, letfn_params, letfn_rest)) in
                        fn_values.iter().enumerate()
                    {
                        let runtime_arity =
                            Self::runtime_arity(letfn_params.len(), letfn_rest.is_some());
                        let arity_val = self
                            .context
                            .i32_type()
                            .const_int(runtime_arity as u64, true);

                        // Cast function pointer to *const u8
                        let fn_ptr = fn_call_frames[fn_index].as_global_value().as_pointer_value();

                        // Create function Value*
                        // Every member shares the current function's capture
                        // layout, including recursive/mutual calls.
                        let fn_value = self
                            .builder
                            .build_call(
                                clorus_make_fn,
                                &[
                                    fn_ptr.into(),
                                    arity_val.into(),
                                    env_param.into(),
                                    letfn_env_size.into(),
                                ],
                                &format!("make_{}", letfn_name),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();

                        // Bind to variable so it's accessible during compilation
                        let alloca = self.create_entry_block_alloca(letfn_name);
                        self.builder.build_store(alloca, fn_value).unwrap();
                        self.variables.insert(letfn_name.clone(), alloca);
                    }

                    // Bind fixed parameters to allocas with destructuring.
                    // Guaranteed-TCO path: see setup_fn_recur_loop's doc comment.
                    self.loop_context = None;
                    let (phi_values, rest_phi_value) = self.setup_fn_recur_loop(
                        *function,
                        entry_block,
                        params.len(),
                        rest_param.is_some(),
                    );
                    for (pattern, phi_val) in params.iter().zip(phi_values.iter()) {
                        self.destructure_pattern(pattern, *phi_val)?;
                    }

                    // Handle rest parameter if present
                    if let Some(rest_name) = rest_param {
                        let rest_vec = rest_phi_value.expect("rest_phi_value set when rest_param is Some");
                        let alloca = self.create_entry_block_alloca(rest_name);
                        self.builder.build_store(alloca, rest_vec).unwrap();
                        self.variables.insert(rest_name.clone(), alloca);
                    }

                    // Compile function body
                    self.current_recur_fn = Some(RecurFnContext {
                        name: _fn_name.clone(),
                        fixed_param_count: params.len(),
                        has_rest_param: rest_param.is_some(),
                    });
                    let result = self.compile_expr(fn_body)?;
                    self.current_recur_fn = saved_recur_ctx.clone();
                    self.loop_context = saved_loop_context.clone();
                    self.retain_if_bare_symbol_alias(fn_body, result)?;

                    // Return the result
                    self.builder.build_return(Some(&result)).unwrap();

                    // Restore variables and block
                    self.variables = saved_fn_vars;
                    if let Some(block) = saved_block {
                        self.builder.position_at_end(block);
                    }
                }

                // Step 3: In the outer scope, create function Value* objects and bind to variables
                let clorus_make_fn = self
                    .module
                    .get_function("clorus_function_new_call_frame")
                    .ok_or("clorus_function_new_call_frame not declared")?;

                // Materialize the shared capture environment once in the
                // enclosing function. `clorus_function_new_call_frame` copies
                // and retains these values into each FunctionData object, so
                // the temporary LLVM alloca does not escape.
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let outer_env_ptr = if letfn_free_vars.is_empty() {
                    value_ptr_type
                        .ptr_type(AddressSpace::default())
                        .const_null()
                } else {
                    let env_array_type = value_ptr_type.array_type(letfn_free_vars.len() as u32);
                    let env_array = self.builder.build_alloca(env_array_type, "letfn_env_array").unwrap();
                    for (capture_index, capture_name) in letfn_free_vars.iter().enumerate() {
                        let capture_value = if let Some(capture_ptr) = saved_vars.get(capture_name) {
                            self.builder
                                .build_load(value_ptr_type, *capture_ptr, capture_name)
                                .unwrap()
                                .into_pointer_value()
                        } else if let Some(capture_ptr) = self.parameter_context.get(capture_name) {
                            self.builder
                                .build_load(value_ptr_type, *capture_ptr, capture_name)
                                .unwrap()
                                .into_pointer_value()
                        } else if let Some(global) = self.globals.get(capture_name) {
                            self.builder
                                .build_load(value_ptr_type, global.as_pointer_value(), capture_name)
                                .unwrap()
                                .into_pointer_value()
                        } else {
                            return Err(format!("Captured letfn variable not found: {}", capture_name));
                        };
                        let env_slot = unsafe {
                            self.builder
                                .build_gep(
                                    env_array_type,
                                    env_array,
                                    &[
                                        self.context.i32_type().const_zero(),
                                        self.context.i32_type().const_int(capture_index as u64, false),
                                    ],
                                    &format!("letfn_env_slot_{}", capture_name),
                                )
                                .unwrap()
                        };
                        self.builder.build_store(env_slot, capture_value).unwrap();
                    }
                    self.builder
                        .build_pointer_cast(
                            env_array,
                            value_ptr_type.ptr_type(AddressSpace::default()),
                            "letfn_env_ptr",
                        )
                        .unwrap()
                };

                for (fn_index, (name, _function, params, rest_param)) in fn_values.iter().enumerate() {
                    let runtime_arity = Self::runtime_arity(params.len(), rest_param.is_some());
                    let arity_val = self
                        .context
                        .i32_type()
                        .const_int(runtime_arity as u64, true);

                    // Function pointer
                    let fn_ptr = fn_call_frames[fn_index].as_global_value().as_pointer_value();

                    // Create function Value*
                    // All letfn members receive the identical capture layout.
                    let fn_value = self
                        .builder
                        .build_call(
                            clorus_make_fn,
                                &[
                                    fn_ptr.into(),
                                    arity_val.into(),
                                    outer_env_ptr.into(),
                                    letfn_env_size.into(),
                                ],
                            &format!("make_{}", name),
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // Bind to variable
                    let alloca = self.create_entry_block_alloca(name);
                    self.builder.build_store(alloca, fn_value).unwrap();
                    self.variables.insert(name.clone(), alloca);
                    local_vars.push((name.clone(), alloca));
                }

                // Step 4: Compile letfn body
                let result = self.compile_expr(body)?;

                // Step 5: Cleanup
                let retain_fn = self
                    .module
                    .get_function("clorus_retain")
                    .ok_or("clorus_retain not declared")?;
                self.builder
                    .build_call(retain_fn, &[result.into()], "retain_result")
                    .unwrap();

                // Release local variables
                let release_fn = self
                    .module
                    .get_function("clorus_release")
                    .ok_or("clorus_release not declared")?;

                for (var_name, var_ptr) in &local_vars {
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let val = self
                        .builder
                        .build_load(value_ptr_type, *var_ptr, &format!("{}_cleanup", var_name))
                        .unwrap()
                        .into_pointer_value();

                    self.builder
                        .build_call(release_fn, &[val.into()], &format!("release_{}", var_name))
                        .unwrap();
                }

                // Restore scope
                self.variables = saved_vars;
                self.current_recur_fn = saved_recur_ctx;

                Ok(result)
            }

            Expr::Def {
                name,
                value,
                metadata,
            } => {
                // Compile the value (returns Value*)
                let val = self.compile_expr(value)?;

                // When metadata is present, back the def with a Var and attach metadata.
                // Symbol resolution auto-derefs Vars, preserving existing value semantics.
                let stored_val = if let Some(meta_entries) = metadata {
                    let str_fn = self
                        .module
                        .get_function("clorus_value_string")
                        .ok_or("clorus_value_string not declared")?;
                    let var_new_fn = self
                        .module
                        .get_function("clorus_var_new")
                        .ok_or("clorus_var_new not declared")?;
                    let value_from_var_fn = self
                        .module
                        .get_function("clorus_value_from_var")
                        .ok_or("clorus_value_from_var not declared")?;
                    let set_meta_fn = self
                        .module
                        .get_function("clorus_var_set_meta")
                        .ok_or("clorus_var_set_meta not declared")?;

                    let name_str = self
                        .builder
                        .build_global_string_ptr(name, "def_var_name")
                        .unwrap();
                    let name_val = self
                        .builder
                        .build_call(
                            str_fn,
                            &[name_str.as_pointer_value().into()],
                            "def_var_name_val",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    let var_ptr = self
                        .builder
                        .build_call(var_new_fn, &[name_val.into(), val.into()], "def_var_ptr")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    for (k, v) in meta_entries {
                        let key_name = match k {
                            Expr::Keyword(s) => Some(s.clone()),
                            Expr::Symbol(s) => Some(s.clone()),
                            Expr::String(s) => Some(s.clone()),
                            _ => None,
                        };
                        let Some(key_name) = key_name else { continue };

                        let key_str = self
                            .builder
                            .build_global_string_ptr(&key_name, "def_meta_key")
                            .unwrap();
                        let key_val = self
                            .builder
                            .build_call(
                                str_fn,
                                &[key_str.as_pointer_value().into()],
                                "def_meta_key_val",
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();

                        let meta_val = self.compile_expr(v)?;
                        self.builder
                            .build_call(
                                set_meta_fn,
                                &[var_ptr.into(), key_val.into(), meta_val.into()],
                                "def_set_meta",
                            )
                            .unwrap();
                    }

                    self.builder
                        .build_call(value_from_var_fn, &[var_ptr.into()], "def_var_value")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value()
                } else {
                    val
                };

                // Generate mangled name based on current namespace (like defn)
                // utils.constants/PADDING-SMALL -> clorus_utils_constants_PADDING_SMALL
                let mangled_name = if self.namespace.current == "user" {
                    // In default namespace, use simple name
                    name.clone()
                } else {
                    format!(
                        "clorus_{}_{}",
                        self.namespace.current.replace('.', "_").replace('-', "_"),
                        name.replace('-', "_")
                    )
                };

                // Create or update global variable (now stores Value*)
                let global = if let Some(existing_global) = self.globals.get(&mangled_name) {
                    // If global already exists, just update it
                    *existing_global
                } else {
                    // Create new global variable of type Value* (i8*)
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let global = self.module.add_global(
                        value_ptr_type,
                        Some(AddressSpace::default()),
                        &mangled_name,
                    );
                    // Initialize with null pointer
                    global.set_initializer(&value_ptr_type.const_null());
                    self.globals.insert(mangled_name.clone(), global);
                    global
                };

                // Retain new value for global ownership BEFORE releasing old.
                // This avoids a use-after-free when def re-evaluates to the same pointer
                // (common in REPL where init defs are re-executed each eval).
                let retain_fn = self
                    .module
                    .get_function("clorus_retain")
                    .ok_or("clorus_retain not declared")?;
                self.builder
                    .build_call(retain_fn, &[stored_val.into()], "retain_def_val")
                    .unwrap();

                // Release old value if present
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let old_val = self
                    .builder
                    .build_load(value_ptr_type, global.as_pointer_value(), "old_def_val")
                    .unwrap()
                    .into_pointer_value();
                let null_ptr = value_ptr_type.const_null();
                let is_null = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::EQ,
                        old_val,
                        null_ptr,
                        "old_def_is_null",
                    )
                    .unwrap();
                let release_fn = self
                    .module
                    .get_function("clorus_release")
                    .ok_or("clorus_release not declared")?;
                let current_fn = self
                    .builder
                    .get_insert_block()
                    .and_then(|b| b.get_parent())
                    .ok_or("No current function for def")?;
                let release_block = self
                    .context
                    .append_basic_block(current_fn, "def_release_old");
                let cont_block = self.context.append_basic_block(current_fn, "def_store_new");
                self.builder
                    .build_conditional_branch(is_null, cont_block, release_block)
                    .unwrap();
                self.builder.position_at_end(release_block);
                self.builder
                    .build_call(release_fn, &[old_val.into()], "release_old_def")
                    .unwrap();
                self.builder.build_unconditional_branch(cont_block).unwrap();
                self.builder.position_at_end(cont_block);

                // Store the Value* to the global
                self.builder
                    .build_store(global.as_pointer_value(), stored_val)
                    .unwrap();

                // Return the raw def value for compatibility with existing behavior.
                Ok(val)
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
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let mut param_types: Vec<_> =
                    params.iter().map(|_| value_ptr_type.into()).collect();

                if rest_param.is_some() {
                    param_types.push(value_ptr_type.into());
                }

                // Add environment parameter as the LAST parameter
                param_types.push(value_ptr_type.into());

                let fn_type = value_ptr_type.fn_type(&param_types, false);
                let function = self.module.add_function(&lambda_name, fn_type, None);
                let call_frame =
                    self.create_call_frame_adapter(function, params.len(), rest_param.is_some())?;

                // Add function to table (for potential recursive calls)
                self.functions.insert(lambda_name.clone(), function);

                // Save current state
                let saved_vars = self.variables.clone();
                let saved_block = self.builder.get_insert_block();

                // Create entry block for the lambda
                let entry = self.context.append_basic_block(function, "entry");
                self.builder.position_at_end(entry);

                // Clear variables for function scope
                self.variables.clear();

                // Bind fixed parameters to allocas (parameters are Value*)
                // Support destructuring in function parameters
                for (i, param_pattern) in params.iter().enumerate() {
                    let param_val = function
                        .get_nth_param(i as u32)
                        .unwrap()
                        .into_pointer_value();

                    // Destructure parameter pattern
                    self.destructure_pattern(param_pattern, param_val)?;
                }

                // Handle rest parameter if present
                if let Some(rest_name) = rest_param {
                    let rest_vec = function
                        .get_nth_param(params.len() as u32)
                        .unwrap()
                        .into_pointer_value();
                    let rest_alloca = self.create_entry_block_alloca(rest_name);
                    self.builder.build_store(rest_alloca, rest_vec).unwrap();
                    self.variables.insert(rest_name.clone(), rest_alloca);
                }

                // Unpack captured variables from environment (LAST parameter)
                if !free_vars.is_empty() {
                    let env_param_index = params.len() + if rest_param.is_some() { 1 } else { 0 };
                    let env_param = function
                        .get_nth_param(env_param_index as u32)
                        .unwrap()
                        .into_pointer_value();

                    for (i, var_name) in free_vars.iter().enumerate() {
                        // Each captured variable is a *mut Value in the environment
                        // Environment is passed as a *mut Value pointing to the first element
                        // We need to offset by i to get to the i-th captured variable

                        let offset = self.context.i64_type().const_int(i as u64, false);
                        let var_ptr = unsafe {
                            self.builder
                                .build_gep(
                                    value_ptr_type,
                                    env_param,
                                    &[offset],
                                    &format!("env_{}", var_name),
                                )
                                .unwrap()
                        };

                        // Load the value from environment
                        let var_value = self
                            .builder
                            .build_load(value_ptr_type, var_ptr, &format!("load_{}", var_name))
                            .unwrap()
                            .into_pointer_value();

                        // Store in local variable
                        let alloca = self.create_entry_block_alloca(var_name);
                        self.builder.build_store(alloca, var_value).unwrap();
                        self.variables.insert(var_name.clone(), alloca);
                    }
                }

                // Compile function body (returns Value*)
                let saved_recur_ctx = self.current_recur_fn.clone();
                self.current_recur_fn = None;
                let result = self.compile_expr(body)?;
                self.current_recur_fn = saved_recur_ctx;
                self.builder.build_return(Some(&result)).unwrap();

                // Restore previous state
                self.variables = saved_vars.clone();
                if let Some(block) = saved_block {
                    self.builder.position_at_end(block);
                }

                // Build environment array with captured values
                let env_ptr = if !free_vars.is_empty() {
                    // Allocate array for environment: [*mut Value; free_vars.len()]
                    let env_array_type = value_ptr_type.array_type(free_vars.len() as u32);
                    let env_array = self
                        .builder
                        .build_alloca(env_array_type, "env_array")
                        .unwrap();

                    for (i, var_name) in free_vars.iter().enumerate() {
                        // Get the value from current scope (check saved_vars, parameter_context, then globals)
                        let var_value = if let Some(var_ptr) = saved_vars.get(var_name) {
                            self.builder
                                .build_load(value_ptr_type, *var_ptr, var_name)
                                .unwrap()
                                .into_pointer_value()
                        } else if let Some(param_ptr) = self.parameter_context.get(var_name) {
                            // Check parameter context for captured defn parameters
                            self.builder
                                .build_load(value_ptr_type, *param_ptr, var_name)
                                .unwrap()
                                .into_pointer_value()
                        } else if let Some(global) = self.globals.get(var_name) {
                            self.builder
                                .build_load(value_ptr_type, global.as_pointer_value(), var_name)
                                .unwrap()
                                .into_pointer_value()
                        } else {
                            return Err(format!("Captured variable not found: {}", var_name));
                        };

                        // Store in environment array
                        let elem_ptr = unsafe {
                            self.builder
                                .build_gep(
                                    env_array_type,
                                    env_array,
                                    &[
                                        self.context.i32_type().const_zero(),
                                        self.context.i32_type().const_int(i as u64, false),
                                    ],
                                    &format!("env_elem_{}", i),
                                )
                                .unwrap()
                        };
                        self.builder.build_store(elem_ptr, var_value).unwrap();
                    }

                    // Cast to *const *mut Value
                    self.builder
                        .build_pointer_cast(
                            env_array,
                            value_ptr_type.ptr_type(AddressSpace::default()),
                            "env_ptr",
                        )
                        .unwrap()
                } else {
                    // No captures - pass null
                    value_ptr_type
                        .ptr_type(AddressSpace::default())
                        .const_null()
                };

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

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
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
                    let function = self.module.add_function(&arity_name, fn_type, None);
                    let call_frame = self.create_call_frame_adapter(
                        function,
                        arity.params.len(),
                        arity.rest_param.is_some(),
                    )?;

                    // Save current state
                    let saved_vars = self.variables.clone();
                    let saved_block = self.builder.get_insert_block();

                    // Create entry block
                    let entry = self.context.append_basic_block(function, "entry");
                    self.builder.position_at_end(entry);

                    // Clear variables
                    self.variables.clear();

                    // Bind parameters with destructuring support
                    for (i, param_pattern) in arity.params.iter().enumerate() {
                        let param_val = function
                            .get_nth_param(i as u32)
                            .unwrap()
                            .into_pointer_value();

                        self.destructure_pattern(param_pattern, param_val)?;
                    }

                    // Handle rest parameter if present
                    if let Some(rest_name) = &arity.rest_param {
                        let rest_vec = function
                            .get_nth_param(arity.params.len() as u32)
                            .unwrap()
                            .into_pointer_value();
                        let rest_alloca = self.create_entry_block_alloca(rest_name);
                        self.builder.build_store(rest_alloca, rest_vec).unwrap();
                        self.variables.insert(rest_name.clone(), rest_alloca);
                    }

                    // Unpack captured variables from environment (LAST parameter)
                    if !free_vars.is_empty() {
                        let env_param_index =
                            arity.params.len() + if arity.rest_param.is_some() { 1 } else { 0 };
                        let env_param = function
                            .get_nth_param(env_param_index as u32)
                            .unwrap()
                            .into_pointer_value();

                        for (i, var_name) in free_vars.iter().enumerate() {
                            // Each captured variable is a *mut Value in the environment
                            // Environment is passed as a *mut Value pointing to the first element
                            let offset = self.context.i64_type().const_int(i as u64, false);
                            let var_ptr = unsafe {
                                self.builder
                                    .build_gep(
                                        value_ptr_type,
                                        env_param,
                                        &[offset],
                                        &format!("env_{}", var_name),
                                    )
                                    .unwrap()
                            };

                            // Load the captured value
                            let captured_val = self
                                .builder
                                .build_load(value_ptr_type, var_ptr, &format!("load_{}", var_name))
                                .unwrap()
                                .into_pointer_value();

                            // Create alloca and store the captured value
                            let alloca = self.create_entry_block_alloca(var_name);
                            self.builder.build_store(alloca, captured_val).unwrap();
                            self.variables.insert(var_name.clone(), alloca);
                        }
                    }

                    // Compile body
                    let result = self.compile_expr(&arity.body)?;
                    self.builder.build_return(Some(&result)).unwrap();

                    // Restore state
                    self.variables = saved_vars.clone();
                    if let Some(block) = saved_block {
                        self.builder.position_at_end(block);
                    }

                    // Store function with its arity
                    let arity_count =
                        Self::runtime_arity(arity.params.len(), arity.rest_param.is_some());
                    arity_functions.push((arity_count, function, call_frame));
                }

                // Now create the multi-arity closure value with captured environment
                // Build environment array with captured values (similar to single-arity Fn)
                let env_ptr = if !free_vars.is_empty() {
                    // Allocate array for environment: [*mut Value; free_vars.len()]
                    let env_array_type = value_ptr_type.array_type(free_vars.len() as u32);
                    let env_array = self
                        .builder
                        .build_alloca(env_array_type, "env_array")
                        .unwrap();

                    for (i, var_name) in free_vars.iter().enumerate() {
                        // Get the value from current scope (check variables, parameter_context, then globals)
                        let var_value = if let Some(var_ptr) = self.variables.get(var_name) {
                            self.builder
                                .build_load(value_ptr_type, *var_ptr, var_name)
                                .unwrap()
                                .into_pointer_value()
                        } else if let Some(param_ptr) = self.parameter_context.get(var_name) {
                            // Check parameter context for captured defn parameters
                            self.builder
                                .build_load(value_ptr_type, *param_ptr, var_name)
                                .unwrap()
                                .into_pointer_value()
                        } else if let Some(global) = self.globals.get(var_name) {
                            self.builder
                                .build_load(value_ptr_type, global.as_pointer_value(), var_name)
                                .unwrap()
                                .into_pointer_value()
                        } else {
                            return Err(format!("Captured variable not found: {}", var_name));
                        };

                        // Store in environment array
                        let elem_ptr = unsafe {
                            self.builder
                                .build_gep(
                                    env_array_type,
                                    env_array,
                                    &[
                                        self.context.i32_type().const_zero(),
                                        self.context.i32_type().const_int(i as u64, false),
                                    ],
                                    &format!("env_elem_{}", i),
                                )
                                .unwrap()
                        };
                        self.builder.build_store(elem_ptr, var_value).unwrap();
                    }

                    // Cast to *const *mut Value
                    self.builder
                        .build_pointer_cast(
                            env_array,
                            value_ptr_type.ptr_type(AddressSpace::default()),
                            "env_ptr",
                        )
                        .unwrap()
                } else {
                    // No captures - pass null
                    value_ptr_type
                        .ptr_type(AddressSpace::default())
                        .const_null()
                };

                // Create ArityVariant array
                // struct ArityVariant { arity: i32, func_ptr: *const u8 }
                let i32_type = self.context.i32_type();
                let arity_variant_type = self
                    .context
                    .struct_type(&[i32_type.into(), value_ptr_type.into()], false);
                let arity_variants_array_type =
                    arity_variant_type.array_type(arity_functions.len() as u32);
                let arity_variants_array = self
                    .builder
                    .build_alloca(arity_variants_array_type, "arity_variants")
                    .unwrap();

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
                // Compile all expressions in sequence, returning the value of
                // the last one -- but a non-final statement can itself be (or
                // contain, via nested do/try) an uncaught exception wrapper.
                // Every such statement must be checked and, if it's an
                // exception, propagated immediately instead of discarded:
                // otherwise `(do (throw ...) (rest ...))` silently runs
                // `rest` as if `throw` had returned nil.
                if exprs.is_empty() {
                    return Err("do expression cannot be empty".to_string());
                }

                if exprs.len() == 1 {
                    return self.compile_expr(&exprs[0]);
                }

                let is_exception_fn = self
                    .module
                    .get_function("clorus_is_exception_i32")
                    .ok_or("clorus_is_exception_i32 not declared")?;

                let function = self
                    .builder
                    .get_insert_block()
                    .and_then(|block| block.get_parent())
                    .expect("No parent function");

                let merge_bb = self.context.append_basic_block(function, "do_merge");
                let mut incoming: Vec<(PointerValue<'ctx>, inkwell::basic_block::BasicBlock<'ctx>)> =
                    Vec::new();

                let last_idx = exprs.len() - 1;
                for (i, expr) in exprs.iter().enumerate() {
                    let value = self.compile_expr(expr)?;

                    if i == last_idx {
                        self.builder.build_unconditional_branch(merge_bb).unwrap();
                        let end_bb = self.builder.get_insert_block().unwrap();
                        incoming.push((value, end_bb));
                    } else {
                        let is_exception = self
                            .builder
                            .build_call(is_exception_fn, &[value.into()], "do_is_exception")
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
                                "do_is_exception_bool",
                            )
                            .unwrap();

                        let next_bb = self.context.append_basic_block(function, "do_next");
                        self.builder
                            .build_conditional_branch(is_exception_bool, merge_bb, next_bb)
                            .unwrap();
                        let branch_bb = self.builder.get_insert_block().unwrap();
                        incoming.push((value, branch_bb));

                        self.builder.position_at_end(next_bb);
                    }
                }

                self.builder.position_at_end(merge_bb);
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let phi = self.builder.build_phi(value_ptr_type, "do_result").unwrap();
                for (val, bb) in incoming {
                    phi.add_incoming(&[(&val, bb)]);
                }
                Ok(phi.as_basic_value().into_pointer_value())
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
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());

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

                let mut result = None;
                for expr in exprs {
                    result = Some(self.compile_expr(expr)?);
                }
                let body_result = result.unwrap();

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

                self.builder.position_at_end(continue_block);
                let result_phi = self
                    .builder
                    .build_phi(value_ptr_type, "dosync_result")
                    .unwrap();
                result_phi.add_incoming(&[(&body_result, body_end_block)]);

                Ok(result_phi.as_basic_value().into_pointer_value())
            }

            Expr::Loop { bindings, body } => {
                // Compile loop with tail-call optimization using LLVM basic blocks and phi nodes
                // CRITICAL FIX: Use phi nodes to properly update loop parameters on recur
                //
                // Strategy:
                // 1. Compile initial values in pre-loop block
                // 2. Branch to loop_start
                // 3. At loop_start: Create phi nodes for each binding
                // 4. Store phi values into allocas (so body can read them normally)
                // 5. Compile body reading from allocas
                // 6. On recur: Load from allocas, add to phi nodes, branch back
                // This ensures loop parameters update via phi nodes between iterations

                let current_fn = self
                    .builder
                    .get_insert_block()
                    .and_then(|b| b.get_parent())
                    .ok_or("Loop must be inside a function")?;

                // Save current block (pre-loop)
                let pre_loop_block = self.builder.get_insert_block().unwrap();

                // Create basic blocks
                let loop_start = self.context.append_basic_block(current_fn, "loop_start");
                let loop_end = self.context.append_basic_block(current_fn, "loop_end");

                // Save current loop context (for nested loops)
                let saved_loop_context = self.loop_context.clone();

                // A loop phi carries one *source binding value*, not one
                // destructured local.  For example, `[x y]` is a single loop
                // binding and `(recur [next-x next-y])` must provide one new
                // value.  Keep internal names only for recurrence arity and
                // destructure each phi after it is selected for an iteration.
                let binding_names: Vec<String> = (0..bindings.len())
                    .map(|index| format!("loop_binding_{}", index))
                    .collect();

                // Compile initial values IN PRE-LOOP BLOCK
                let mut init_values = Vec::new();
                for (_pattern, init_expr) in bindings {
                    let val = self.compile_expr(init_expr)?;
                    init_values.push(val);
                }

                // Branch from pre-loop to loop_start
                self.builder.build_unconditional_branch(loop_start).unwrap();

                // Position at loop_start
                self.builder.position_at_end(loop_start);

                // CREATE PHI NODES for each binding variable
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let mut phi_nodes = Vec::new();
                for (i, name) in binding_names.iter().enumerate() {
                    let phi = self
                        .builder
                        .build_phi(value_ptr_type, &format!("loop_phi_{}", name))
                        .unwrap();
                    phi.add_incoming(&[(&init_values[i], pre_loop_block)]);
                    phi_nodes.push(phi);
                }

                // Destructure each current binding value into the iteration's
                // lexical locals. This uses the same pattern machinery as
                // `let` and function parameters, so nested vector/map
                // patterns retain their normal behavior on every recur.
                let saved_variables = self.variables.clone();
                for ((pattern, _), phi) in bindings.iter().zip(phi_nodes.iter()) {
                    let phi_value = phi.as_basic_value().into_pointer_value();
                    self.destructure_pattern(pattern, phi_value)?;
                }

                // Set new loop context WITH PHI NODES
                self.loop_context = Some(LoopContext {
                    loop_start,
                    loop_end,
                    rest_phi: None,
                    binding_names: binding_names.clone(),
                    phi_nodes: phi_nodes.clone(),
                });

                // Compile body (will read from allocas)
                let result = self.compile_expr(body)?;

                // Restore variables map
                self.variables = saved_variables;

                // If we reach here (no recur), branch to loop_end with result value
                // Check if the current block already has a terminator (from recur/return/throw)
                let result_block = self.builder.get_insert_block().unwrap();
                let has_terminator = result_block.get_terminator().is_some();
                if !has_terminator {
                    self.builder.build_unconditional_branch(loop_end).unwrap();
                }

                // Position builder at loop_end
                self.builder.position_at_end(loop_end);

                // Restore previous loop context
                self.loop_context = saved_loop_context;

                // Create phi node if the loop_end is reachable
                // If the body always recurses (has terminator), loop_end is unreachable
                if !has_terminator {
                    let phi = self
                        .builder
                        .build_phi(value_ptr_type, "loop_result")
                        .unwrap();
                    phi.add_incoming(&[(&result, result_block)]);
                    Ok(phi.as_basic_value().into_pointer_value())
                } else {
                    // Loop never exits (infinite loop or always returns/throws)
                    // Return a dummy value - this code is unreachable
                    let nil_fn = self
                        .module
                        .get_function("clorus_value_nil")
                        .ok_or("clorus_value_nil not declared")?;
                    let dummy_call = self
                        .builder
                        .build_call(nil_fn, &[], "unreachable_loop_result")
                        .unwrap();
                    Ok(dummy_call
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value())
                }
            }

            Expr::Recur { args } => {
                // Jump back to the nearest loop with new values
                // CRITICAL FIX: Add incoming values to phi nodes instead of updating allocas
                // The phi nodes will carry updated values to the next iteration
                let Some(loop_ctx) = self.loop_context.clone() else {
                    // Function recur fallback: when inside a named function body and no loop
                    // context is active, compile recur as a self tail call.
                    let recur_ctx = self
                        .current_recur_fn
                        .clone()
                        .ok_or("recur can only be used inside a loop")?;

                    if !recur_ctx.has_rest_param && args.len() != recur_ctx.fixed_param_count {
                        return Err(format!(
                            "recur argument count mismatch: expected {}, got {}",
                            recur_ctx.fixed_param_count,
                            args.len()
                        ));
                    }
                    if recur_ctx.has_rest_param && args.len() < recur_ctx.fixed_param_count {
                        return Err(format!(
                            "recur argument count mismatch: expected at least {}, got {}",
                            recur_ctx.fixed_param_count,
                            args.len()
                        ));
                    }

                    let recur_call = Expr::Call {
                        func: recur_ctx.name,
                        args: args.clone(),
                    };
                    return self.compile_expr(&recur_call);
                };

                let fixed_count = loop_ctx.binding_names.len();

                // Check that arg count matches: exact match for a real loop
                // form, or at least the fixed count for a variadic function's
                // implicit loop (extras get packed into the rest vector,
                // same convention the old self-call fallback used).
                if loop_ctx.rest_phi.is_none() {
                    if args.len() != fixed_count {
                        return Err(format!(
                            "recur argument count mismatch: expected {}, got {}",
                            fixed_count,
                            args.len()
                        ));
                    }
                } else if args.len() < fixed_count {
                    return Err(format!(
                        "recur argument count mismatch: expected at least {}, got {}",
                        fixed_count,
                        args.len()
                    ));
                }

                // Evaluate all new values first (before any phi updates)
                let mut new_values = Vec::new();
                for arg in args {
                    new_values.push(self.compile_expr(arg)?);
                }

                // Get current block (recur source block)
                let current_block = self.builder.get_insert_block().unwrap();

                // ADD INCOMING VALUES TO PHI NODES
                // This is the key fix - phi nodes properly merge control flow
                for (i, phi) in loop_ctx.phi_nodes.iter().enumerate() {
                    phi.add_incoming(&[(&new_values[i], current_block)]);
                }

                // Pack any extra recur args into the rest vector's phi, same
                // as a normal call to this function would.
                if let Some(rest_phi) = loop_ctx.rest_phi {
                    let rest_vec = self.build_rest_vector_from_values(&new_values[fixed_count..])?;
                    rest_phi.add_incoming(&[(&rest_vec, current_block)]);
                }

                // Branch back to loop start
                // When execution returns to loop_start, phi nodes will have the new values
                self.builder
                    .build_unconditional_branch(loop_ctx.loop_start)
                    .unwrap();

                // Position builder after the branch (unreachable code, but required)
                let current_fn = self
                    .builder
                    .get_insert_block()
                    .and_then(|b| b.get_parent())
                    .ok_or("recur must be inside a function")?;
                let unreachable_block = self.context.append_basic_block(current_fn, "after_recur");
                self.builder.position_at_end(unreachable_block);

                // Return nil (never actually reached)
                Ok(self.box_number(self.context.f64_type().const_float(0.0)))
            }

            Expr::Defmacro { .. } => {
                // Macros are compile-time only and don't generate runtime code
                // They should have been expanded during macro expansion phase
                // If we reach here, just return nil
                Ok(self.box_number(self.context.f64_type().const_float(0.0)))
            }

            Expr::Defrecord {
                name,
                fields,
                protocols,
            } => {
                // Defrecord combines constructor + optional inline protocol implementations
                // 1. Generate constructor function: ->RecordName
                self.generate_record_constructor(name, fields)?;

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());

                // 2. Generate protocol method implementations (if any)
                for (protocol_name, methods) in protocols {
                    // Extract protocol simple name (after / if qualified)
                    // E.g., "p/IComponent" -> "IComponent"
                    let protocol_simple_name: &str = if Self::is_qualified_name(protocol_name) {
                        protocol_name.split('/').last().unwrap()
                    } else {
                        protocol_name.as_str()
                    };

                    for method in methods {
                        let func_name = format!("{}_{}_{}", name, protocol_name, method.name);

                        let param_types: Vec<_> = method
                            .params
                            .iter()
                            .map(|_| value_ptr_type.into())
                            .collect();

                        let fn_type = value_ptr_type.fn_type(&param_types, false);
                        let function = self.module.add_function(&func_name, fn_type, None);
                        self.functions.insert(func_name.clone(), function);

                        // Save state
                        let saved_vars = self.variables.clone();
                        let saved_block = self.builder.get_insert_block();

                        // Create entry block
                        let entry = self.context.append_basic_block(function, "entry");
                        self.builder.position_at_end(entry);
                        self.variables.clear();

                        // Bind parameters
                        for (i, param_pattern) in method.params.iter().enumerate() {
                            let param_val = function
                                .get_nth_param(i as u32)
                                .unwrap()
                                .into_pointer_value();
                            self.destructure_pattern(param_pattern, param_val)?;
                        }

                        // Compile method body
                        let result = self.compile_expr(&method.body)?;
                        self.builder.build_return(Some(&result)).unwrap();

                        // Restore state
                        self.variables = saved_vars;
                        if let Some(block) = saved_block {
                            self.builder.position_at_end(block);
                            eprintln!(
                                "[CODEGEN] Restored block for defrecord '{}' method '{}'",
                                name, method.name
                            );
                        } else {
                            eprintln!("[CODEGEN] WARNING: No saved block for defrecord '{}' method '{}' - will use current block", name, method.name);
                        }

                        // Register protocol method in runtime registry
                        let register_fn = self
                            .module
                            .get_function("clorus_register_protocol_method")
                            .ok_or("clorus_register_protocol_method not declared")?;

                        // Create string constants for registration
                        let type_name_str = self
                            .builder
                            .build_global_string_ptr(name, "type_name_str")
                            .unwrap();
                        let proto_name_str = self
                            .builder
                            .build_global_string_ptr(protocol_simple_name, "proto_name_str")
                            .unwrap();
                        let method_name_str = self
                            .builder
                            .build_global_string_ptr(&method.name, "method_name_str")
                            .unwrap();

                        // Get function pointer as i64
                        let fn_ptr = function.as_global_value().as_pointer_value();
                        let fn_ptr_int = self
                            .builder
                            .build_ptr_to_int(fn_ptr, self.context.i64_type(), "fn_ptr_int")
                            .unwrap();

                        // Call registration function
                        self.builder
                            .build_call(
                                register_fn,
                                &[
                                    type_name_str.as_pointer_value().into(),
                                    proto_name_str.as_pointer_value().into(),
                                    method_name_str.as_pointer_value().into(),
                                    fn_ptr_int.into(),
                                ],
                                "register_protocol",
                            )
                            .unwrap();
                    }
                }

                // defrecord returns nil (like defn)
                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let nil_val = self
                    .builder
                    .build_call(nil_fn, &[], "defrecord_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(nil_val)
            }

            Expr::Defprotocol { name, methods } => {
                // PHASE 5.1: Track protocol methods for automatic dispatch
                // Store each method with its protocol name and parameter count
                for method in methods {
                    let param_count = method.params.len();
                    self.protocol_methods
                        .insert(method.name.clone(), (name.clone(), param_count));
                }

                // Generate dispatch functions for each protocol method
                // These allow cross-module calls like coral-ui.core.protocols/measure
                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());

                for method in methods {
                    // Generate function name using current namespace (same logic as defn)
                    let func_name = if self.namespace.current == "user" {
                        format!("clorus_{}", method.name.replace('-', "_"))
                    } else {
                        format!(
                            "clorus_{}_{}",
                            self.namespace.current.replace('.', "_").replace('-', "_"),
                            method.name.replace('-', "_")
                        )
                    };

                    // Skip if already defined (from forward declaration or previous protocol)
                    if self.functions.contains_key(&func_name) {
                        continue;
                    }

                    // Create parameter types (all Value*, plus env)
                    let param_count = method.params.len();
                    let mut param_types: Vec<_> =
                        (0..param_count).map(|_| value_ptr_type.into()).collect();
                    param_types.push(value_ptr_type.into()); // env parameter

                    let fn_type = value_ptr_type.fn_type(&param_types, false);
                    let function = self.module.add_function(&func_name, fn_type, None);
                    self.functions.insert(func_name.clone(), function);

                    // Save state
                    let saved_vars = self.variables.clone();
                    let saved_block = self.builder.get_insert_block();

                    // Create entry block and generate dispatch logic
                    let entry = self.context.append_basic_block(function, "entry");
                    self.builder.position_at_end(entry);
                    self.variables.clear();

                    // Generate the dispatch logic (same as in compile_expr for protocol calls)
                    // Get the first parameter (the instance)
                    let instance = function.get_nth_param(0).unwrap().into_pointer_value();

                    // Extract __type__ from first argument
                    let map_get_fn = self
                        .module
                        .get_function("clorus_map_get")
                        .ok_or("clorus_map_get not declared")?;

                    let keyword_fn = self
                        .module
                        .get_function("clorus_keyword")
                        .ok_or("clorus_keyword not declared")?;
                    let type_keyword_str = self
                        .builder
                        .build_global_string_ptr("__type__", "proto_dispatch_type_keyword")
                        .unwrap();
                    let type_keyword = self
                        .builder
                        .build_call(
                            keyword_fn,
                            &[type_keyword_str.as_pointer_value().into()],
                            "proto_dispatch_type_kw",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    let type_name_val = self
                        .builder
                        .build_call(
                            map_get_fn,
                            &[instance.into(), type_keyword.into()],
                            "proto_dispatch_type_name",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // Get string data from Value*
                    let str_data_fn = self
                        .module
                        .get_function("clorus_string_data")
                        .ok_or("clorus_string_data not declared")?;
                    let type_name_cstr = self
                        .builder
                        .build_call(
                            str_data_fn,
                            &[type_name_val.into()],
                            "proto_dispatch_type_cstr",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // Lookup protocol method
                    let lookup_fn = self
                        .module
                        .get_function("clorus_lookup_protocol_method")
                        .ok_or("clorus_lookup_protocol_method not declared")?;

                    let protocol_name_str = self
                        .builder
                        .build_global_string_ptr(name, "proto_dispatch_proto")
                        .unwrap();
                    let method_name_str = self
                        .builder
                        .build_global_string_ptr(&method.name, "proto_dispatch_method")
                        .unwrap();

                    let fn_ptr_int = self
                        .builder
                        .build_call(
                            lookup_fn,
                            &[
                                type_name_cstr.into(),
                                protocol_name_str.as_pointer_value().into(),
                                method_name_str.as_pointer_value().into(),
                            ],
                            "proto_dispatch_fn_ptr",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_int_value();

                    // Check if method was found
                    let zero = self.context.i64_type().const_zero();
                    let found = self
                        .builder
                        .build_int_compare(
                            IntPredicate::NE,
                            fn_ptr_int,
                            zero,
                            "proto_dispatch_found",
                        )
                        .unwrap();

                    let found_block = self
                        .context
                        .append_basic_block(function, "proto_dispatch_found");
                    let not_found_block = self
                        .context
                        .append_basic_block(function, "proto_dispatch_not_found");
                    let continue_block = self
                        .context
                        .append_basic_block(function, "proto_dispatch_continue");

                    self.builder
                        .build_conditional_branch(found, found_block, not_found_block)
                        .unwrap();

                    // Found block: cast and call
                    self.builder.position_at_end(found_block);

                    let fn_ptr = self
                        .builder
                        .build_int_to_ptr(fn_ptr_int, value_ptr_type, "proto_dispatch_fn")
                        .unwrap();

                    let method_param_types: Vec<_> =
                        (0..param_count).map(|_| value_ptr_type.into()).collect();
                    let method_fn_type = value_ptr_type.fn_type(&method_param_types, false);

                    let fn_ptr_typed = self
                        .builder
                        .build_pointer_cast(
                            fn_ptr,
                            method_fn_type.ptr_type(AddressSpace::default()),
                            "proto_dispatch_fn_typed",
                        )
                        .unwrap();

                    // Collect arguments (exclude env parameter)
                    let arg_metadata: Vec<_> = (0..param_count)
                        .map(|i| function.get_nth_param(i as u32).unwrap().into())
                        .collect();

                    let result = self
                        .builder
                        .build_indirect_call(
                            method_fn_type,
                            fn_ptr_typed,
                            &arg_metadata,
                            "proto_dispatch_result",
                        )
                        .unwrap();

                    let result_val = result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                    self.builder
                        .build_unconditional_branch(continue_block)
                        .unwrap();

                    // Not found block: error
                    self.builder.position_at_end(not_found_block);
                    let error_msg = format!(
                        "No implementation of protocol method {}.{} found for type",
                        name, method.name
                    );
                    let error_str = self
                        .builder
                        .build_global_string_ptr(&error_msg, "proto_dispatch_error")
                        .unwrap();

                    let str_fn = self
                        .module
                        .get_function("clorus_value_string")
                        .ok_or("clorus_value_string not declared")?;
                    let error_val = self
                        .builder
                        .build_call(str_fn, &[error_str.as_pointer_value().into()], "error_val")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    let println_fn = self
                        .module
                        .get_function("clorus_println")
                        .ok_or("clorus_println not declared")?;
                    self.builder
                        .build_call(println_fn, &[error_val.into()], "print_error")
                        .unwrap();

                    let nil_fn = self
                        .module
                        .get_function("clorus_value_nil")
                        .ok_or("clorus_value_nil not declared")?;
                    let error_result = self
                        .builder
                        .build_call(nil_fn, &[], "error_nil")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    self.builder
                        .build_unconditional_branch(continue_block)
                        .unwrap();

                    // Continue block: merge results
                    self.builder.position_at_end(continue_block);
                    let phi = self
                        .builder
                        .build_phi(value_ptr_type, "proto_dispatch_phi")
                        .unwrap();
                    phi.add_incoming(&[
                        (&result_val, found_block),
                        (&error_result, not_found_block),
                    ]);

                    self.builder
                        .build_return(Some(&phi.as_basic_value()))
                        .unwrap();

                    // Restore state
                    self.variables = saved_vars;
                    if let Some(block) = saved_block {
                        self.builder.position_at_end(block);
                    }
                }

                // Return nil for defprotocol form
                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let nil_val = self
                    .builder
                    .build_call(nil_fn, &[], "defprotocol_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(nil_val)
            }

            Expr::Deftype {
                name,
                fields,
                protocols,
            } => {
                // Deftype combines defrecord + inline protocol implementations
                // 1. Generate constructor using shared helper
                self.generate_record_constructor(name, fields)?;

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());

                // 2. Generate protocol method implementations
                for (protocol_name, methods) in protocols {
                    // Extract protocol simple name (after / if qualified)
                    let protocol_simple_name: &str = if Self::is_qualified_name(protocol_name) {
                        protocol_name.split('/').last().unwrap()
                    } else {
                        protocol_name.as_str()
                    };

                    for method in methods {
                        let func_name = format!("{}_{}_{}", name, protocol_name, method.name);

                        let param_types: Vec<_> = method
                            .params
                            .iter()
                            .map(|_| value_ptr_type.into())
                            .collect();

                        let fn_type = value_ptr_type.fn_type(&param_types, false);
                        let function = self.module.add_function(&func_name, fn_type, None);
                        self.functions.insert(func_name.clone(), function);

                        // Save state
                        let saved_vars = self.variables.clone();
                        let saved_block = self.builder.get_insert_block();

                        // Create entry block
                        let entry = self.context.append_basic_block(function, "entry");
                        self.builder.position_at_end(entry);
                        self.variables.clear();

                        // Bind parameters
                        for (i, param_pattern) in method.params.iter().enumerate() {
                            let param_val = function
                                .get_nth_param(i as u32)
                                .unwrap()
                                .into_pointer_value();
                            self.destructure_pattern(param_pattern, param_val)?;
                        }

                        // Compile method body
                        let result = self.compile_expr(&method.body)?;
                        self.builder.build_return(Some(&result)).unwrap();

                        // Restore state
                        self.variables = saved_vars;
                        if let Some(block) = saved_block {
                            self.builder.position_at_end(block);
                        }

                        // PHASE 4.3: Register protocol method in runtime registry
                        // This enables automatic protocol dispatch at runtime
                        let register_fn = self
                            .module
                            .get_function("clorus_register_protocol_method")
                            .ok_or("clorus_register_protocol_method not declared")?;

                        // Create string constants for registration
                        let type_name_str = self
                            .builder
                            .build_global_string_ptr(name, "type_name_str")
                            .unwrap();
                        let proto_name_str = self
                            .builder
                            .build_global_string_ptr(protocol_simple_name, "proto_name_str")
                            .unwrap();
                        let method_name_str = self
                            .builder
                            .build_global_string_ptr(&method.name, "method_name_str")
                            .unwrap();

                        // Get function pointer as i64
                        let fn_ptr = function.as_global_value().as_pointer_value();
                        let fn_ptr_int = self
                            .builder
                            .build_ptr_to_int(fn_ptr, self.context.i64_type(), "fn_ptr_int")
                            .unwrap();

                        // Call registration function
                        self.builder
                            .build_call(
                                register_fn,
                                &[
                                    type_name_str.as_pointer_value().into(),
                                    proto_name_str.as_pointer_value().into(),
                                    method_name_str.as_pointer_value().into(),
                                    fn_ptr_int.into(),
                                ],
                                "register_protocol",
                            )
                            .unwrap();
                    }
                }

                // Return nil for the deftype form itself
                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let nil_val = self
                    .builder
                    .build_call(nil_fn, &[], "deftype_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(nil_val)
            }

            Expr::ExtendType {
                type_name,
                protocol_name,
                methods,
            } => {
                // Generate functions for each protocol method implementation
                // Function names are mangled: TypeName_ProtocolName_methodName
                // Example: Point_Drawable_draw

                // Extract protocol simple name (after / if qualified)
                let protocol_simple_name: &str = if Self::is_qualified_name(protocol_name) {
                    protocol_name.split('/').last().unwrap()
                } else {
                    protocol_name.as_str()
                };

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());

                for method in methods {
                    // Generate mangled function name
                    let func_name = format!("{}_{}_{}", type_name, protocol_name, method.name);

                    // Create parameter types (all Value*)
                    let param_types: Vec<_> = method
                        .params
                        .iter()
                        .map(|_| value_ptr_type.into())
                        .collect();

                    let fn_type = value_ptr_type.fn_type(&param_types, false);
                    let function = self.module.add_function(&func_name, fn_type, None);

                    // Add to function table
                    self.functions.insert(func_name.clone(), function);

                    // Save current state
                    let saved_vars = self.variables.clone();
                    let saved_block = self.builder.get_insert_block();

                    // Create entry block
                    let entry = self.context.append_basic_block(function, "entry");
                    self.builder.position_at_end(entry);

                    // Clear variables for function scope
                    self.variables.clear();

                    // Bind parameters with destructuring support
                    for (i, param_pattern) in method.params.iter().enumerate() {
                        let param_val = function
                            .get_nth_param(i as u32)
                            .unwrap()
                            .into_pointer_value();

                        self.destructure_pattern(param_pattern, param_val)?;
                    }

                    // Compile method body
                    let result = self.compile_expr(&method.body)?;
                    self.builder.build_return(Some(&result)).unwrap();

                    // Restore previous state
                    self.variables = saved_vars.clone();
                    if let Some(block) = saved_block {
                        self.builder.position_at_end(block);
                    }

                    // PHASE 4.3: Register protocol method in runtime registry
                    let register_fn = self
                        .module
                        .get_function("clorus_register_protocol_method")
                        .ok_or("clorus_register_protocol_method not declared")?;

                    // Create string constants
                    let type_name_str = self
                        .builder
                        .build_global_string_ptr(type_name, "type_name_str")
                        .unwrap();
                    let proto_name_str = self
                        .builder
                        .build_global_string_ptr(protocol_simple_name, "proto_name_str")
                        .unwrap();
                    let method_name_str = self
                        .builder
                        .build_global_string_ptr(&method.name, "method_name_str")
                        .unwrap();

                    // Get function pointer as i64
                    let fn_ptr = function.as_global_value().as_pointer_value();
                    let fn_ptr_int = self
                        .builder
                        .build_ptr_to_int(fn_ptr, self.context.i64_type(), "fn_ptr_int")
                        .unwrap();

                    // Call registration function
                    self.builder
                        .build_call(
                            register_fn,
                            &[
                                type_name_str.as_pointer_value().into(),
                                proto_name_str.as_pointer_value().into(),
                                method_name_str.as_pointer_value().into(),
                                fn_ptr_int.into(),
                            ],
                            "register_protocol",
                        )
                        .unwrap();
                }

                // extend-type returns nil
                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let nil_val = self
                    .builder
                    .build_call(nil_fn, &[], "extend_type_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(nil_val)
            }

            Expr::Defmulti {
                name,
                dispatch_fn,
                metadata,
            } => {
                // Compile dispatch function and expose it as a var-backed global with metadata.
                let dispatch_fn_name = format!("{}_dispatch", name);
                let mangled_name = if self.namespace.current == "user" {
                    name.clone()
                } else {
                    format!(
                        "clorus_{}_{}",
                        self.namespace.current.replace('.', "_").replace('-', "_"),
                        name.replace('-', "_")
                    )
                };

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());

                // Dispatch function takes argument value + environment.
                let param_types = vec![value_ptr_type.into(), value_ptr_type.into()];
                let fn_type = value_ptr_type.fn_type(&param_types, false);
                let function = self.module.add_function(&dispatch_fn_name, fn_type, None);

                // Add to function table under both internal dispatch name and callable symbol name.
                self.functions.insert(dispatch_fn_name.clone(), function);
                self.functions.insert(mangled_name.clone(), function);
                self.function_signatures
                    .insert(mangled_name.clone(), (1, false));
                let call_frame = self.create_call_frame_adapter(function, 1, false)?;
                self.function_call_frames
                    .insert(mangled_name.clone(), call_frame);
                self.multimethod_dispatch
                    .insert(name.clone(), *dispatch_fn.clone());
                // Redefining defmulti resets its method/preference table in this compile unit.
                self.multimethod_methods.remove(name);
                self.multimethod_preferences.remove(name);

                // Save current state
                let saved_vars = self.variables.clone();
                let saved_block = self.builder.get_insert_block();

                // Create entry block
                let entry = self.context.append_basic_block(function, "entry");
                self.builder.position_at_end(entry);

                // Clear variables for function scope
                self.variables.clear();

                // Bind parameter as 'arg'
                let param_val = function.get_nth_param(0).unwrap().into_pointer_value();
                let arg_alloca = self.create_entry_block_alloca("arg");
                self.builder.build_store(arg_alloca, param_val).unwrap();
                self.variables.insert("arg".to_string(), arg_alloca);

                // Compile dispatch function body
                let result = self.compile_expr(dispatch_fn)?;
                self.builder.build_return(Some(&result)).unwrap();

                // Restore previous state
                self.variables = saved_vars;
                if let Some(block) = saved_block {
                    self.builder.position_at_end(block);
                }

                // Create and store var-backed function value so #'name carries metadata.
                let function_ptr = call_frame.as_global_value().as_pointer_value();
                let function_ptr_as_i8 = self
                    .builder
                    .build_pointer_cast(function_ptr, value_ptr_type, "defmulti_func_ptr_cast")
                    .unwrap();
                let function_new_fn = self
                    .module
                    .get_function("clorus_function_new_call_frame")
                    .ok_or("clorus_function_new_call_frame not declared")?;
                let arity_val = self.context.i32_type().const_int(1, false);
                let null_env = value_ptr_type
                    .ptr_type(AddressSpace::default())
                    .const_null();
                let env_size = self.context.i32_type().const_zero();
                let fn_value = self
                    .builder
                    .build_call(
                        function_new_fn,
                        &[
                            function_ptr_as_i8.into(),
                            arity_val.into(),
                            null_env.into(),
                            env_size.into(),
                        ],
                        "defmulti_value",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let str_fn = self
                    .module
                    .get_function("clorus_value_string")
                    .ok_or("clorus_value_string not declared")?;
                let var_new_fn = self
                    .module
                    .get_function("clorus_var_new")
                    .ok_or("clorus_var_new not declared")?;
                let value_from_var_fn = self
                    .module
                    .get_function("clorus_value_from_var")
                    .ok_or("clorus_value_from_var not declared")?;
                let set_meta_fn = self
                    .module
                    .get_function("clorus_var_set_meta")
                    .ok_or("clorus_var_set_meta not declared")?;
                let name_str = self
                    .builder
                    .build_global_string_ptr(name, "defmulti_var_name")
                    .unwrap();
                let name_val = self
                    .builder
                    .build_call(
                        str_fn,
                        &[name_str.as_pointer_value().into()],
                        "defmulti_var_name_val",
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
                        &[name_val.into(), fn_value.into()],
                        "defmulti_var_ptr",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                if let Some(meta_entries) = metadata {
                    for (k, v) in meta_entries {
                        let key_name = match k {
                            Expr::Keyword(s) => Some(s.clone()),
                            Expr::Symbol(s) => Some(s.clone()),
                            Expr::String(s) => Some(s.clone()),
                            _ => None,
                        };
                        let Some(key_name) = key_name else { continue };

                        let key_str = self
                            .builder
                            .build_global_string_ptr(&key_name, "defmulti_meta_key")
                            .unwrap();
                        let key_val = self
                            .builder
                            .build_call(
                                str_fn,
                                &[key_str.as_pointer_value().into()],
                                "defmulti_meta_key_val",
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                        let meta_val = self.compile_expr(v)?;
                        self.builder
                            .build_call(
                                set_meta_fn,
                                &[var_ptr.into(), key_val.into(), meta_val.into()],
                                "defmulti_set_meta",
                            )
                            .unwrap();
                    }
                }

                let stored_val = self
                    .builder
                    .build_call(value_from_var_fn, &[var_ptr.into()], "defmulti_var_value")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let global = if let Some(existing_global) = self.globals.get(&mangled_name) {
                    *existing_global
                } else {
                    let global = self.module.add_global(
                        value_ptr_type,
                        Some(AddressSpace::default()),
                        &mangled_name,
                    );
                    global.set_initializer(&value_ptr_type.const_null());
                    self.globals.insert(mangled_name.clone(), global);
                    global
                };
                let retain_fn = self
                    .module
                    .get_function("clorus_retain")
                    .ok_or("clorus_retain not declared")?;
                self.builder
                    .build_call(retain_fn, &[stored_val.into()], "retain_defmulti_val")
                    .unwrap();
                let old_val = self
                    .builder
                    .build_load(
                        value_ptr_type,
                        global.as_pointer_value(),
                        "old_defmulti_val",
                    )
                    .unwrap()
                    .into_pointer_value();
                let null_ptr = value_ptr_type.const_null();
                let is_null = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::EQ,
                        old_val,
                        null_ptr,
                        "old_defmulti_is_null",
                    )
                    .unwrap();
                let release_fn = self
                    .module
                    .get_function("clorus_release")
                    .ok_or("clorus_release not declared")?;
                let current_fn = self
                    .builder
                    .get_insert_block()
                    .and_then(|b| b.get_parent())
                    .ok_or("No current function for defmulti")?;
                let release_block = self
                    .context
                    .append_basic_block(current_fn, "defmulti_release_old");
                let cont_block = self
                    .context
                    .append_basic_block(current_fn, "defmulti_store_new");
                self.builder
                    .build_conditional_branch(is_null, cont_block, release_block)
                    .unwrap();
                self.builder.position_at_end(release_block);
                self.builder
                    .build_call(release_fn, &[old_val.into()], "release_old_defmulti")
                    .unwrap();
                self.builder.build_unconditional_branch(cont_block).unwrap();
                self.builder.position_at_end(cont_block);
                self.builder
                    .build_store(global.as_pointer_value(), stored_val)
                    .unwrap();

                // defmulti returns nil
                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let nil_val = self
                    .builder
                    .build_call(nil_fn, &[], "defmulti_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(nil_val)
            }

            Expr::Defmethod {
                name,
                dispatch_value,
                params,
                body,
            } => {
                // Generate function name based on multimethod name and dispatch value
                // Convert dispatch value to string for function name
                let dispatch_str = match dispatch_value.as_ref() {
                    Expr::Keyword(k) => k.clone(),
                    Expr::Symbol(s) => s.clone(),
                    Expr::Long(n) => format!("{}", *n),
                    Expr::Double(n) => format!("{}", *n as i64),
                    Expr::String(s) => s.replace("-", "_").replace(" ", "_"),
                    _ => {
                        return Err(
                            "Dispatch value must be a keyword, symbol, number, or string"
                                .to_string(),
                        )
                    }
                };

                let func_name = if self.namespace.current == "user" {
                    format!("{}_{}", name, dispatch_str)
                } else {
                    format!(
                        "clorus_{}_{}_{}",
                        self.namespace.current.replace('.', "_").replace('-', "_"),
                        name.replace('-', "_"),
                        dispatch_str
                    )
                };

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());

                // Create parameter types (all Value*)
                let param_types: Vec<_> = params.iter().map(|_| value_ptr_type.into()).collect();

                let fn_type = value_ptr_type.fn_type(&param_types, false);
                let function = self.module.add_function(&func_name, fn_type, None);

                // Add to function table
                self.functions.insert(func_name.clone(), function);
                self.multimethod_methods.entry(name.clone()).or_default();
                let methods = self
                    .multimethod_methods
                    .get_mut(name)
                    .expect("multimethod method table exists");
                let target_dispatch = *dispatch_value.clone();
                // Clojure semantics: redefining the same dispatch value replaces prior implementation.
                methods
                    .retain(|m| !(m.arity == params.len() && m.dispatch_value == target_dispatch));
                methods.push(MultimethodMethod {
                    dispatch_value: target_dispatch,
                    function,
                    arity: params.len(),
                });

                // Save current state
                let saved_vars = self.variables.clone();
                let saved_block = self.builder.get_insert_block();

                // Create entry block
                let entry = self.context.append_basic_block(function, "entry");
                self.builder.position_at_end(entry);

                // Clear variables for function scope
                self.variables.clear();

                // Bind parameters with destructuring support
                for (i, param_pattern) in params.iter().enumerate() {
                    let param_val = function
                        .get_nth_param(i as u32)
                        .unwrap()
                        .into_pointer_value();

                    self.destructure_pattern(param_pattern, param_val)?;
                }

                // Compile method body
                let result = self.compile_expr(body)?;
                self.builder.build_return(Some(&result)).unwrap();

                // Restore previous state
                self.variables = saved_vars;
                if let Some(block) = saved_block {
                    self.builder.position_at_end(block);
                }

                // defmethod returns nil
                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let nil_val = self
                    .builder
                    .build_call(nil_fn, &[], "defmethod_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(nil_val)
            }

            Expr::PreferMethod {
                name,
                preferred_dispatch,
                over_dispatch,
            } => {
                if !self.multimethod_dispatch.contains_key(name) {
                    return Err(format!(
                        "prefer-method references undefined multimethod '{}'",
                        name
                    ));
                }
                let entry = self
                    .multimethod_preferences
                    .entry(name.clone())
                    .or_default();
                let preferred = *preferred_dispatch.clone();
                let over = *over_dispatch.clone();
                if !entry.iter().any(|(p, o)| *p == preferred && *o == over) {
                    entry.push((preferred, over));
                }

                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let nil_val = self
                    .builder
                    .build_call(nil_fn, &[], "prefer_method_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(nil_val)
            }

            Expr::RemoveMethod {
                name,
                dispatch_value,
            } => {
                if !self.multimethod_dispatch.contains_key(name) {
                    return Err(format!(
                        "remove-method references undefined multimethod '{}'",
                        name
                    ));
                }
                let target = *dispatch_value.clone();
                if let Some(methods) = self.multimethod_methods.get_mut(name) {
                    methods.retain(|m| m.dispatch_value != target);
                }
                if let Some(prefs) = self.multimethod_preferences.get_mut(name) {
                    prefs.retain(|(preferred, over)| preferred != &target && over != &target);
                }

                let nil_fn = self
                    .module
                    .get_function("clorus_value_nil")
                    .ok_or("clorus_value_nil not declared")?;
                let nil_val = self
                    .builder
                    .build_call(nil_fn, &[], "remove_method_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(nil_val)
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
                let body_result = self.compile_expr(body)?;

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
                        let catch_saved_vars = self.variables.clone();
                        let catch_alloca = self.create_entry_block_alloca(&catch_clause.binding);
                        self.builder.build_store(catch_alloca, payload).unwrap();
                        self.variables
                            .insert(catch_clause.binding.clone(), catch_alloca);

                        let handler_value = self.compile_expr(&catch_clause.handler)?;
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
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let phi = self
                        .builder
                        .build_phi(value_ptr_type, "try_result")
                        .unwrap();
                    for (val, bb) in incoming {
                        phi.add_incoming(&[(&val, bb)]);
                    }
                    result_value = phi.as_basic_value().into_pointer_value();
                }

                if let Some(finally_expr) = finally_block {
                    self.compile_expr(finally_expr)?;
                }

                self.variables = saved_vars;
                Ok(result_value)
            }

            Expr::Throw { expr } => {
                // throw returns a language-level exception wrapper that propagates through expressions.
                let payload = self.compile_expr(expr)?;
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

                if func == "methods" {
                    if args.len() != 1 {
                        return Err(
                            "methods expects exactly one argument: (methods multimethod-symbol)"
                                .to_string(),
                        );
                    }
                    let Some(mm_name) = Self::multimethod_name_from_symbol_arg(&args[0]) else {
                        return Err("methods requires a multimethod symbol argument".to_string());
                    };
                    if !self.multimethod_dispatch.contains_key(&mm_name) {
                        return Err(format!(
                            "methods references undefined multimethod '{}'",
                            mm_name
                        ));
                    }

                    let map_empty_fn = self
                        .module
                        .get_function("clorus_map_empty")
                        .ok_or("clorus_map_empty not declared")?;
                    let map_assoc_fn = self
                        .module
                        .get_function("clorus_map_assoc")
                        .ok_or("clorus_map_assoc not declared")?;

                    let mut out_map = self
                        .builder
                        .build_call(map_empty_fn, &[], "methods_empty")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    let mut grouped: Vec<(Expr, Vec<MultimethodMethod<'ctx>>)> = Vec::new();
                    for method in self
                        .multimethod_methods
                        .get(&mm_name)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                    {
                        if let Some((_, entries)) = grouped
                            .iter_mut()
                            .find(|(dispatch, _)| *dispatch == method.dispatch_value)
                        {
                            entries.push(method);
                        } else {
                            grouped.push((method.dispatch_value.clone(), vec![method]));
                        }
                    }

                    for (idx, (dispatch_expr, methods)) in grouped.iter().enumerate() {
                        let key = self.compile_expr(dispatch_expr)?;
                        let fn_val = self.build_function_value_from_method_set(
                            methods,
                            &format!("methods_value_{}", idx),
                        )?;
                        out_map = self
                            .builder
                            .build_call(
                                map_assoc_fn,
                                &[out_map.into(), key.into(), fn_val.into()],
                                &format!("methods_assoc_{}", idx),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                    }
                    return Ok(out_map);
                }

                if func == "prefers" {
                    if args.len() != 1 {
                        return Err(
                            "prefers expects exactly one argument: (prefers multimethod-symbol)"
                                .to_string(),
                        );
                    }
                    let Some(mm_name) = Self::multimethod_name_from_symbol_arg(&args[0]) else {
                        return Err("prefers requires a multimethod symbol argument".to_string());
                    };
                    if !self.multimethod_dispatch.contains_key(&mm_name) {
                        return Err(format!(
                            "prefers references undefined multimethod '{}'",
                            mm_name
                        ));
                    }

                    let map_empty_fn = self
                        .module
                        .get_function("clorus_map_empty")
                        .ok_or("clorus_map_empty not declared")?;
                    let map_assoc_fn = self
                        .module
                        .get_function("clorus_map_assoc")
                        .ok_or("clorus_map_assoc not declared")?;
                    let set_empty_fn = self
                        .module
                        .get_function("clorus_set_empty")
                        .ok_or("clorus_set_empty not declared")?;
                    let set_conj_fn = self
                        .module
                        .get_function("clorus_set_conj")
                        .ok_or("clorus_set_conj not declared")?;

                    let mut grouped: Vec<(Expr, Vec<Expr>)> = Vec::new();
                    for (preferred, over) in self
                        .multimethod_preferences
                        .get(&mm_name)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                    {
                        if let Some((_, overs)) = grouped
                            .iter_mut()
                            .find(|(dispatch, _)| *dispatch == preferred)
                        {
                            if !overs.iter().any(|x| x == &over) {
                                overs.push(over);
                            }
                        } else {
                            grouped.push((preferred, vec![over]));
                        }
                    }

                    let mut out_map = self
                        .builder
                        .build_call(map_empty_fn, &[], "prefers_empty")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    for (idx, (preferred, overs)) in grouped.iter().enumerate() {
                        let key = self.compile_expr(preferred)?;
                        let mut over_set = self
                            .builder
                            .build_call(set_empty_fn, &[], &format!("prefers_set_empty_{}", idx))
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                        for (over_idx, over_expr) in overs.iter().enumerate() {
                            let over_val = self.compile_expr(over_expr)?;
                            over_set = self
                                .builder
                                .build_call(
                                    set_conj_fn,
                                    &[over_set.into(), over_val.into()],
                                    &format!("prefers_set_conj_{}_{}", idx, over_idx),
                                )
                                .unwrap()
                                .try_as_basic_value()
                                .left()
                                .unwrap()
                                .into_pointer_value();
                        }
                        out_map = self
                            .builder
                            .build_call(
                                map_assoc_fn,
                                &[out_map.into(), key.into(), over_set.into()],
                                &format!("prefers_assoc_{}", idx),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                    }
                    return Ok(out_map);
                }

                if func == "get-method" {
                    if args.len() != 2 {
                        return Err("get-method expects exactly two arguments: (get-method multimethod-symbol dispatch-val)".to_string());
                    }
                    let Some(mm_name) = Self::multimethod_name_from_symbol_arg(&args[0]) else {
                        return Err("get-method requires a multimethod symbol as first argument"
                            .to_string());
                    };
                    if !self.multimethod_dispatch.contains_key(&mm_name) {
                        return Err(format!(
                            "get-method references undefined multimethod '{}'",
                            mm_name
                        ));
                    }

                    let dispatch_key = self.compile_expr(&args[1])?;
                    let equals_fn = self
                        .module
                        .get_function("clorus_equals")
                        .ok_or("clorus_equals not declared")?;
                    let isa_fn = self
                        .module
                        .get_function("clorus_isa_i32")
                        .ok_or("clorus_isa_i32 not declared")?;
                    let nil_fn = self
                        .module
                        .get_function("clorus_value_nil")
                        .ok_or("clorus_value_nil not declared")?;

                    let mut grouped: Vec<(Expr, Vec<MultimethodMethod<'ctx>>)> = Vec::new();
                    let mut default_methods: Vec<MultimethodMethod<'ctx>> = Vec::new();
                    for method in self
                        .multimethod_methods
                        .get(&mm_name)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                    {
                        if method.dispatch_value == Expr::Keyword("default".to_string()) {
                            default_methods.push(method);
                            continue;
                        }
                        if let Some((_, entries)) = grouped
                            .iter_mut()
                            .find(|(dispatch, _)| *dispatch == method.dispatch_value)
                        {
                            entries.push(method);
                        } else {
                            grouped.push((method.dispatch_value.clone(), vec![method]));
                        }
                    }

                    if grouped.len() > 1 {
                        grouped.sort_by(|(a, _), (b, _)| {
                            if self.multimethod_prefers(&mm_name, a, b) {
                                std::cmp::Ordering::Less
                            } else if self.multimethod_prefers(&mm_name, b, a) {
                                std::cmp::Ordering::Greater
                            } else {
                                std::cmp::Ordering::Equal
                            }
                        });
                    }

                    let function = self
                        .builder
                        .get_insert_block()
                        .and_then(|b| b.get_parent())
                        .ok_or("Call must be inside a function")?;
                    let merge_bb = self
                        .context
                        .append_basic_block(function, "get_method_merge");
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let mut incoming: Vec<(PointerValue<'ctx>, BasicBlock<'ctx>)> = Vec::new();

                    for (idx, (dispatch_expr, methods)) in grouped.iter().enumerate() {
                        let match_bb = self
                            .context
                            .append_basic_block(function, &format!("get_method_match_{}", idx));
                        let next_bb = self
                            .context
                            .append_basic_block(function, &format!("get_method_next_{}", idx));

                        let expected = self.compile_expr(dispatch_expr)?;
                        let exact_match_raw = self
                            .builder
                            .build_call(
                                equals_fn,
                                &[dispatch_key.into(), expected.into()],
                                &format!("get_method_exact_match_raw_{}", idx),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_int_value();
                        let exact_match_norm = self
                            .builder
                            .build_and(
                                exact_match_raw,
                                exact_match_raw.get_type().const_int(1, false),
                                &format!("get_method_exact_match_norm_{}", idx),
                            )
                            .unwrap();
                        let exact_match = self
                            .builder
                            .build_int_compare(
                                IntPredicate::NE,
                                exact_match_norm,
                                exact_match_raw.get_type().const_zero(),
                                &format!("get_method_exact_match_{}", idx),
                            )
                            .unwrap();
                        let isa_match_i32 = self
                            .builder
                            .build_call(
                                isa_fn,
                                &[dispatch_key.into(), expected.into()],
                                &format!("get_method_isa_match_{}", idx),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_int_value();
                        let isa_match = self
                            .builder
                            .build_int_compare(
                                IntPredicate::NE,
                                isa_match_i32,
                                self.context.i32_type().const_zero(),
                                &format!("get_method_isa_match_bool_{}", idx),
                            )
                            .unwrap();
                        let is_match = self
                            .builder
                            .build_or(
                                exact_match,
                                isa_match,
                                &format!("get_method_is_match_{}", idx),
                            )
                            .unwrap();
                        self.builder
                            .build_conditional_branch(is_match, match_bb, next_bb)
                            .unwrap();

                        self.builder.position_at_end(match_bb);
                        let fn_val = self.build_function_value_from_method_set(
                            methods,
                            &format!("get_method_value_{}", idx),
                        )?;
                        self.builder.build_unconditional_branch(merge_bb).unwrap();
                        let bb = self.builder.get_insert_block().unwrap();
                        incoming.push((fn_val, bb));

                        self.builder.position_at_end(next_bb);
                    }

                    let fallback = if default_methods.is_empty() {
                        self.builder
                            .build_call(nil_fn, &[], "get_method_nil")
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value()
                    } else {
                        self.build_function_value_from_method_set(
                            &default_methods,
                            "get_method_default",
                        )?
                    };
                    self.builder.build_unconditional_branch(merge_bb).unwrap();
                    let fallback_bb = self.builder.get_insert_block().unwrap();
                    incoming.push((fallback, fallback_bb));

                    self.builder.position_at_end(merge_bb);
                    let phi = self
                        .builder
                        .build_phi(value_ptr_type, "get_method_result")
                        .unwrap();
                    for (v, b) in incoming {
                        phi.add_incoming(&[(&v, b)]);
                    }
                    return Ok(phi.as_basic_value().into_pointer_value());
                }

                // Multimethod dispatch: resolve dispatch value and route to matching defmethod.
                if let Some(dispatch_expr) = self.multimethod_dispatch.get(func).cloned() {
                    let methods_all = self
                        .multimethod_methods
                        .get(func)
                        .cloned()
                        .unwrap_or_default();

                    let mut arg_values = Vec::new();
                    for arg in args {
                        arg_values.push(self.compile_expr(arg)?);
                    }
                    let dispatch_key =
                        self.compile_multimethod_dispatch_key(&dispatch_expr, &arg_values)?;

                    let mut methods = Vec::new();
                    let mut default_method: Option<MultimethodMethod<'ctx>> = None;
                    for m in methods_all.into_iter() {
                        if m.arity != arg_values.len() {
                            continue;
                        }
                        if m.dispatch_value == Expr::Keyword("default".to_string()) {
                            default_method = Some(m);
                        } else {
                            methods.push(m);
                        }
                    }

                    if methods.len() > 1 {
                        methods.sort_by(|a, b| {
                            if self.multimethod_prefers(func, &a.dispatch_value, &b.dispatch_value)
                            {
                                std::cmp::Ordering::Less
                            } else if self.multimethod_prefers(
                                func,
                                &b.dispatch_value,
                                &a.dispatch_value,
                            ) {
                                std::cmp::Ordering::Greater
                            } else {
                                std::cmp::Ordering::Equal
                            }
                        });
                    }

                    let function = self
                        .builder
                        .get_insert_block()
                        .and_then(|b| b.get_parent())
                        .ok_or("Call must be inside a function")?;
                    let merge_bb = self.context.append_basic_block(function, "mm_merge");
                    let mut incoming: Vec<(PointerValue<'ctx>, BasicBlock<'ctx>)> = Vec::new();
                    let equals_fn = self
                        .module
                        .get_function("clorus_equals")
                        .ok_or("clorus_equals not declared")?;
                    let isa_fn = self
                        .module
                        .get_function("clorus_isa_i32")
                        .ok_or("clorus_isa_i32 not declared")?;

                    for (idx, method) in methods.iter().enumerate() {
                        let match_bb = self
                            .context
                            .append_basic_block(function, &format!("mm_match_{}", idx));
                        let next_bb = self
                            .context
                            .append_basic_block(function, &format!("mm_next_{}", idx));

                        let expected = self.compile_expr(&method.dispatch_value)?;
                        let exact_match_raw = self
                            .builder
                            .build_call(
                                equals_fn,
                                &[dispatch_key.into(), expected.into()],
                                &format!("mm_exact_match_{}", idx),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_int_value();
                        let exact_match_norm = self
                            .builder
                            .build_and(
                                exact_match_raw,
                                exact_match_raw.get_type().const_int(1, false),
                                &format!("mm_exact_match_norm_{}", idx),
                            )
                            .unwrap();
                        let exact_match = self
                            .builder
                            .build_int_compare(
                                IntPredicate::NE,
                                exact_match_norm,
                                exact_match_raw.get_type().const_zero(),
                                &format!("mm_exact_match_bool_{}", idx),
                            )
                            .unwrap();
                        let isa_match_i32 = self
                            .builder
                            .build_call(
                                isa_fn,
                                &[dispatch_key.into(), expected.into()],
                                &format!("mm_isa_match_{}", idx),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_int_value();
                        let isa_match = self
                            .builder
                            .build_int_compare(
                                IntPredicate::NE,
                                isa_match_i32,
                                self.context.i32_type().const_zero(),
                                &format!("mm_isa_match_bool_{}", idx),
                            )
                            .unwrap();
                        let is_match = self
                            .builder
                            .build_or(exact_match, isa_match, &format!("mm_is_match_{}", idx))
                            .unwrap();
                        self.builder
                            .build_conditional_branch(is_match, match_bb, next_bb)
                            .unwrap();

                        self.builder.position_at_end(match_bb);
                        let metadata_args: Vec<BasicMetadataValueEnum> =
                            arg_values.iter().map(|v| (*v).into()).collect();
                        let result = self
                            .builder
                            .build_call(
                                method.function,
                                &metadata_args,
                                &format!("mm_call_{}", idx),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                        self.builder.build_unconditional_branch(merge_bb).unwrap();
                        let match_end = self.builder.get_insert_block().unwrap();
                        incoming.push((result, match_end));

                        self.builder.position_at_end(next_bb);
                    }

                    if let Some(method) = default_method {
                        let metadata_args: Vec<BasicMetadataValueEnum> =
                            arg_values.iter().map(|v| (*v).into()).collect();
                        let result = self
                            .builder
                            .build_call(method.function, &metadata_args, "mm_call_default")
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                        self.builder.build_unconditional_branch(merge_bb).unwrap();
                        let bb = self.builder.get_insert_block().unwrap();
                        incoming.push((result, bb));
                    } else {
                        let nil_fn = self
                            .module
                            .get_function("clorus_value_nil")
                            .ok_or("clorus_value_nil not declared")?;
                        let nil_val = self
                            .builder
                            .build_call(nil_fn, &[], "mm_no_method_nil")
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                        self.builder.build_unconditional_branch(merge_bb).unwrap();
                        let bb = self.builder.get_insert_block().unwrap();
                        incoming.push((nil_val, bb));
                    }

                    self.builder.position_at_end(merge_bb);
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let phi = self.builder.build_phi(value_ptr_type, "mm_result").unwrap();
                    for (v, b) in incoming {
                        phi.add_incoming(&[(&v, b)]);
                    }
                    return Ok(phi.as_basic_value().into_pointer_value());
                }

                // PHASE 5.2: Automatic Protocol Dispatch
                // Check if this is a protocol method call
                if let Some((protocol_name, param_count)) = self.protocol_methods.get(func).cloned()
                {
                    // Verify argument count matches
                    if args.len() != param_count {
                        return Err(format!(
                            "Protocol method {} expects {} arguments, got {}",
                            func,
                            param_count,
                            args.len()
                        ));
                    }

                    // Compile all arguments first
                    let mut arg_values = Vec::new();
                    for arg in args {
                        arg_values.push(self.compile_expr(arg)?);
                    }

                    // Extract __type__ from first argument (the instance)
                    let instance = arg_values[0];

                    // Get map-get function to extract __type__ field
                    let map_get_fn = self
                        .module
                        .get_function("clorus_map_get")
                        .ok_or("clorus_map_get not declared")?;

                    // Create __type__ keyword
                    let keyword_fn = self
                        .module
                        .get_function("clorus_keyword")
                        .ok_or("clorus_keyword not declared")?;
                    let type_keyword_str = self
                        .builder
                        .build_global_string_ptr("__type__", "dispatch_type_keyword")
                        .unwrap();
                    let type_keyword = self
                        .builder
                        .build_call(
                            keyword_fn,
                            &[type_keyword_str.as_pointer_value().into()],
                            "dispatch_type_kw",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // Extract type name from instance
                    let type_name_val = self
                        .builder
                        .build_call(
                            map_get_fn,
                            &[instance.into(), type_keyword.into()],
                            "dispatch_type_name",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // Get string data from Value*
                    let str_data_fn = self
                        .module
                        .get_function("clorus_string_data")
                        .ok_or("clorus_string_data not declared")?;
                    let type_name_cstr = self
                        .builder
                        .build_call(str_data_fn, &[type_name_val.into()], "dispatch_type_cstr")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // Lookup protocol method in registry
                    let lookup_fn = self
                        .module
                        .get_function("clorus_lookup_protocol_method")
                        .ok_or("clorus_lookup_protocol_method not declared")?;

                    // Create string constants for protocol and method names
                    let protocol_name_str = self
                        .builder
                        .build_global_string_ptr(&protocol_name, "dispatch_proto")
                        .unwrap();
                    let method_name_str = self
                        .builder
                        .build_global_string_ptr(func, "dispatch_method")
                        .unwrap();

                    // Call lookup function
                    let fn_ptr_int = self
                        .builder
                        .build_call(
                            lookup_fn,
                            &[
                                type_name_cstr.into(),
                                protocol_name_str.as_pointer_value().into(),
                                method_name_str.as_pointer_value().into(),
                            ],
                            "dispatch_fn_ptr",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_int_value();

                    // Check if method was found (non-zero)
                    let zero = self.context.i64_type().const_zero();
                    let found = self
                        .builder
                        .build_int_compare(IntPredicate::NE, fn_ptr_int, zero, "dispatch_found")
                        .unwrap();

                    let current_fn = self
                        .builder
                        .get_insert_block()
                        .and_then(|b| b.get_parent())
                        .ok_or("Call must be inside a function")?;

                    let found_block = self
                        .context
                        .append_basic_block(current_fn, "dispatch_found");
                    let not_found_block = self
                        .context
                        .append_basic_block(current_fn, "dispatch_not_found");
                    let continue_block = self
                        .context
                        .append_basic_block(current_fn, "dispatch_continue");

                    self.builder
                        .build_conditional_branch(found, found_block, not_found_block)
                        .unwrap();

                    // Found block: cast and call the function
                    self.builder.position_at_end(found_block);

                    let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let fn_ptr = self
                        .builder
                        .build_int_to_ptr(fn_ptr_int, i8_ptr_type, "dispatch_fn")
                        .unwrap();

                    // Create function type: (Value*, ...) -> Value*
                    let param_types: Vec<_> =
                        (0..param_count).map(|_| i8_ptr_type.into()).collect();
                    let fn_type = i8_ptr_type.fn_type(&param_types, false);

                    // Cast to function pointer type
                    let fn_ptr_typed = self
                        .builder
                        .build_pointer_cast(
                            fn_ptr,
                            fn_type.ptr_type(AddressSpace::default()),
                            "dispatch_fn_typed",
                        )
                        .unwrap();

                    // Call the function
                    let arg_metadata: Vec<_> = arg_values.iter().map(|&v| v.into()).collect();

                    let result = self
                        .builder
                        .build_indirect_call(
                            fn_type,
                            fn_ptr_typed,
                            &arg_metadata,
                            "dispatch_result",
                        )
                        .unwrap();

                    let result_val = result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                    self.builder
                        .build_unconditional_branch(continue_block)
                        .unwrap();

                    // Not found block: error
                    self.builder.position_at_end(not_found_block);

                    // Build error message that includes the actual type name
                    let println_fn = self
                        .module
                        .get_function("clorus_println_variadic")
                        .ok_or("clorus_println_variadic not declared")?;
                    let str_fn = self
                        .module
                        .get_function("clorus_value_string")
                        .ok_or("clorus_value_string not declared")?;
                    let vec_empty_fn = self
                        .module
                        .get_function("clorus_vector_empty")
                        .ok_or("clorus_vector_empty not declared")?;
                    let vec_conj_fn = self
                        .module
                        .get_function("clorus_vector_conj")
                        .ok_or("clorus_vector_conj not declared")?;

                    // Create error message parts
                    let error_msg1 = format!(
                        "No implementation of protocol method {}.{} found for type: ",
                        protocol_name, func
                    );
                    let error_str1 = self
                        .builder
                        .build_global_string_ptr(&error_msg1, "dispatch_error1")
                        .unwrap();
                    let error_val1 = self
                        .builder
                        .build_call(
                            str_fn,
                            &[error_str1.as_pointer_value().into()],
                            "error_val1",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // Create vector with error message and type name
                    let vec_empty = self
                        .builder
                        .build_call(vec_empty_fn, &[], "error_vec_empty")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    let vec_one = self
                        .builder
                        .build_call(
                            vec_conj_fn,
                            &[vec_empty.into(), error_val1.into()],
                            "error_vec_one",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    let vec_val = self
                        .builder
                        .build_call(
                            vec_conj_fn,
                            &[vec_one.into(), type_name_val.into()],
                            "error_vec",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    self.builder
                        .build_call(println_fn, &[vec_val.into()], "print_error")
                        .unwrap();

                    // Return nil for error case
                    let nil_fn = self
                        .module
                        .get_function("clorus_value_nil")
                        .ok_or("clorus_value_nil not declared")?;
                    let error_result = self
                        .builder
                        .build_call(nil_fn, &[], "error_nil")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    self.builder
                        .build_unconditional_branch(continue_block)
                        .unwrap();

                    // Continue block: merge results
                    self.builder.position_at_end(continue_block);
                    let phi = self.builder.build_phi(i8_ptr_type, "dispatch_phi").unwrap();
                    phi.add_incoming(&[
                        (&result_val, found_block),
                        (&error_result, not_found_block),
                    ]);

                    return Ok(phi.as_basic_value().into_pointer_value());
                }

                // Handle arithmetic operators (can come from macro expansion)
                match func.as_str() {
                    "+" => return self.compile_add(args),
                    "-" => return self.compile_sub(args),
                    "*" => return self.compile_mul(args),
                    "/" => return self.compile_div(args),
                    "mod" => return self.compile_mod(args),
                    "<" => return self.compile_lt(args),
                    ">" => return self.compile_gt(args),
                    "<=" => return self.compile_lte(args),
                    ">=" => return self.compile_gte(args),
                    "=" => return self.compile_eq(args),
                    _ => {}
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
                        // Generate mangled name: math/add -> clorus_math_add
                        let mangled_name = format!(
                            "clorus_{}_{}",
                            resolved_namespace.replace('.', "_").replace('-', "_"),
                            func_name.replace('-', "_")
                        );

                        if let Some(function) = self.functions.get(&mangled_name) {
                            // Found a Clorus function under this qualified name. Compile
                            // args, then pick the exact arity variant instead of always
                            // calling through `function` as-is: multi-arity functions
                            // register their LAST-declared arity clause under this base
                            // mangled_name (see compile_defn_multi_expr), which usually
                            // has a different fixed-param/rest-param shape than whatever
                            // arity this call site actually needs. Blindly calling
                            // through that mismatched signature silently reads
                            // garbage/uninitialized values for any parameter beyond what
                            // was actually passed, rather than erroring -- this mirrors
                            // the arity-variant selection and rest-vector shaping the
                            // unqualified call path below already does.
                            let function = function.clone();
                            let mut arg_values = Vec::new();
                            for arg in args {
                                arg_values.push(self.compile_expr(arg)?);
                            }

                            let arity_variant =
                                format!("{}_arity_{}", mangled_name, arg_values.len());
                            let (resolved_name, resolved_function) =
                                if let Some(f) = self.functions.get(&arity_variant) {
                                    (arity_variant, *f)
                                } else if let Some(variadic_name) = self
                                    .find_variadic_arity_variant(&mangled_name, arg_values.len())
                                {
                                    let f = *self.functions.get(&variadic_name).ok_or_else(|| {
                                        format!(
                                            "Undefined variadic function variant: {} for call {}",
                                            variadic_name, func
                                        )
                                    })?;
                                    (variadic_name, f)
                                } else {
                                    (mangled_name.clone(), function)
                                };

                            if let Some((fixed_params, has_rest)) =
                                self.function_signatures.get(&resolved_name).copied()
                            {
                                if has_rest {
                                    if arg_values.len() < fixed_params {
                                        return Err(format!(
                                            "Arity mismatch: function '{}' expects at least {} argument(s), got {}",
                                            resolved_name,
                                            fixed_params,
                                            arg_values.len()
                                        ));
                                    }

                                    let fixed_args: Vec<_> =
                                        arg_values.iter().take(fixed_params).cloned().collect();
                                    let rest_args: Vec<_> =
                                        arg_values.iter().skip(fixed_params).copied().collect();
                                    let rest_vec = self.build_rest_vector_from_values(&rest_args)?;

                                    arg_values.clear();
                                    for arg in fixed_args {
                                        arg_values.push(arg);
                                    }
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

                            // All Clorus functions take an environment parameter as the last argument
                            // For direct calls, pass NULL (no captured environment)
                            let i8_ptr_type =
                                self.context.i8_type().ptr_type(AddressSpace::default());
                            let null_env = i8_ptr_type.const_null();
                            arg_values.push(null_env);

                            let metadata_args: Vec<BasicMetadataValueEnum> =
                                arg_values.iter().map(|v| (*v).into()).collect();

                            let call_result = self
                                .builder
                                .build_call(resolved_function, &metadata_args, "call")
                                .unwrap();

                            return Ok(call_result
                                .try_as_basic_value()
                                .left()
                                .unwrap()
                                .into_pointer_value());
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
                            let i8_ptr_type = self
                                .context
                                .i8_type()
                                .ptr_type(inkwell::AddressSpace::default());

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
                                let mut arg_values: Vec<inkwell::values::BasicMetadataValueEnum> =
                                    Vec::new();
                                for arg in args {
                                    let val = self.compile_expr(arg)?;
                                    arg_values.push(val.into());
                                }

                                // Add NULL environment (no captured variables for .clip functions)
                                let null_env = i8_ptr_type.const_null();
                                arg_values.push(null_env.into());

                                let call_result = self
                                    .builder
                                    .build_call(function, &arg_values, "call")
                                    .unwrap();

                                return Ok(call_result
                                    .try_as_basic_value()
                                    .left()
                                    .unwrap()
                                    .into_pointer_value());
                            }
                        }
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
                    let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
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

                    // Compile arguments
                    let mut arg_values = Vec::new();
                    for arg in args {
                        arg_values.push(self.compile_expr(arg)?);
                    }

                    // Create array of argument pointers
                    let arg_count = arg_values.len();
                    let args_array_ptr = if arg_count > 0 {
                        let array_type = i8_ptr_type.array_type(arg_count as u32);
                        let array_alloca =
                            self.builder.build_alloca(array_type, "args_array").unwrap();

                        for (i, arg_val) in arg_values.iter().enumerate() {
                            let elem_ptr = unsafe {
                                self.builder
                                    .build_gep(
                                        array_type,
                                        array_alloca,
                                        &[
                                            self.context.i32_type().const_zero(),
                                            self.context.i32_type().const_int(i as u64, false),
                                        ],
                                        &format!("arg_{}_ptr", i),
                                    )
                                    .unwrap()
                            };
                            self.builder.build_store(elem_ptr, *arg_val).unwrap();
                        }

                        self.builder
                            .build_pointer_cast(
                                array_alloca,
                                i8_ptr_type.ptr_type(AddressSpace::default()),
                                "args_array_cast",
                            )
                            .unwrap()
                    } else {
                        i8_ptr_type.ptr_type(AddressSpace::default()).const_null()
                    };

                    // Call clorus_function_call
                    let function_call_fn = self
                        .module
                        .get_function("clorus_function_call")
                        .ok_or("clorus_function_call not declared")?;

                    let arg_count_val = self.context.i32_type().const_int(arg_count as u64, false);

                    let call_result = self
                        .builder
                        .build_call(
                            function_call_fn,
                            &[func_val.into(), args_array_ptr.into(), arg_count_val.into()],
                            "dynamic_call",
                        )
                        .unwrap();

                    return Ok(call_result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value());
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
                let current_ns_mangled = if self.namespace.current == "user" {
                    func.to_string()
                } else {
                    format!(
                        "clorus_{}_{}",
                        self.namespace.current.replace('.', "_").replace('-', "_"),
                        func.replace('-', "_")
                    )
                };
                let function_to_lookup = if self.functions.contains_key(&current_ns_mangled) {
                    current_ns_mangled
                } else if let Some(binding) = self.namespace.imports.get(func) {
                    // This is a referred symbol - create the mangled name
                    format!(
                        "clorus_{}_{}",
                        binding.namespace.replace('.', "_").replace('-', "_"),
                        binding.symbol.replace('-', "_")
                    )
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
                            if resolved_namespace == "user" {
                                var_name.to_string()
                            } else {
                                format!(
                                    "clorus_{}_{}",
                                    resolved_namespace.replace('.', "_").replace('-', "_"),
                                    var_name.replace('-', "_")
                                )
                            }
                        } else {
                            func.clone()
                        }
                    } else if self.namespace.current == "user" {
                        func.clone()
                    } else {
                        format!(
                            "clorus_{}_{}",
                            self.namespace.current.replace('.', "_").replace('-', "_"),
                            func.replace('-', "_")
                        )
                    };

                    if let Some(global_ptr) = self
                        .globals
                        .get(&resolved_name)
                        .map(|g| g.as_pointer_value())
                    {
                        let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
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

                        let mut arg_values = Vec::new();
                        for arg in args {
                            arg_values.push(self.compile_expr(arg)?);
                        }

                        let arg_count = arg_values.len();
                        let args_array_ptr = if arg_count > 0 {
                            let array_type = i8_ptr_type.array_type(arg_count as u32);
                            let array_alloca = self
                                .builder
                                .build_alloca(array_type, "global_args_array")
                                .unwrap();
                            for (i, arg_val) in arg_values.iter().enumerate() {
                                let elem_ptr = unsafe {
                                    self.builder
                                        .build_gep(
                                            array_type,
                                            array_alloca,
                                            &[
                                                self.context.i32_type().const_zero(),
                                                self.context.i32_type().const_int(i as u64, false),
                                            ],
                                            &format!("global_arg_{}_ptr", i),
                                        )
                                        .unwrap()
                                };
                                self.builder.build_store(elem_ptr, *arg_val).unwrap();
                            }
                            self.builder
                                .build_pointer_cast(
                                    array_alloca,
                                    i8_ptr_type.ptr_type(AddressSpace::default()),
                                    "global_args_array_cast",
                                )
                                .unwrap()
                        } else {
                            i8_ptr_type.ptr_type(AddressSpace::default()).const_null()
                        };

                        let function_call_fn = self
                            .module
                            .get_function("clorus_function_call")
                            .ok_or("clorus_function_call not declared")?;
                        let arg_count_val =
                            self.context.i32_type().const_int(arg_count as u64, false);
                        let call_result = self
                            .builder
                            .build_call(
                                function_call_fn,
                                &[func_val.into(), args_array_ptr.into(), arg_count_val.into()],
                                "global_dynamic_call",
                            )
                            .unwrap();
                        return Ok(call_result
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value());
                    }
                }

                // Look up the function (clone to avoid borrow issues)
                // Try the resolved name first, then fall back to simple name
                // For multi-arity functions, try to find the specific arity variant
                let function = {
                    // Compile arguments first to know the count
                    let mut arg_values = Vec::new();
                    for arg in args {
                        arg_values.push(self.compile_expr(arg)?);
                    }

                    // Try to find multi-arity variant: function_arity_N
                    let arity_variant =
                        format!("{}_arity_{}", function_to_lookup, arg_values.len());
                    let fallback_arity_variant = format!("{}_arity_{}", func, arg_values.len());

                    if let Some(f) = self.functions.get(&arity_variant) {
                        // Found multi-arity variant
                        (arity_variant, f.clone(), arg_values)
                    } else if let Some(f) = self.functions.get(&fallback_arity_variant) {
                        // Found multi-arity variant via bare fallback name
                        (fallback_arity_variant, f.clone(), arg_values)
                    } else if let Some(variadic_name) =
                        self.find_variadic_arity_variant(&function_to_lookup, arg_values.len())
                    {
                        if let Some(f) = self.functions.get(&variadic_name) {
                            let f = f.clone();
                            (variadic_name, f, arg_values)
                        } else {
                            return Err(format!(
                                "Undefined variadic function variant: {} for call {}",
                                variadic_name, func
                            ));
                        }
                    } else if let Some(variadic_name) =
                        self.find_variadic_arity_variant(func, arg_values.len())
                    {
                        if let Some(f) = self.functions.get(&variadic_name) {
                            let f = f.clone();
                            (variadic_name, f, arg_values)
                        } else {
                            return Err(format!(
                                "Undefined variadic function variant: {} for call {}",
                                variadic_name, func
                            ));
                        }
                    } else {
                        // If there are generated arity variants for this symbol, do not fall
                        // back to a base-name function body when no matching arity exists.
                        // That fallback can select an incompatible function signature.
                        if self.has_any_arity_variants(&function_to_lookup)
                            || (function_to_lookup != *func && self.has_any_arity_variants(func))
                        {
                            return Err(format!(
                                "Arity mismatch: function '{}' has no {}-arity variant",
                                func,
                                arg_values.len()
                            ));
                        }

                        // Try regular function lookup. Keep the exact key that found it
                        // (function_to_lookup or func) -- see the comment below on why
                        // function.get_name() cannot be used as a function_signatures key.
                        let (resolved_name, f) = self
                            .functions
                            .get_key_value(&function_to_lookup)
                            .or_else(|| self.functions.get_key_value(func))
                            .ok_or_else(|| {
                                format!(
                                    "Undefined function: {} (tried {} and multi-arity variants)",
                                    func, function_to_lookup
                                )
                            })?;
                        (resolved_name.clone(), f.clone(), arg_values)
                    }
                };

                let (resolved_name, function, mut arg_values) = function;

                // Shape direct-call args for variadic functions:
                // fixed args + collected rest vector + env
                //
                // IMPORTANT: the signature lookup below must use the resolved lookup key
                // above, not function.get_name(). If this call's callee name collides with
                // an LLVM global already defined earlier in this module (e.g. a user
                // redefining a name the auto-loaded stdlib already used for its own
                // top-level function), LLVM silently renames the new global to keep names
                // unique within the module (e.g. "identity" -> "identity.1").
                // function.get_name() would then return that renamed symbol, which was
                // never inserted into function_signatures (that map is always keyed by the
                // Rust-level mangled name), so the lookup would silently miss, fall through
                // with no rest-arg wrapping, and pass a raw scalar straight into the
                // callee's rest-vector slot instead of a collected vector.
                if let Some((fixed_params, has_rest)) =
                    self.function_signatures.get(&resolved_name).copied()
                {
                    if has_rest {
                        if arg_values.len() < fixed_params {
                            return Err(format!(
                                "Arity mismatch: function '{}' expects at least {} argument(s), got {}",
                                resolved_name,
                                fixed_params,
                                arg_values.len()
                            ));
                        }

                        let fixed_args: Vec<_> =
                            arg_values.iter().take(fixed_params).cloned().collect();
                        let rest_args: Vec<_> =
                            arg_values.iter().skip(fixed_params).copied().collect();
                        let rest_vec = self.build_rest_vector_from_values(&rest_args)?;

                        arg_values.clear();
                        for arg in fixed_args {
                            arg_values.push(arg);
                        }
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

                // All Clorus functions take an environment parameter as the last argument
                // For direct calls, pass NULL (no captured environment)
                let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let null_env = i8_ptr_type.const_null();
                arg_values.push(null_env);

                let metadata_args: Vec<BasicMetadataValueEnum> =
                    arg_values.iter().map(|v| (*v).into()).collect();

                // Build call (function now returns Value*)
                let call_result = self
                    .builder
                    .build_call(function, &metadata_args, "call")
                    .unwrap();

                Ok(call_result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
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

                // Build then block
                self.builder.position_at_end(then_bb);
                let then_val = self.compile_expr(then_branch)?;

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

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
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

                // Process requires - update namespace context
                for req_spec in requires {
                    if let Some(ref alias) = req_spec.alias {
                        self.namespace
                            .register_alias(alias.clone(), req_spec.module.clone())?;
                    }
                    // Import specific symbols
                    for symbol in &req_spec.refer {
                        self.namespace.register_import(
                            symbol.clone(),
                            req_spec.module.clone(),
                            symbol.clone(),
                        )?;
                    }
                    for (source_symbol, local_symbol) in &req_spec.rename {
                        self.namespace.register_import(
                            local_symbol.clone(),
                            req_spec.module.clone(),
                            source_symbol.clone(),
                        )?;
                    }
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

                // Return nil
                Ok(self.box_number(self.context.f64_type().const_float(0.0)))
            }

            Expr::Require { specs } => {
                // Process all require specs
                for req_spec in specs {
                    if let Some(ref alias) = req_spec.alias {
                        self.namespace
                            .register_alias(alias.clone(), req_spec.module.clone())?;
                    }
                    // Import specific symbols
                    for symbol in &req_spec.refer {
                        self.namespace.register_import(
                            symbol.clone(),
                            req_spec.module.clone(),
                            symbol.clone(),
                        )?;
                    }
                    for (source_symbol, local_symbol) in &req_spec.rename {
                        self.namespace.register_import(
                            local_symbol.clone(),
                            req_spec.module.clone(),
                            source_symbol.clone(),
                        )?;
                    }
                }

                // Return nil
                Ok(self.box_number(self.context.f64_type().const_float(0.0)))
            }

            Expr::Declare { names } => {
                // Forward declare functions for mutual recursion
                // This allows functions to reference each other before they're defined
                for name in names {
                    // Add to forward declarations set
                    self.forward_declarations.insert(name.clone());

                    // Compute namespace-mangled name (same logic as in Defn)
                    let mangled_name = if self.namespace.current == "user" {
                        name.clone()
                    } else {
                        format!(
                            "clorus_{}_{}",
                            self.namespace.current.replace('.', "_").replace('-', "_"),
                            name.replace('-', "_")
                        )
                    };

                    // Create an LLVM function declaration (prototype) with variadic args
                    // We use variadic because we don't know the arity yet
                    // The actual implementation will replace this when defn is compiled
                    let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let fn_type = value_ptr_type.fn_type(&[], true); // variadic

                    // Add or get the function (don't error if it exists)
                    if self.module.get_function(&mangled_name).is_none() {
                        let func = self.module.add_function(&mangled_name, fn_type, None);
                        // IMPORTANT: Use mangled name as key (same as Defn does)
                        self.functions.insert(mangled_name.clone(), func);
                    }
                }

                // Return nil (declare is compile-time only, produces no runtime value)
                Ok(self.box_number(self.context.f64_type().const_float(0.0)))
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

                // use statements don't return a meaningful value, return boxed 0
                Ok(self.box_number(self.context.f64_type().const_float(0.0)))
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
                    match op.as_str() {
                        "+" => self.compile_add(&list[1..]),
                        "-" => self.compile_sub(&list[1..]),
                        "*" => self.compile_mul(&list[1..]),
                        "/" => self.compile_div(&list[1..]),
                        "<" => self.compile_lt(&list[1..]),
                        ">" => self.compile_gt(&list[1..]),
                        "=" => self.compile_eq(&list[1..]),
                        _ => Err(format!("Unknown operator: {}", op)),
                    }
                } else {
                    let function_value = self.compile_expr(&list[0])?;
                    self.compile_function_value_call(
                        function_value,
                        &list[1..],
                        "expression_function_call",
                    )
                }
            }

            Expr::List(_) => Err("Empty list cannot be compiled".to_string()),

            _ => Err(format!("Cannot compile expression: {:?}", expr)),
        }
    }

    pub fn get_module(&self) -> &Module<'ctx> {
        &self.module
    }

    pub fn get_builder(&self) -> &Builder<'ctx> {
        &self.builder
    }

    pub fn get_functions(&self) -> &HashMap<String, FunctionValue<'ctx>> {
        &self.functions
    }

    pub fn add_function(&mut self, name: String, function: FunctionValue<'ctx>) {
        self.functions.insert(name, function);
    }

    /// Add a forward declaration for a function (for mutual recursion)
    /// This is a compile-time directive that doesn't produce any runtime code
    pub fn add_forward_declaration(&mut self, name: &str) {
        // Add to forward declarations set
        self.forward_declarations.insert(name.to_string());

        // Compute namespace-mangled name (same logic as in Defn)
        let mangled_name = if self.namespace.current == "user" {
            name.to_string()
        } else {
            format!(
                "clorus_{}_{}",
                self.namespace.current.replace('.', "_"),
                name.replace('-', "_")
            )
        };

        // Create an LLVM function declaration (prototype) with variadic args
        // We use variadic because we don't know the arity yet
        // The actual implementation will replace this when defn is compiled
        let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
        let fn_type = value_ptr_type.fn_type(&[], true); // variadic

        // Add or get the function (don't error if it exists)
        if self.module.get_function(&mangled_name).is_none() {
            let func = self.module.add_function(&mangled_name, fn_type, None);
            self.functions.insert(mangled_name, func);
        }
    }
}
