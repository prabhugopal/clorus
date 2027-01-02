mod arithmetic;
mod arity;
mod bodies;
mod bounds;
mod calls;
mod checkpoint;
mod snapshot;
pub use snapshot::Snapshot;
pub use checkpoint::Checkpoint;
/// LLVM Code Generation for Clorus
mod closures;
mod core_calls;
mod declarations;
mod functions;
mod go_plan;
mod last_use;
mod go_machine;
mod patterns;
mod primitives;
mod quotes;
mod records;
mod inlining;
mod rust_bridge;
pub use rust_bridge::{ClosureReturn, Returned, RustBridgeHook, RustCall, RustCallError, CALLABLE_KIND, COLLECTED_KIND, RETURNED_KIND, RETURNING_MARK};
mod symbols;
#[cfg(test)]
mod tests;

use clorus_syntax::pos::Pos;
use clorus_syntax::{Expr, Pattern};
use primitives::{Local, Prim, Ty, Want};
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{
    BasicMetadataValueEnum, BasicValue, BasicValueEnum, FloatValue, FunctionValue, GlobalValue, PhiValue, PointerValue,
};
use inkwell::AddressSpace;
use inkwell::IntPredicate;
use std::collections::{HashMap, HashSet};

// Import namespace context
use crate::namespace_context::NamespaceContext;
use symbols::Symbols;

/// A recur target: the innermost `loop`, or the function body (see
/// `bodies.rs`).
#[derive(Clone)]
struct LoopContext<'ctx> {
    /// Where `recur` jumps.
    loop_start: BasicBlock<'ctx>,
    /// One phi per binding, carrying its current value: the loop's
    /// bindings, or the function's parameters (its rest seq last).
    phi_nodes: Vec<PhiValue<'ctx>>,
    /// The native type of each binding unboxed, None for an object.
    prims: Vec<Option<Prim>>,
    /// How many `owned_locals` were bound outside the target: `recur`
    /// releases the ones after them.
    owned_depth: usize,
    /// `recur_barriers` at the target: `recur` may not cross another.
    barrier_depth: usize,
    /// `temporaries` at the target: more means `recur` is in an argument.
    temporaries: usize,
    /// Set when some `recur` jumps here.
    recurred: std::rc::Rc<std::cell::Cell<bool>>,
    /// A function's parameter names, when the target is a function. A
    /// loop's unboxed locals are found from every `recur`; a function's
    /// come from its hints, so a `recur` must pass each its own type.
    function_params: Option<Vec<String>>,
    /// A loop's object bindings' slots, which `recur` releases (a last read
    /// may have moved one out, clearing it); None to release the phis'
    /// values, as a function's parameters are.
    slots: Option<Vec<PointerValue<'ctx>>>,
    /// Per binding, for one kept as a record's fields (see
    /// `CodeGen::loop_record`): its record type, its fields' index in
    /// `virtual_fields`, and the slots a `recur`'s new fields wait in until
    /// every argument is computed.
    virtuals: Vec<Option<(usize, usize, Vec<PointerValue<'ctx>>)>>,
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
    /// The locals in scope, by name: each one's slot and, when unboxed, its
    /// native type (see `primitives`).
    variables: HashMap<String, Local<'ctx>>,
    /// Global variables defined with (def ...)
    globals: Symbols<GlobalValue<'ctx>>,
    /// Function table mapping function names to their LLVM functions
    functions: Symbols<FunctionValue<'ctx>>,
    /// The owned entry of each defined arity that has one, by the arity's
    /// registered name (see `compile_owned_entry`).
    owned_entries: Symbols<FunctionValue<'ctx>>,
    /// Function signature metadata for direct-call argument shaping
    /// Maps function name -> (fixed_param_count, has_rest_param)
    function_signatures: HashMap<String, (usize, bool)>,
    /// The raw entries of hinted functions, by the registered name of the
    /// function (or arity) they belong to.
    raw_signatures: HashMap<String, primitives::RawSignature>,
    /// The values of `^:const` vars, by mangled name, where they are known
    /// when compiling (see `CodeGen::constant`): as in Clojure, a reference
    /// to one is compiled as its value.
    constants: HashMap<String, Expr>,
    /// The records and types compiled in this session, and their ids by
    /// the mangled names of their vars and constructors (see `records`).
    record_types: Vec<records::RecordType>,
    record_names: HashMap<String, usize>,
    /// The same ids, by the mangled names of the vars holding their
    /// prototypes.
    record_prototypes: HashMap<String, usize>,
    /// The fields' slots of each virtual record compiled (see `records`),
    /// in the order they were made; a local's `fields` indexes it.
    virtual_fields: Vec<Vec<PointerValue<'ctx>>>,
    /// The functions that build records and can be inlined (see
    /// `inlining`), by their vars' mangled names.
    record_fns: HashMap<String, inlining::RecordFn>,
    /// The value slots of virtual records (see `records`): null unless
    /// something built the record, so released only when not null.
    unbuilt_slots: std::collections::HashSet<PointerValue<'ctx>>,
    /// The virtual records (by their index in `virtual_fields`) whose
    /// value's slot may hold a value their fields are not: a loop's, which
    /// a `recur` may pass any value. Their field reads read it first.
    checked_virtuals: std::collections::HashSet<usize>,
    /// The `aget`/`aset` calls (by their arguments' address) compiled
    /// without a bounds check: those of a loop copy whose ranges were
    /// checked before it ran (see `bounds`).
    unchecked_accesses: std::collections::HashSet<usize>,
    /// Uniform call-frame adapters for compiler-generated functions.
    /// Direct calls keep using `functions`; values passed through locals or
    /// higher-order APIs use these adapters instead.
    function_call_frames: Symbols<FunctionValue<'ctx>>,
    /// Rust FFI libraries available for use
    /// Every adapter into Rust the program calls, by symbol (see rust_bridge).
    rust_calls: std::collections::BTreeMap<String, RustCall>,
    /// The adapters called since the bridge hook last ran.
    rust_calls_new: Vec<RustCall>,
    /// Where each adapter is first called (`file:line:column`), for its errors.
    rust_call_sites: HashMap<String, (String, Pos)>,
    /// The adapter each Rust call compiled in this top-level form calls,
    /// by its node (see `rust_bridge::call_node`): what a closure returning
    /// that call's value returns is the call as it was compiled, never one
    /// derived again from its form (see `RustCall::returning`).
    rust_calls_by_node: HashMap<usize, String>,
    /// The adapters of the Rust calls whose values locals are bound to, by
    /// `Known::Returned`'s place.
    returned_calls: Vec<String>,
    /// The adapters of the reifies of the program's types implementing
    /// Rust traits, by the type's name (`Hello`): what a closure returning
    /// such a value returns (see `RustCall::returning`).
    rust_trait_types: HashMap<String, Vec<String>>,
    /// Builds called adapters into the bridge; set by the host.
    rust_bridge: Option<RustBridgeHook<'ctx>>,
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
    /// The reads of owned locals in the scopes being compiled that are
    /// their last, which move the local's reference (see `last_use`).
    last_uses: last_use::LastUses<'ctx>,
    /// How many forms that `recur` may not cross (`try`, `binding`,
    /// `dosync`) enclose the code being compiled, in this function.
    recur_barriers: usize,
    /// The position of the innermost call being compiled that has one.
    position: Pos,
    /// Where the top-level form being compiled starts (see
    /// `set_form_position`).
    form_position: Pos,
    /// The function being compiled, as an exception's trace names it
    /// (`user/parse`, `user/parse/fn`); empty at the top level of a file.
    frame: String,
    /// The source file of the forms being compiled, as errors show it.
    source_file: String,
    /// The boxed math calls `:warn-on-boxed` reported: file, line, column
    /// and the call.
    boxed_math_reported: std::collections::HashSet<(String, u32, u32, String)>,
    /// For the loop compiled next, its `^:simd` mark: whether it may also
    /// regroup (see `clorus_syntax::ast::SIMD_LOOP`).
    simd_next: Option<bool>,
    /// How many `:reassoc` loops' bodies are being compiled: their
    /// floating-point `+ - *` are marked `reassoc`.
    reassoc_depth: usize,
    /// Whether warnings (`:warn-on-boxed`'s) are printed: not when forms
    /// already loaded, and reported then, are compiled again (`build`).
    reports_warnings: bool,
    /// The exception a `throw` just made, until it is raised: a thrown
    /// exception keeps the trace it has (see `clorus_trace`).
    thrown: Option<PointerValue<'ctx>>,
    /// Where the current form's first compile error is (see `ErrorPlace`).
    error_place: Option<ErrorPlace>,
    /// What an error being raised is about, before a position is found for
    /// it on the way out (see `ErrorPlace`).
    error_subject: Option<ErrorSubject>,
    /// Owned argument values awaiting the call that borrows them, innermost
    /// last (see `compile_argument`).
    temporaries: Vec<PointerValue<'ctx>>,
    /// Forward declared functions (from declare form) - allows mutual recursion
    forward_declarations: HashSet<String>,
    /// Innermost-last stack of exception targets (see `raise_if_exception`).
    exception_handlers: Vec<ExceptionTarget<'ctx>>,
    /// Per-function exit that returns a raised exception to the caller.
    function_exception_exits: HashMap<FunctionValue<'ctx>, ExceptionTarget<'ctx>>,
    /// Lazy global init function for top-level defs in REPL/JIT
    global_init_fn: Option<FunctionValue<'ctx>>,
    global_init_block: Option<BasicBlock<'ctx>>,
    /// Symbols defined in modules already finished by `take_module`. A
    /// redefinition gets a fresh symbol, so it doesn't clash at link time
    /// with the earlier definition, which code compiled before it keeps
    /// calling (as LLVM renames a duplicate within one module).
    finished_symbols: HashSet<String>,
    /// Declarations restored from a snapshot (see `Snapshot`): what the
    /// tables' functions and globals point to, as an earlier module that
    /// defined them would be. Never given to the JIT.
    interfaces: Vec<Module<'ctx>>,
}


/// What a direct call of a function name with some number of arguments
/// compiles to.
enum StaticTarget<'ctx> {
    /// The compiled function (registered under the name) for that many.
    Found(String, FunctionValue<'ctx>),
    /// The function has no arity for that many: the call raises.
    WrongArity,
    /// No compiled function has the name.
    Missing,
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

    /// Name what is generated from here on (closures, go blocks) with
    /// `prefix` instead; returns the prefix it replaces. A session names
    /// what the standard library generates the same in every project, so
    /// its machine code is cached once for all of them.
    pub fn set_generated_symbol_prefix(&mut self, prefix: &str) -> String {
        std::mem::replace(&mut self.generated_symbol_prefix, Self::sanitize_symbol_fragment(prefix))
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
            owned_entries: Symbols::default(),
            function_signatures: HashMap::new(),
            raw_signatures: HashMap::new(),
            constants: HashMap::new(),
            record_types: Vec::new(),
            record_names: HashMap::new(),
            record_prototypes: HashMap::new(),
            virtual_fields: Vec::new(),
            record_fns: HashMap::new(),
            unbuilt_slots: std::collections::HashSet::new(),
            checked_virtuals: std::collections::HashSet::new(),
            unchecked_accesses: std::collections::HashSet::new(),
            function_call_frames: Symbols::default(),
            rust_calls: Default::default(),
            rust_calls_new: Vec::new(),
            rust_call_sites: HashMap::new(),
            rust_calls_by_node: HashMap::new(),
            returned_calls: Vec::new(),
            rust_trait_types: HashMap::new(),
            rust_bridge: None,
            namespace: NamespaceContext::default_namespace(),
            generated_symbol_prefix: Self::sanitize_symbol_fragment(module_name),
            lambda_counter: 0,
            loop_context: None,
            owned_locals: Vec::new(),
            last_uses: Default::default(),
            recur_barriers: 0,
            position: Pos::NONE,
            form_position: Pos::NONE,
            frame: String::new(),
            source_file: String::new(),
            boxed_math_reported: Default::default(),
            reports_warnings: true,
            simd_next: None,
            reassoc_depth: 0,
            thrown: None,
            error_place: None,
            error_subject: None,
            temporaries: Vec::new(),
            forward_declarations: HashSet::new(),
            exception_handlers: Vec::new(),
            function_exception_exits: HashMap::new(),
            global_init_fn: None,
            global_init_block: None,
            finished_symbols: HashSet::new(),
            interfaces: Vec::new(),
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
            // Each module has its own, called from nowhere else: internal,
            // so modules linked together do not collide.
            let func = self
                .module
                .add_function("__clorus_global_init", fn_type, Some(inkwell::module::Linkage::Internal));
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
    /// The global a symbol names, as Clojure resolves a symbol to a var:
    /// `alias/x` and `ns/x` in that namespace; an unqualified name as
    /// referred (`:refer`, `:rename`), else the current namespace's, else
    /// clojure.core's, which every namespace refers.
    fn global_name(&self, name: &str) -> String {
        if Self::is_qualified_name(name) {
            return match name.split_once('/') {
                Some((namespace_or_alias, var_name)) => {
                    let namespace =
                        self.namespace.aliases.get(namespace_or_alias).map_or(namespace_or_alias, |s| s.as_str());
                    Self::mangle_symbol(namespace, var_name)
                }
                None => name.to_string(),
            };
        }
        if let Some(binding) = self.namespace.imports.get(name) {
            return Self::qualified_symbol(&binding.namespace, &binding.symbol);
        }
        let own = Self::mangle_symbol(&self.namespace.current, name);
        let core = Self::mangle_symbol(Self::CORE_NAMESPACE, name);
        if !self.globals.contains_key(&own) && self.globals.contains_key(&core) {
            core
        } else {
            own
        }
    }

    /// The compiled function a call of `name` with `arg_count` arguments
    /// runs: the arity for that many, else the variadic one.
    fn resolve_static_function(&self, name: &str, arg_count: usize) -> Result<StaticTarget<'ctx>, String> {
        let fixed = format!("{}_arity_{}", name, arg_count);
        if let Some(f) = self.functions.get(&fixed, &self.module) {
            return Ok(StaticTarget::Found(fixed, f));
        }
        if let Some(variadic) = self.find_variadic_arity_variant(name, arg_count) {
            return match self.functions.get(&variadic, &self.module) {
                Some(f) => Ok(StaticTarget::Found(variadic, f)),
                None => Err(format!("Undefined variadic function variant: {variadic}")),
            };
        }
        if self.has_any_arity_variants(name) {
            return Ok(StaticTarget::WrongArity);
        }
        Ok(match self.functions.get(name, &self.module) {
            Some(f) => StaticTarget::Found(name.to_string(), f),
            None => StaticTarget::Missing,
        })
    }

    /// The compiled function a call `(func args)` of `argc` arguments
    /// reaches statically, as the call paths resolve it: the var's name and
    /// the registered name of the arity called. None for a local, a call
    /// through a value, or no matching arity.
    pub(super) fn static_callee(&self, func: &str, argc: usize) -> Option<(String, String)> {
        if self.variables.contains_key(func) {
            return None;
        }
        if let Some((namespace, name)) = func.split_once('/').filter(|(_, name)| !name.contains('/')) {
            let namespace = self.namespace.aliases.get(namespace).map(String::as_str).unwrap_or(namespace);
            if namespace == Self::CORE_NAMESPACE && self.is_core_function(name) {
                return None;
            }
            let mangled = Self::mangle_symbol(namespace, name);
            if self.functions.contains_key(&mangled) {
                return match self.resolve_static_function(&mangled, argc).ok()? {
                    StaticTarget::Found(resolved, _) => Some((mangled, resolved)),
                    _ => None,
                };
            }
        }
        let own = Self::mangle_symbol(&self.namespace.current, func);
        let lookup = if self.functions.contains_key(&own) {
            own
        } else if let Some(binding) = self.namespace.imports.get(func) {
            Self::qualified_symbol(&binding.namespace, &binding.symbol)
        } else {
            own
        };
        let mut candidates = vec![lookup.clone()];
        if lookup != func {
            candidates.push(func.to_string());
        }
        for candidate in candidates {
            match self.resolve_static_function(&candidate, argc).ok()? {
                StaticTarget::Missing => continue,
                StaticTarget::Found(resolved, _) => return Some((candidate, resolved)),
                StaticTarget::WrongArity => return None,
            }
        }
        None
    }

    /// A call of the var `var_name` (written `symbol`) with the arguments
    /// pending since `mark`, which the function has no arity for: the
    /// arguments are evaluated, as Clojure's are, and the call raises
    /// "Wrong number of args".
    fn compile_arity_error(&mut self, mark: usize, var_name: &str, symbol: &str, arg_count: usize) -> Result<PointerValue<'ctx>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let var = match self.globals.get(var_name, &self.module) {
            Some(global) => self.builder.build_load(ptr, global.as_pointer_value(), "var").map_err(|e| e.to_string())?.into_pointer_value(),
            None => ptr.const_null(),
        };
        let name = self.builder.build_global_string_ptr(symbol, "fn_name").map_err(|e| e.to_string())?;
        let error = self.module.get_function("clorus_arity_error").ok_or("clorus_arity_error not declared")?;
        let count = self.context.i32_type().const_int(arg_count as u64, false);
        let result = self
            .builder
            .build_call(error, &[var.into(), name.as_pointer_value().into(), count.into()], "arity_error")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .left()
            .ok_or("clorus_arity_error returns no value")?
            .into_pointer_value();
        self.release_arguments(mark)?;
        Ok(result)
    }

    /// A direct call of the compiled function `function` (registered as
    /// `resolved_name`, the function of the var `var_name`) with
    /// `arg_values`, the arguments pending since `mark`: a variadic
    /// function gets its extra arguments as one rest seq, and every
    /// function a null environment. Once the var's root has been replaced
    /// the call goes through the var instead (see `track_direct_calls`).
    /// The arguments are released once the call returns. With `owned`,
    /// the arity's owned entry, the first argument is owned and the call
    /// takes it, through the var as well.
    fn compile_static_call(
        &mut self,
        mark: usize,
        var_name: &str,
        resolved_name: &str,
        function: FunctionValue<'ctx>,
        mut arg_values: Vec<PointerValue<'ctx>>,
        owned: Option<FunctionValue<'ctx>>,
    ) -> Result<PointerValue<'ctx>, String> {
        let function = owned.unwrap_or(function);
        let given = arg_values.clone();
        // The signature is keyed by the registered name, never by
        // `function.get_name()`: LLVM renames a global that collides with
        // one already in the module, and that name was never registered.
        if let Some((fixed_params, has_rest)) = self.function_signatures.get(resolved_name).copied() {
            if has_rest {
                if arg_values.len() < fixed_params {
                    return self.compile_arity_error(mark, var_name, var_name, arg_values.len());
                }
                let rest_vec = self.build_rest_args(&arg_values[fixed_params..])?;
                self.hold_temporary(rest_vec);
                arg_values.truncate(fixed_params);
                arg_values.push(rest_vec);
            } else if arg_values.len() != fixed_params {
                return self.compile_arity_error(mark, var_name, var_name, arg_values.len());
            }
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        arg_values.push(ptr.const_null());
        let call_args: Vec<BasicMetadataValueEnum> = arg_values.iter().map(|v| (*v).into()).collect();
        let flag = self.globals.get(&Self::direct_flag_name(var_name), &self.module);
        let var = self.globals.get(var_name, &self.module);
        let (Some(flag), Some(var)) = (flag, var) else {
            let result = self.direct_call(function, &call_args)?;
            self.release_arguments(mark)?;
            return Ok(result);
        };

        let current = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("call outside a function")?;
        let direct_bb = self.context.append_basic_block(current, "call_direct");
        let through_var_bb = self.context.append_basic_block(current, "call_through_var");
        let merge_bb = self.context.append_basic_block(current, "call_merge");
        let flag_value = self.builder.build_load(ptr, flag.as_pointer_value(), "direct_flag").map_err(|e| e.to_string())?;
        if let Some(load) = flag_value.into_pointer_value().as_instruction() {
            load.set_alignment(8).map_err(|e| e.to_string())?;
            load.set_atomic_ordering(inkwell::AtomicOrdering::Monotonic).map_err(|e| e.to_string())?;
        }
        let is_direct = self.builder.build_is_null(flag_value.into_pointer_value(), "is_direct").map_err(|e| e.to_string())?;
        self.builder.build_conditional_branch(is_direct, direct_bb, through_var_bb).map_err(|e| e.to_string())?;

        self.builder.position_at_end(direct_bb);
        let direct = self.direct_call(function, &call_args)?;
        let direct_end = self.builder.get_insert_block().ok_or("no block")?;
        self.builder.build_unconditional_branch(merge_bb).map_err(|e| e.to_string())?;

        self.builder.position_at_end(through_var_bb);
        let var_value = self.builder.build_load(ptr, var.as_pointer_value(), "var").map_err(|e| e.to_string())?;
        let caller = if owned.is_some() { "clorus_function_call_owning_first" } else { "clorus_function_call" };
        let call_through = self.call_value_with(caller, var_value.into_pointer_value(), &given, "call_var")?;
        let through_end = self.builder.get_insert_block().ok_or("no block")?;
        self.builder.build_unconditional_branch(merge_bb).map_err(|e| e.to_string())?;

        self.builder.position_at_end(merge_bb);
        let result = self.builder.build_phi(ptr, "call_result").map_err(|e| e.to_string())?;
        result.add_incoming(&[(&direct, direct_end), (&call_through, through_end)]);
        self.release_arguments(mark)?;
        Ok(result.as_basic_value().into_pointer_value())
    }

    /// `(func args)` at a last read of its first argument (see `last_use`),
    /// calling a defined arity with an owned entry: the reference moves to
    /// the call, which may change the value in place. The other arguments
    /// do not read the local, so they are computed first: a raise among
    /// them leaves the reference in the local, which releases it. None for
    /// any other call, which the caller compiles as usual.
    fn compile_owned_static_call(&mut self, func: &str, args: &[Expr]) -> Result<Option<PointerValue<'ctx>>, String> {
        let Some(first) = args.first() else { return Ok(None) };
        if !self.can_take_last_use(first) {
            return Ok(None);
        }
        let Some((var_name, resolved, owned)) = self.owned_static_callee(func, args.len()) else { return Ok(None) };
        let Some(function) = self.functions.get(&resolved, &self.module) else { return Ok(None) };
        let mark = self.temporaries.len();
        let rest = self.compile_arguments(&args[1..])?;
        let (first, owned) = match self.take_last_use(first) {
            Some(moved) => (moved, Some(owned)),
            None => (self.compile_argument(first)?, None),
        };
        let arg_values = std::iter::once(first).chain(rest).collect();
        self.compile_static_call(mark, &var_name, &resolved, function, arg_values, owned).map(Some)
    }

    /// `function` called with `call_args`, its result.
    fn direct_call(
        &mut self,
        function: FunctionValue<'ctx>,
        call_args: &[BasicMetadataValueEnum<'ctx>],
    ) -> Result<PointerValue<'ctx>, String> {
        Ok(self
            .builder
            .build_call(function, call_args, "call")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .left()
            .ok_or("a compiled function returns no value")?
            .into_pointer_value())
    }

    /// The namespace the startup stdlib (core.clrs) is compiled into, the
    /// root namespace: its definitions have bare symbols, and every other
    /// namespace refers them.
    pub(super) const CORE_NAMESPACE: &'static str = "clojure.core";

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
        ("__clorus_protocol_implement", "clorus_protocol_implement", 3),
        ("__clorus_rust_datafy", "clorus_rust_datafy", 1),
        ("__clorus_protocol_invoke", "clorus_protocol_invoke", 2),
        ("__clorus_protocol_invoke1", "clorus_protocol_invoke1", 2),
        ("__clorus_protocol_invoke2", "clorus_protocol_invoke2", 3),
        ("__clorus_protocol_invoke3", "clorus_protocol_invoke3", 4),
        ("__clorus_protocol_invoke4", "clorus_protocol_invoke4", 5),
        ("__clorus_protocol_by_metadata", "clorus_protocol_by_metadata", 2),
        ("__clorus_protocol_satisfies", "clorus_protocol_satisfies", 2),
        ("__clorus_protocol_extends", "clorus_protocol_extends", 2),
        // Types: class, instance?
        ("__clorus_type_name", "clorus_type_name", 1),
        ("__clorus_instance_of", "clorus_instance_of", 2),
        ("__clorus_is_fixed_integer", "clorus_is_fixed_integer", 1),
        ("__clorus_is_integer", "clorus_is_integer", 1),
        ("__clorus_define_type", "clorus_define_type", 7),
        ("__clorus_new_instance", "clorus_new_instance", 2),
        ("__clorus_field", "clorus_field", 2),
        // Atoms
        ("__clorus_compare_and_set", "clorus_compare_and_set", 3),
        ("__clorus_identical", "clorus_identical", 2),
        ("__clorus_ifn", "clorus_ifn", 1),
        ("__clorus_hash", "clorus_hash_value", 1),
        ("__clorus_nano_time", "clorus_nano_time", 0),
        ("__clorus_sleep", "clorus_sleep", 1),
        ("__clorus_math1", "clorus_math1", 2),
        ("__clorus_math2", "clorus_math2", 3),
        ("__clorus_character", "clorus_character", 2),
        ("__clorus_character_digit", "clorus_character_digit", 2),
        ("__clorus_character_for_digit", "clorus_character_for_digit", 2),
        ("__clorus_parse_integer", "clorus_parse_integer", 3),
        ("__clorus_integer_string", "clorus_integer_string", 4),
        ("__clorus_number_format", "clorus_number_format", 1),
        ("__clorus_getenv", "clorus_getenv", 1),
        ("__clorus_system_property", "clorus_system_property", 1),
        ("__clorus_exit", "clorus_exit", 1),
        ("__clorus_chan_new", "clorus_chan_new", 4),
        ("__clorus_chan_put", "clorus_chan_put", 2),
        ("__clorus_chan_take", "clorus_chan_take", 1),
        ("__clorus_chan_close", "clorus_chan_close", 1),
        ("__clorus_chan_poll", "clorus_chan_poll", 1),
        ("__clorus_chan_closed", "clorus_chan_closed", 1),
        ("__clorus_chan_alts_now", "clorus_chan_alts_now", 1),
        ("__clorus_timeout", "clorus_timeout", 1),
        ("__clorus_identity_hash_code", "clorus_identity_hash_code", 1),
        ("__clorus_current_time_millis", "clorus_current_time_millis", 0),
        ("__clorus_reset_meta", "clorus_reset_meta", 2),
        ("__clorus_var_q", "clorus_var_q", 1),
        ("__clorus_source_file", "clorus_source_file", 1),
        ("__clorus_ns_reset_meta", "clorus_ns_reset_meta", 2),
        ("__clorus_format", "clorus_format", 2),
        ("__clorus_to_long", "clorus_to_long", 1),
        ("__clorus_to_int", "clorus_to_int", 1),
        ("__clorus_to_short", "clorus_to_short", 1),
        ("__clorus_to_byte", "clorus_to_byte", 1),
        ("__clorus_to_char", "clorus_to_char", 1),
        ("__clorus_to_double", "clorus_to_double", 1),
        ("__clorus_unchecked_long", "clorus_unchecked_long", 1),
        ("__clorus_unchecked_narrow", "clorus_unchecked_narrow", 2),
        ("__clorus_unchecked_add", "clorus_unchecked_add", 2),
        ("__clorus_unchecked_subtract", "clorus_unchecked_subtract", 2),
        ("__clorus_unchecked_multiply", "clorus_unchecked_multiply", 2),
        ("__clorus_rand", "clorus_rand", 0),
        ("__clorus_read_uuid", "clorus_read_uuid", 1),
        ("__clorus_method_call", "clorus_method_call", 3),
        ("__clorus_print_default", "clorus_print_default", 2),
        // References: atoms, refs, agents, and what they share.
        ("__clorus_atom", "clorus_atom", 1),
        ("__clorus_ref", "clorus_ref", 1),
        ("__clorus_ref_set", "clorus_ref_set", 2),
        ("__clorus_alter", "clorus_alter", 3),
        ("__clorus_commute", "clorus_commute", 3),
        ("__clorus_ensure", "clorus_ensure", 1),
        ("__clorus_ref_history", "clorus_ref_history", 3),
        ("__clorus_ref_history_count", "clorus_ref_history_count", 1),
        ("__clorus_run_in_transaction", "clorus_run_in_transaction", 1),
        ("__clorus_in_transaction", "clorus_in_transaction", 0),
        ("__clorus_agent", "clorus_agent", 1),
        ("__clorus_send", "clorus_send", 4),
        ("__clorus_agent_error", "clorus_agent_error", 1),
        ("__clorus_restart_agent", "clorus_restart_agent", 3),
        ("__clorus_set_error_handler", "clorus_set_error_handler", 2),
        ("__clorus_error_handler", "clorus_error_handler", 1),
        ("__clorus_set_error_mode", "clorus_set_error_mode", 2),
        ("__clorus_error_mode", "clorus_error_mode", 1),
        ("__clorus_release_pending_sends", "clorus_release_pending_sends", 0),
        ("__clorus_add_watch", "clorus_add_watch", 3),
        ("__clorus_remove_watch", "clorus_remove_watch", 2),
        ("__clorus_set_validator", "clorus_set_validator", 2),
        ("__clorus_get_validator", "clorus_get_validator", 1),
        ("__clorus_locking", "clorus_locking", 2),
        // Classes, protocols and exceptions as values (core.clrs's class?,
        // supers, bases, extenders, ex-info, Throwable->map).
        ("__clorus_is_class", "clorus_is_class", 1),
        ("__clorus_class_supers", "clorus_class_supers", 1),
        ("__clorus_define_interface", "clorus_define_interface", 1),
        ("__clorus_class_bases", "clorus_class_bases", 1),
        ("__clorus_bigint", "clorus_bigint", 1),
        ("__clorus_rationalize", "clorus_rationalize", 1),
        ("__clorus_bigdec", "clorus_bigdec", 1),
        ("__clorus_decimal_of", "clorus_decimal_of", 2),
        ("__clorus_decimal_exact", "clorus_decimal_exact", 1),
        ("__clorus_rounding_mode", "clorus_rounding_mode", 1),
        ("__clorus_math_context", "clorus_math_context", 2),
        ("__clorus_numerator", "clorus_numerator", 1),
        ("__clorus_denominator", "clorus_denominator", 1),
        ("__clorus_add_promoting", "clorus_add_promoting", 2),
        ("__clorus_sub_promoting", "clorus_sub_promoting", 2),
        ("__clorus_mul_promoting", "clorus_mul_promoting", 2),
        ("__clorus_protocol_extenders", "clorus_protocol_extenders", 1),
        ("__clorus_is_exception_payload", "clorus_is_exception_payload", 1),
        ("__clorus_ex_info", "clorus_ex_info", 3),
        ("__clorus_new_exception", "clorus_new_exception", 3),
        ("__clorus_exception_trace", "clorus_exception_trace", 1),
        ("__clorus_agent_queue_count", "clorus_agent_queue_count", 1),
        ("__clorus_chan_offer", "clorus_chan_offer", 2),
        ("__clorus_available_processors", "clorus_available_processors", 0),
        ("__clorus_stdin_reader", "clorus_stdin_reader", 0),
        ("__clorus_string_reader", "clorus_string_reader", 1),
        ("__clorus_file_reader", "clorus_file_reader", 1),
        ("__clorus_reader_rest", "clorus_reader_rest", 1),
        ("__clorus_new_string_reader", "clorus_new_string_reader", 1),
        ("__clorus_new_buffered_reader", "clorus_new_buffered_reader", 1),
        ("__clorus_new_pushback_reader", "clorus_new_pushback_reader", 1),
        ("__clorus_slurp", "clorus_slurp", 1),
        ("__clorus_file_writer", "clorus_file_writer", 2),
        ("__clorus_read_from", "clorus_read_from", 3),
        ("__clorus_read_edn_from", "clorus_read_edn_from", 2),
        ("__clorus_file", "clorus_file", 1),
        ("__clorus_file_child", "clorus_file_child", 2),
        ("__clorus_file_path", "clorus_file_path", 1),
        ("__clorus_is_file", "clorus_is_file", 1),
        ("__clorus_print_dispatch_values", "clorus_print_dispatch_values", 2),
        ("__clorus_read_inst", "clorus_read_inst", 1),
        ("__clorus_random_uuid", "clorus_random_uuid", 0),
        ("__clorus_uuid_p", "clorus_uuid_p", 1),
        ("__clorus_inst_millis", "clorus_inst_millis", 1),
        ("__clorus_compare", "clorus_compare", 2),
        ("__clorus_sorted_map", "clorus_sorted_map", 1),
        ("__clorus_sorted_set", "clorus_sorted_set", 1),
        ("__clorus_seqable", "clorus_seqable", 1),
        ("__clorus_sorted_seq", "clorus_sorted_seq", 3),
        ("__clorus_sorted_compare", "clorus_sorted_compare", 3),
        ("__clorus_var_root", "clorus_var_root", 1),
        ("__clorus_map_entry", "clorus_map_entry", 2),
        ("__clorus_map_shared_namespace", "clorus_map_shared_namespace", 1),
        ("__clorus_reset", "clorus_reset", 2),
        ("__clorus_reset_vals", "clorus_reset_vals", 2),
        ("__clorus_swap", "clorus_swap", 3),
        ("__clorus_swap_vals", "clorus_swap_vals", 3),
        ("__clorus_transient", "clorus_transient", 1),
        ("__clorus_persistent", "clorus_persistent", 1),
        ("__clorus_conj_bang", "clorus_transient_conj", 2),
        ("__clorus_assoc_bang", "clorus_transient_assoc", 3),
        ("__clorus_dissoc_bang", "clorus_transient_dissoc", 2),
        ("__clorus_disj_bang", "clorus_transient_disj", 2),
        ("__clorus_pop_bang", "clorus_transient_pop", 1),
        ("__clorus_vector_pop", "clorus_vector_pop", 1),
        ("__clorus_sort", "clorus_sort", 2),
        ("__clorus_compare_with", "clorus_compare_with", 3),
        ("__clorus_map_entry_q", "clorus_map_entry_q", 1),
        ("__clorus_var_bind_root", "clorus_var_bind_root", 2),
        ("__clorus_alter_var_root", "clorus_alter_var_root", 2),
        ("__clorus_stdout_writer", "clorus_stdout_writer", 0),
        ("__clorus_stderr_writer", "clorus_stderr_writer", 0),
        ("__clorus_string_writer", "clorus_string_writer", 0),
        ("__clorus_string_builder", "clorus_string_builder", 1),
        ("__clorus_decode_bytes", "clorus_decode_bytes", 4),
        ("__clorus_parse_long", "clorus_parse_long", 1),
        ("__clorus_parse_boolean", "clorus_parse_boolean", 1),
        ("__clorus_read_string", "clorus_read_string", 2),
        ("__clorus_read_edn", "clorus_read_edn", 2),
        ("__clorus_eval", "clorus_eval", 1),
        ("__clorus_exception_report", "clorus_exception_report", 1),
        ("__clorus_load_string", "clorus_load_string", 1),
        ("__clorus_parse_double", "clorus_parse_double", 1),
        ("__clorus_class_name", "clorus_class_name", 1),
        ("__clorus_cast_error", "clorus_cast_error", 2),
        ("__clorus_error", "clorus_error", 2),
        ("__clorus_name", "clorus_name", 1),
        ("__clorus_namespace", "clorus_namespace", 1),
        ("__clorus_symbol_of", "clorus_symbol_of", 1),
        ("__clorus_symbol_in", "clorus_symbol_in", 2),
        ("__clorus_find_ns", "clorus_find_ns", 1),
        ("__clorus_create_ns", "clorus_create_ns", 1),
        ("__clorus_all_ns", "clorus_all_ns", 0),
        ("__clorus_ns_name", "clorus_ns_name", 1),
        ("__clorus_ns_map", "clorus_ns_map", 2),
        ("__clorus_ns_resolve", "clorus_ns_resolve", 2),
        ("__clorus_find_var", "clorus_find_var", 1),
        ("__clorus_set_ns", "clorus_set_ns", 1),
        ("__clorus_set_file", "clorus_set_file", 1),
        ("__clorus_ns_add_alias", "clorus_ns_add_alias", 3),
        ("__clorus_ns_add_refer", "clorus_ns_add_refer", 3),
        ("__clorus_ns_refer_all", "clorus_ns_refer_all", 2),
        ("__clorus_intern", "clorus_intern", 4),
        ("__clorus_var_bound", "clorus_var_bound", 1),
        ("__clorus_var_thread_bound", "clorus_var_thread_bound", 1),
        ("__clorus_var_set_bound", "clorus_var_set_bound", 2),
        ("__clorus_local_var", "clorus_local_var", 0),
        ("__clorus_push_thread_bindings", "clorus_push_thread_bindings", 1),
        ("__clorus_pop_thread_bindings", "clorus_pop_thread_bindings", 0),
        ("__clorus_get_thread_bindings", "clorus_get_thread_bindings", 0),
        ("__clorus_find_keyword", "clorus_find_keyword", 1),
        ("__clorus_ns_unmap", "clorus_ns_unmap", 2),
        ("__clorus_ns_unalias", "clorus_ns_unalias", 2),
        ("__clorus_alias", "clorus_alias", 3),
        ("__clorus_ns_choose_core", "clorus_ns_choose_core", 1),
        ("__clorus_remove_ns", "clorus_remove_ns", 1),
        ("__clorus_lib_loaded", "clorus_lib_loaded", 1),
        ("__clorus_loaded_libs", "clorus_loaded_libs", 0),
        ("__clorus_load_file", "clorus_load_file", 1),
        ("__clorus_load_lib", "clorus_load_lib", 1),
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
        ("__clorus_re_matcher", "clorus_re_matcher", 2),
        ("__clorus_typed_vector", "clorus_typed_vector", 1),
        ("__clorus_to_float", "clorus_to_float", 1),
        ("__clorus_unchecked_to_float", "clorus_unchecked_to_float", 1),
        // clojure.string (see clorus_runtime::text and stdlib/clojure/string.clrs)
        ("__clorus_text_upper_case", "clorus_text_upper_case", 1),
        ("__clorus_text_lower_case", "clorus_text_lower_case", 1),
        ("__clorus_text_trim", "clorus_text_trim", 2),
        ("__clorus_text_contains", "clorus_text_contains", 3),
        ("__clorus_text_index_of", "clorus_text_index_of", 3),
        ("__clorus_text_last_index_of", "clorus_text_last_index_of", 3),
        ("__clorus_text_split", "clorus_text_split", 3),
        ("__clorus_text_replace", "clorus_text_replace", 4),
        ("__clorus_text_join", "clorus_join", 2),
        // Reduced values are kernel control markers consumed by reduce.
        // The public `reduced` wrapper delegates to this explicit
        // intrinsic, keeping one canonical runtime representation.
        ("__clorus_same_type", "clorus_same_type", 2),
        ("__clorus_reduce", "clorus_reduce", 4),
        ("__clorus_long_range", "clorus_long_range", 3),
        ("__clorus_is_chunked_seq", "clorus_is_chunked_seq", 1),
        ("__clorus_is_idrop", "clorus_is_idrop", 1),
        ("__clorus_repeat", "clorus_repeat", 2),
        ("__clorus_iterate", "clorus_iterate", 2),
        ("__clorus_cycle", "clorus_cycle", 1),
        ("__clorus_idrop", "clorus_idrop", 2),
        ("__clorus_chunk_first", "clorus_chunk_first", 1),
        ("__clorus_chunk_next", "clorus_chunk_next", 1),
        ("__clorus_chunk_rest", "clorus_chunk_rest", 1),
        ("__clorus_chunk_buffer", "clorus_chunk_buffer", 1),
        ("__clorus_chunk_append", "clorus_chunk_append", 2),
        ("__clorus_chunk", "clorus_chunk", 1),
        ("__clorus_chunk_cons", "clorus_chunk_cons", 2),
        ("__clorus_destructuring_map", "clorus_destructuring_map", 1),
        ("__clorus_seq_to_map", "clorus_seq_to_map", 1),
        ("__clorus_find", "clorus_find", 2),
        ("__clorus_array_new", "clorus_array_new", 2),
        ("__clorus_buffer_of", "clorus_buffer_of", 1),
        ("__clorus_buffer_new", "clorus_buffer_new", 2),
        ("__clorus_array_new_init", "clorus_array_new_init", 3),
        ("__clorus_into_array", "clorus_into_array", 2),
        ("__clorus_make_array", "clorus_make_array", 2),
        ("__clorus_array_of_arrays", "clorus_array_of_arrays", 1),
        ("__clorus_aget", "clorus_aget", 2),
        ("__clorus_aset", "clorus_aset", 3),
        ("__clorus_array_index", "clorus_array_index", 1),
        ("__clorus_aset_kind", "clorus_aset_kind", 4),
        ("__clorus_alength", "clorus_alength", 1),
        ("__clorus_aclone", "clorus_aclone", 1),
        ("__clorus_array_kind", "clorus_array_kind", 1),
        ("__clorus_hash_ordered_coll", "clorus_hash_ordered_coll", 1),
        ("__clorus_hash_unordered_coll", "clorus_hash_unordered_coll", 1),
        ("__clorus_mix_collection_hash", "clorus_mix_collection_hash", 2),
        ("__clorus_hash_combine", "clorus_hash_combine", 2),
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
        // keys and vals are core.clrs functions, which check the argument.
        // TCP sockets, which clorus.net is written on.
        ("__clorus_tcp_listen", "clorus_tcp_listen", 2),
        ("__clorus_tcp_connect", "clorus_tcp_connect", 2),
        ("__clorus_tcp_accept", "clorus_tcp_accept", 1),
        ("__clorus_tcp_read", "clorus_tcp_read", 2),
        ("__clorus_tcp_write", "clorus_tcp_write", 2),
        ("__clorus_tcp_close", "clorus_tcp_close", 1),
        // Classes a namespace imports.
        ("__clorus_import", "clorus_import", 1),
        ("__clorus_ns_imports", "clorus_ns_imports", 1),
    ];

    pub(super) fn runtime_primitive(func: &str) -> Option<(&'static str, usize)> {
        Self::RUNTIME_PRIMITIVES
            .iter()
            .find(|(name, _, _)| *name == func)
            .map(|(_, runtime, arity)| (*runtime, *arity))
    }

    /// Core functions the compiler compiles itself.
    const CORE_FUNCTIONS: &'static [&'static str] = &[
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
        "assoc",
        "dissoc",
        "meta",
        "with-meta",
        "var",
        // Go blocks and their parking operations, as clojure.core.async's
        // macros expand them (see go_plan).
        go_plan::GO,
        go_plan::PARK_TAKE,
        go_plan::PARK_PUT,
        go_plan::PARK_ALTS,
        // String operations
        "str",
        "subs",
        "__clorus_conj",
        "__clorus_seq_cons",
        "gensym",
        "string?",
        "char?",
        "keyword",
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
        "lazy-seq",
        "seq",
        // Collection helpers
        "get-in",
        // I/O operations
        "print",
        "println",
    ];

    fn is_core_function(&self, func: &str) -> bool {
        if Self::runtime_primitive(func).is_some()
            || func == clorus_syntax::parser::DEFONCE_VALUE
            || func == clorus_syntax::protocols::NS_CLASS_PREFIX
            || func == clorus_syntax::protocols::NS_QUALIFIED
            || func == clorus_syntax::protocols::RUST_REIFIED
            || func == clorus_syntax::protocols::NEW_RECORD
        {
            return true;
        }
        Self::CORE_FUNCTIONS.contains(&func)
    }

    /// Set the namespace context
    pub fn set_namespace(&mut self, namespace: NamespaceContext) {
        self.namespace = namespace;
        // Class names resolve in it, as in Clojure's *ns*.
        clorus_syntax::classes::set_namespace(&self.namespace.current);
    }

    /// Get the current namespace context
    pub fn get_namespace(&self) -> &NamespaceContext {
        &self.namespace
    }

    /// Get mutable namespace context
    pub fn get_namespace_mut(&mut self) -> &mut NamespaceContext {
        &mut self.namespace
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
        // At a last read of a local (see `last_use`) the first argument's
        // reference moves to the call. The other arguments do not read the
        // local, so they are computed first: a raise among them leaves the
        // reference in the local, which releases it.
        if args.first().is_some_and(|first| self.last_uses.contains_key(&(first as *const Expr))) {
            let rest = self.compile_arguments(&args[1..])?;
            if let Some(first) = self.take_last_use(&args[0]) {
                let arg_values: Vec<PointerValue<'ctx>> = std::iter::once(first).chain(rest).collect();
                let result = self.call_value_with("clorus_function_call_owning_first", function_value, &arg_values, label)?;
                self.release_arguments(mark)?;
                return Ok(result);
            }
            let first = self.compile_argument(&args[0])?;
            let arg_values: Vec<PointerValue<'ctx>> = std::iter::once(first).chain(rest).collect();
            let result = self.call_value(function_value, &arg_values, label)?;
            self.release_arguments(mark)?;
            return Ok(result);
        }
        let arg_values = self.compile_arguments(args)?;
        let result = self.call_value(function_value, &arg_values, label)?;
        self.release_arguments(mark)?;
        Ok(result)
    }

    /// `function_value` called with `arg_values` (borrowed) through the
    /// runtime: an array of them and its length.
    fn call_value(
        &mut self,
        function_value: PointerValue<'ctx>,
        arg_values: &[PointerValue<'ctx>],
        label: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        self.call_value_with("clorus_function_call", function_value, arg_values, label)
    }

    /// `function_value` called with `arg_values` through the runtime's
    /// `caller`, taking the function value, an array of the arguments and
    /// its length.
    fn call_value_with(
        &mut self,
        caller: &str,
        function_value: PointerValue<'ctx>,
        arg_values: &[PointerValue<'ctx>],
        label: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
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

        let function_call_fn = self.module.get_function(caller).ok_or_else(|| format!("{caller} not declared"))?;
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
            .ok_or_else(|| format!("{caller} returns no value"))?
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
            Expr::Symbol(name) => self.variables.get(name).is_some_and(|local| local.prim.is_none()),
            Expr::Hinted { expr, .. } => self.borrows(expr),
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
        // A literal nothing uses does nothing.
        if matches!(
            expr,
            Expr::Nil | Expr::Bool(_) | Expr::Long(_) | Expr::Double(_) | Expr::Char(_) | Expr::String(_) | Expr::Keyword(_)
        ) {
            return Ok(());
        }
        if self.prims_enabled() {
            // A primitive value nothing uses is not boxed.
            if matches!(expr, Expr::Call { .. }) {
                if let Ty::Prim(prim) = self.ty(expr) {
                    self.compile_prim(expr, prim)?;
                    return Ok(());
                }
            }
            // Nor is the value a `let`, `loop`, `if` or `do` ends with:
            // those forms run with their value unused where it is made.
            match expr {
                Expr::Let { bindings, body } => return self.compile_let(bindings, body, Want::Nothing).map(|_| ()),
                Expr::Loop { bindings, body } => return self.compile_loop(bindings, body, Want::Nothing).map(|_| ()),
                Expr::Do { exprs } => return exprs.iter().try_for_each(|expr| self.compile_discarded(expr)),
                Expr::If { condition, then_branch, else_branch } => {
                    return self.compile_discarded_if(condition, then_branch, else_branch);
                }
                _ => {}
            }
        }
        let value = self.compile_expr(expr)?;
        let reachable = self.builder.get_insert_block().and_then(|b| b.get_terminator()).is_none();
        if reachable && !self.borrows(expr) {
            self.release_value(value)?;
        }
        Ok(())
    }

    /// `(let [bindings] body)`, its value as `want` asks: an object, a raw
    /// value of a primitive type (the body compiled unboxed, never boxed),
    /// or nothing (the body run for its effects). None when nothing is.
    fn compile_let(
        &mut self,
        bindings: &[(Pattern, Box<Expr>)],
        body: &Expr,
        want: Want,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        self.check_local_hints(bindings)?;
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
        let mut last_reads = Vec::new();
        for (k, (pattern, value_expr)) in bindings.iter().enumerate() {
            // A record only its fields are read from is never built.
            if let Pattern::Symbol(name) = pattern {
                if let Some(id) = self.virtual_record(name, value_expr, &bindings[k + 1..], body) {
                    let slot = self.bind_virtual_record(name, id, value_expr)?;
                    self.owned_locals.push(slot);
                    local_vars.push((name.clone(), slot));
                    let unwind = self.push_exception_handler("let_unwind");
                    unwinds.push((unwind, local_vars.len()));
                    continue;
                }
            }
            // A local bound to a number holds it unboxed.
            let prim = if self.prims_enabled() {
                self.let_local_prim(pattern, value_expr, bindings, body, &mut Vec::new())
            } else {
                None
            };
            if let (Some(prim), Pattern::Symbol(name)) = (prim, pattern) {
                let raw = self.compile_for_local(value_expr, prim)?;
                let slot = self.prim_slot(prim, name);
                self.builder.build_store(slot, raw).unwrap();
                self.variables.insert(name.clone(), Local::unboxed(slot, prim));
            } else {
                let array = if self.prims_enabled() { self.array_type(value_expr, &Vec::new()) } else { None };
                let record = if self.prims_enabled() { self.record_of(value_expr, &Vec::new()) } else { None };
                let known = match pattern {
                    Pattern::Symbol(_) => self.known_kind(value_expr),
                    _ => None,
                };
                let value = self.compile_expr(value_expr)?;
                self.retain_if_bare_symbol_alias(value_expr, value)?;
                let pattern_bindings = self.destructure_pattern(pattern, value)?;
                for (name, slot) in &pattern_bindings {
                    last_reads.extend(self.record_let_last_uses(name, *slot, &bindings[k + 1..], body));
                }
                self.owned_locals.extend(pattern_bindings.iter().map(|(_, slot)| *slot));
                local_vars.extend(pattern_bindings);
                // A local bound to an array of longs or doubles is
                // known to be one (see `Local`).
                if let (Some(element), Pattern::Symbol(name)) = (array, pattern) {
                    if let Some(local) = self.variables.get_mut(name) {
                        local.array = Some(element);
                    }
                    let private = self.makes_array(value_expr) && self.private_array(name, &bindings[k + 1..], body);
                    self.bind_array_view(name, private);
                }
                if let (Some(record), Pattern::Symbol(name)) = (record, pattern) {
                    if let Some(local) = self.variables.get_mut(name) {
                        local.record = Some(record);
                    }
                }
                // A local bound to what a Rust call returned is known
                // to be its value (see `CodeGen::value_source`).
                let known = match (known, pattern) {
                    (None, Pattern::Symbol(_)) => self.value_source(value_expr)?.map(|symbol| self.returned_known(symbol)),
                    _ => known,
                };
                if let (Some(known), Pattern::Symbol(name)) = (known, pattern) {
                    if let Some(local) = self.variables.get_mut(name) {
                        local.known = Some(known);
                    }
                }
            }
            let unwind = self.push_exception_handler("let_unwind");
            unwinds.push((unwind, local_vars.len()));
        }

        let body_result = match want {
            Want::Object => self.compile_expr(body).map(|value| Some(value.into())),
            Want::Prim(prim) => self.compile_prim(body, prim).map(Some),
            Want::Nothing => self.compile_discarded(body).map(|()| None),
        };
        self.forget_last_uses(&last_reads);
        for _ in &unwinds {
            self.exception_handlers.pop();
        }
        self.owned_locals.truncate(owned_depth);
        let result = body_result?;
        // A body that ends every path (a `recur` compiled unboxed) leaves
        // nothing to release here: the recur released the locals.
        let ended = self.terminated();

        // The result is owned before the locals it may read are
        // released, and whether it borrows is decided in the body's
        // scope.
        if let (false, Want::Object, Some(result)) = (ended, want, result) {
            self.retain_if_bare_symbol_alias(body, result.into_pointer_value())?;
        }
        if !ended {
            self.release_locals(release_fn, value_ptr_type, &local_vars);
        }
        self.variables = saved_vars;

        let normal_end = self.builder.get_insert_block().unwrap();
        let function = normal_end.get_parent().expect("let outside a function");
        let merge_bb = self.context.append_basic_block(function, "let_merge");
        let mut incoming: Vec<(BasicValueEnum<'ctx>, BasicBlock<'ctx>)> = Vec::new();
        if !ended {
            self.builder.build_unconditional_branch(merge_bb).unwrap();
            incoming.extend(result.map(|result| (result, normal_end)));
        }
        let mut unwound = Vec::new();

        // Unwind blocks, innermost first, each releasing the locals
        // bound by then. Functions with no exception exit (only
        // `main`) yield the exception as the let's value instead.
        for (unwind, bound) in unwinds.into_iter().rev() {
            let locals = local_vars[..bound].to_vec();
            self.emit_unwind(unwind, merge_bb, &mut unwound, |this| {
                this.release_locals(release_fn, value_ptr_type, &locals)
            });
        }

        self.builder.position_at_end(merge_bb);
        // Only `main`, which has no primitive code, yields an exception
        // as a value.
        if !matches!(want, Want::Object) && !unwound.is_empty() {
            return Err("an exception cannot be the value of a let compiled unboxed".to_string());
        }
        incoming.extend(unwound.into_iter().map(|(value, block)| (BasicValueEnum::from(value), block)));
        let phi_type = match want {
            Want::Object => value_ptr_type.into(),
            Want::Prim(prim) => self.prim_type(prim),
            Want::Nothing => return Ok(None),
        };
        if incoming.is_empty() {
            // Every path recurs or raises: the let has no value, and what
            // follows is never reached.
            return match want {
                Want::Prim(_) => Ok(Some(phi_type.const_zero())),
                _ => self.nil_value().map(|nil| Some(nil.into())),
            };
        }
        let phi = self.builder.build_phi(phi_type, "let_result").unwrap();
        for (value, block) in &incoming {
            phi.add_incoming(&[(value, *block)]);
        }
        Ok(Some(phi.as_basic_value()))
    }

    /// `(if condition then else)` run for its effects: the branch taken runs
    /// with its value unused.
    fn compile_discarded_if(&mut self, condition: &Expr, then_branch: &Expr, else_branch: &Expr) -> Result<(), String> {
        let test = self.compile_condition(condition)?;
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("if outside a function")?;
        let then_block = self.context.append_basic_block(function, "then_unused");
        let else_block = self.context.append_basic_block(function, "else_unused");
        let merge = self.context.append_basic_block(function, "if_unused_end");
        self.builder.build_conditional_branch(test, then_block, else_block).unwrap();
        for (block, branch) in [(then_block, then_branch), (else_block, else_branch)] {
            self.builder.position_at_end(block);
            self.compile_discarded(branch)?;
            if self.builder.get_insert_block().and_then(|b| b.get_terminator()).is_none() {
                self.builder.build_unconditional_branch(merge).unwrap();
            }
        }
        self.builder.position_at_end(merge);
        Ok(())
    }

    /// Compile an expression to a Value*.
    ///
    /// Exceptions are values tagged `Exception`. Any expression that can
    /// raise one (a call, `throw`, `try` without a matching catch, `deref`)
    /// is followed by a check that transfers control to the innermost
    /// handler, so an exception never flows onward as an ordinary argument.
    pub fn compile_expr(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        match expr {
            Expr::Call { pos, .. } | Expr::Throw { pos, .. } | Expr::List(_, pos) if pos.is_known() => {
                self.at(*pos, |this| this.compile_expr_here(expr))
            }
            _ => self.compile_expr_here(expr),
        }
    }

    /// Whether the `catch` of `class` (the `i`th of its `try`) catches what
    /// was thrown with `payload`. An exception class (`ClassCastException`,
    /// `Exception`) catches the errors of the kinds it stands for, as on
    /// the JVM (`clorus_runtime::error`); a Clorus type name (`String`,
    /// `Keyword`) catches a value of that type thrown as it is. Any other
    /// name is an error, as an unknown class is in Clojure.
    fn catch_matches(&mut self, class: &str, payload: PointerValue<'ctx>, i: usize) -> Result<inkwell::values::IntValue<'ctx>, String> {
        let i32_type = self.context.i32_type();
        let call = |this: &mut Self, function: &str, args: &[BasicMetadataValueEnum<'ctx>]| -> Result<inkwell::values::IntValue<'ctx>, String> {
            let f = this.module.get_function(function).ok_or(format!("{function} not declared"))?;
            let found = this.builder.build_call(f, args, &format!("catch_match_{i}_i32")).unwrap();
            let found = found.try_as_basic_value().left().unwrap().into_int_value();
            Ok(this
                .builder
                .build_int_compare(inkwell::IntPredicate::NE, found, i32_type.const_zero(), &format!("catch_match_{i}"))
                .unwrap())
        };
        // As Clojure's: a class the namespace has not imported is no class.
        if clorus_syntax::protocols::host_class_name(class).is_none() {
            if let Some(found) = clorus_syntax::classes::unimported(class) {
                self.error_subject = Some(ErrorSubject {
                    symbol: class.to_string(),
                    label: Some("not imported".to_string()),
                    unresolved_among: None,
                    help: Some(format!(
                        "{}.{class} is a class: (:import [{} {class}]) in the ns form imports it",
                        found.package, found.package
                    )),
                });
                return Err(format!("Unable to resolve class: {class}"));
            }
        }
        if let Some(index) = clorus_runtime::error::catch_class(class) {
            let index = i32_type.const_int(u64::from(index), false);
            return call(self, "clorus_catches", &[payload.into(), index.into()]);
        }
        let simple = class.rsplit(['.', '/']).next().unwrap_or(class).to_ascii_lowercase();
        let predicate = match simple.as_str() {
            "string" => "clorus_is_string_i32",
            "number" | "long" | "double" | "int" | "float" => "clorus_is_number_i32",
            "vector" => "clorus_is_vector_i32",
            "list" => "clorus_is_list_i32",
            "map" | "hashmap" => "clorus_is_map_i32",
            "set" | "hashset" => "clorus_is_set_i32",
            "keyword" => "clorus_is_keyword_i32",
            "symbol" => "clorus_is_symbol_i32",
            "nil" => "clorus_is_nil_i32",
            "bool" | "boolean" => "clorus_is_bool_i32",
            "seq" => "clorus_is_seq_i32",
            "coll" | "collection" => "clorus_is_coll_i32",
            "fn" | "function" => "clorus_is_fn_i32",
            _ => {
                let help = clorus_runtime::diagnostic::similar(class, clorus_runtime::error::catch_classes())
                    .map(|found| format!("an exception class with a similar name exists: `{found}`"));
                self.error_subject = Some(ErrorSubject {
                    symbol: class.to_string(),
                    label: Some("not an exception class".to_string()),
                    unresolved_among: None,
                    help,
                });
                return Err(format!("unknown exception class: {class}"));
            }
        };
        call(self, predicate, &[payload.into()])
    }

    /// Compile without printing warnings: for forms that were compiled,
    /// and their warnings printed, when they were loaded.
    pub fn without_warnings(&mut self) {
        self.reports_warnings = false;
    }

    /// The source file of the forms compiled next, as errors show it.
    pub fn set_source_file(&mut self, file: &str) {
        self.source_file = file.to_string();
    }

    /// Where the top-level form about to be compiled starts: where a Rust
    /// call it makes with no position of its own (what a type definition
    /// expands to) is, for an error the bridge raises of it.
    pub fn set_form_position(&mut self, pos: Pos) {
        self.form_position = pos;
        self.rust_calls_by_node.clear();
    }

    /// Compile what `f` compiles as the body of the function `name`, for
    /// the traces of exceptions that come out of it.
    pub(super) fn in_frame<T>(&mut self, name: String, f: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.frame, name);
        // A function defined in a `:reassoc` loop's body is not regrouped.
        let reassoc = std::mem::replace(&mut self.reassoc_depth, 0);
        let result = f(self);
        self.frame = outer;
        self.reassoc_depth = reassoc;
        result
    }

    /// The name of the function being compiled, as a trace shows it: the
    /// namespace itself at the top level of a file.
    fn frame_name(&self) -> String {
        if self.frame.is_empty() { self.namespace.current.clone() } else { self.frame.clone() }
    }

    /// On the path an exception takes out of here: record in its trace the
    /// function and the place it leaves from (see `clorus_trace`). Nothing
    /// runs unless an exception is raised.
    fn record_frame(&mut self, exception: PointerValue<'ctx>) {
        let thrown = self.thrown == Some(exception);
        if thrown {
            self.thrown = None;
        }
        let pos = self.position;
        if !pos.is_known() || self.source_file.is_empty() {
            return;
        }
        let Some(trace) = self.module.get_function("clorus_trace") else { return };
        let (function, file) = (self.static_string(&self.frame_name()), self.static_string(&self.source_file.clone()));
        let i32_type = self.context.i32_type();
        let args = [
            exception.into(),
            i32_type.const_int(u64::from(thrown), false).into(),
            function.into(),
            file.into(),
            i32_type.const_int(u64::from(pos.line), false).into(),
            i32_type.const_int(u64::from(pos.column), false).into(),
        ];
        self.builder.build_call(trace, &args, "").unwrap();
    }

    /// A NUL-terminated constant `text`, one per module however often it
    /// is used.
    fn static_string(&self, text: &str) -> PointerValue<'ctx> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        let name = format!(".clorus.text.{:016x}", hasher.finish());
        match self.module.get_global(&name) {
            Some(global) => global.as_pointer_value(),
            None => self.builder.build_global_string_ptr(text, &name).unwrap().as_pointer_value(),
        }
    }

    /// Compile what `f` compiles as code at `pos`: the position of any
    /// compile error raised inside it that has none yet (see `ErrorPlace`).
    pub(super) fn at<T>(&mut self, pos: Pos, f: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        let outer = std::mem::replace(&mut self.position, pos);
        let result = f(self);
        self.position = outer;
        if result.is_err() && self.error_place.is_none() {
            let subject = self.error_subject.take();
            self.error_place = Some(ErrorPlace { pos, subject, file: None });
        }
        result
    }

    /// Where the last compile error was raised, taken: the innermost call
    /// with a position around it, and what in that call it is about.
    pub fn take_error_place(&mut self) -> Option<ErrorPlace> {
        let subject = self.error_subject.take();
        self.error_place.take().or(subject.map(|subject| ErrorPlace { pos: Pos::NONE, subject: Some(subject), file: None }))
    }

    /// The error for a symbol that names no local or var, as Clojure's
    /// (`a/x` names no namespace, or no var of it), noting the symbol for
    /// the error's place and the locals in scope for suggestions.
    pub(super) fn unresolved(&mut self, symbol: &str) -> String {
        // A class the namespace has not imported: say how to import it.
        let help = clorus_syntax::classes::unimported(symbol)
            .map(|class| format!("{}.{symbol} is a class: (:import [{} {symbol}]) in the ns form imports it", class.package, class.package));
        self.error_subject = Some(ErrorSubject {
            symbol: symbol.to_string(),
            label: Some("not found in this scope".to_string()),
            unresolved_among: Some(self.variables.keys().cloned().collect()),
            help,
        });
        match symbol.split_once('/').filter(|(ns, name)| !ns.is_empty() && !name.is_empty()) {
            Some((alias, name)) => {
                let namespace = self.namespace.aliases.get(alias).map_or(alias, String::as_str);
                if let Some(member) = clorus_syntax::protocols::static_member_named(symbol) {
                    format!("No such static field or method: {member}")
                } else if let Some(class) = clorus_syntax::protocols::constructor_class(symbol) {
                    format!("No matching constructor for class {class}")
                } else if self.globals.has_namespace(&Self::mangle_symbol(namespace, "")) {
                    format!("No such var: {namespace}/{name}")
                } else {
                    format!("No such namespace: {alias}")
                }
            }
            None => format!("Unable to resolve symbol: {symbol} in this context"),
        }
    }

    fn compile_expr_here(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        // As in Clojure, `recur` may not jump out of a form that must run
        // code on the way out (see `compile_recur`).
        let barrier = usize::from(matches!(expr, Expr::Try { .. } | Expr::Binding { .. }));
        if let Expr::Symbol(name) = expr {
            if let Some(value) = self.constant(name).cloned() {
                return self.compile_expr(&value);
            }
        }
        // An operator over primitives, or a primitive local, as an object:
        // computed unboxed, boxed once.
        if matches!(expr, Expr::Symbol(_) | Expr::Call { .. }) && self.prims_enabled() {
            if let Ty::Prim(prim) = self.ty(expr) {
                let raw = self.compile_prim(expr, prim)?;
                return self.box_prim(raw, prim);
            }
        }
        self.recur_barriers += barrier;
        let value = self.compile_expr_inner(expr);
        self.recur_barriers -= barrier;
        let value = value?;
        let can_raise = matches!(
            expr,
            Expr::Call { .. } | Expr::Throw { .. } | Expr::Try { .. } | Expr::Deref { .. }
        ) || matches!(expr, Expr::List(items, ..) if !items.is_empty());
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
        let tag = self.value_tag(value);
        let exception_tag = i8_type.const_int(clorus_runtime::value::ValueTag::Exception as u64, false);
        let is_exception = self
            .builder
            .build_int_compare(IntPredicate::EQ, tag, exception_tag, "exc_is_exception")
            .unwrap();
        self.builder.build_conditional_branch(is_exception, raise, cont).unwrap();

        self.builder.position_at_end(raise);
        self.raise_to(target, value);

        self.builder.position_at_end(cont);
    }

    /// Raise `exception` here: branch to the innermost exception target,
    /// releasing the arguments pending for calls it abandons.
    pub(super) fn raise(&mut self, exception: PointerValue<'ctx>) -> Result<(), String> {
        let target = self.current_exception_target().ok_or("a raise needs an exception target")?;
        self.raise_to(target, exception);
        Ok(())
    }

    fn raise_to(&mut self, target: ExceptionTarget<'ctx>, exception: PointerValue<'ctx>) {
        self.record_frame(exception);
        self.release_pending(target.temporaries, self.temporaries.len());
        self.builder.build_store(target.slot, exception).unwrap();
        self.builder.build_unconditional_branch(target.block).unwrap();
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
            if self.unbuilt_slots.contains(slot) {
                self.release_if_built(value);
                continue;
            }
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
        // A function returns an exception as its value, or as the second
        // half of `{value, exception}` (a raw entry with a hinted return).
        let raw_return = match function.get_type().get_return_type() {
            Some(inkwell::types::BasicTypeEnum::PointerType(_)) => None,
            Some(inkwell::types::BasicTypeEnum::StructType(pair)) => Some(pair),
            _ => return None,
        };
        let saved = self.builder.get_insert_block();
        let slot = self.create_entry_block_alloca("__exception");
        let block = self.context.append_basic_block(function, "exc_return");
        self.builder.position_at_end(block);
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let raised = self.builder.build_load(ptr_type, slot, "exc_raised").unwrap();
        match raw_return {
            None => self.builder.build_return(Some(&raised)).unwrap(),
            Some(pair) => {
                let zero = pair.get_field_type_at_index(0).expect("a raw return has a value").const_zero();
                let value = pair.get_undef();
                let value = self.builder.build_insert_value(value, zero, 0, "no_value").unwrap();
                let value = self.builder.build_insert_value(value, raised, 1, "exc_pair").unwrap();
                self.builder.build_return(Some(&value.as_basic_value_enum())).unwrap()
            }
        };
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

    /// The branches of an `if`, `cond_bool` its test compiled. `raised` is
    /// a condition's exception and its block, where a raise has no target.
    fn compile_if_branches(
        &mut self,
        cond_bool: inkwell::values::IntValue<'ctx>,
        then_branch: &Expr,
        else_branch: &Expr,
        raised: Option<(PointerValue<'ctx>, BasicBlock<'ctx>)>,
    ) -> Result<PointerValue<'ctx>, String> {
        let function = self
            .builder
            .get_insert_block()
            .and_then(|block| block.get_parent())
            .expect("No parent function");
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

        // A condition that raised, where there is no exception
        // target, reaches merge_bb as the value.
        if let Some((_, block)) = raised {
            self.builder.position_at_end(block);
            self.builder.build_unconditional_branch(merge_bb).unwrap();
        }

        // Build merge block with phi node (phi node type is now Value*)
        self.builder.position_at_end(merge_bb);
        if raised.is_none() && then_has_terminator && else_has_terminator {
            // Both branches leave (recur, throw): nothing reaches here.
            self.builder.build_unreachable().unwrap();
            let after = self.context.append_basic_block(function, "after_if");
            self.builder.position_at_end(after);
            return self.nil_value();
        }

        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
        let phi = self.builder.build_phi(value_ptr_type, "iftmp").unwrap();
        if let Some((exception, block)) = raised {
            phi.add_incoming(&[(&exception, block)]);
        }
        if !then_has_terminator {
            phi.add_incoming(&[(&then_val, then_bb)]);
        }
        if !else_has_terminator {
            phi.add_incoming(&[(&else_val, else_bb)]);
        }

        Ok(phi.as_basic_value().into_pointer_value())
    }

    /// A call of the local `func`: dynamic dispatch on its value. A local
    /// shadows every function of the same name, core's included.
    fn compile_local_call(&mut self, func: &String, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let func_var = self.variables.get(func).copied();
        if func_var.is_some_and(|local| local.prim.is_some()) {
            // A number called: the runtime raises Clojure's error.
            let callee = self.compile_expr(&Expr::Symbol(func.clone()))?;
            let mark = self.temporaries.len();
            self.hold_temporary(callee);
            return self.compile_function_value_call(mark, callee, args, "dynamic_call");
        }

        if func_var.is_some() {
            self.materialize(func)?;
        }
        if let Some(var_ptr) = func_var.map(|local| local.slot) {
            // The local's value, borrowed: the local outlives the call. A
            // var held in a local is called through (`clorus_function_call`
            // reads it), as Clojure calls a Var.
            let i8_ptr_type = self.context.ptr_type(AddressSpace::default());
            let func_val = self
                .builder
                .build_load(i8_ptr_type, var_ptr, "local_fn")
                .unwrap()
                .into_pointer_value();
            let mark = self.temporaries.len();
            return self.compile_function_value_call(mark, func_val, args, "dynamic_call");
        }
        Err(format!("{func} is not a local"))
    }

    fn compile_expr_inner(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        // Check for compilation timeout


        // Ensure we have an insertion point for top-level expressions (REPL/JIT).
        self.ensure_global_init_block();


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

                let resolved_name = self.global_name(name);

                // BUGFIX: Check LOCALS first to allow shadowing of globals
                // Locals are never namespace-mangled (always use simple name)
                if let Some(local) = self.variables.get(name).copied() {
                    if let Some(prim) = local.prim {
                        let raw = self.compile_prim(expr, prim)?;
                        return self.box_prim(raw, prim);
                    }
                    self.materialize(name)?;
                    let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                    let val = self.builder.build_load(value_ptr_type, local.slot, name).unwrap();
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
                            let mangled_name = Self::mangle_symbol(resolved_namespace, func_name);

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
                                let mangled_name = Self::mangle_symbol(&self.namespace.current, name);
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
                    } else if let Some(field) = clorus_syntax::protocols::host_static_field(name) {
                        // A host class's static field, as `Long/MAX_VALUE`.
                        self.compile_expr(&field)
                    } else if let Some(class) = self.class_named(name) {
                        // A dotted symbol naming no var is a class, as in
                        // Clojure: its value is the class's name, as
                        // `String` is `'String`.
                        self.quoted_symbol(&class)
                    } else if let Some(path) = name.split_once('/').and_then(|(ns, n)| self.rust_call_path(ns, n)) {
                        // A Rust function as a value, as Clojure's
                        // `str/join` is one.
                        self.compile_rust_value(&path?)
                    } else {
                        Err(self.unresolved(name))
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
                if let Some(local) = self.variables.get(target).copied() {
                    // A local `set!` assigns is never unboxed (see `let_local_prim`).
                    self.materialize(target)?;
                    let slot = local.slot;
                    let old = self
                        .builder
                        .build_load(self.context.ptr_type(AddressSpace::default()), slot, "set_old_local")
                        .unwrap();
                    self.builder.build_store(slot, new_value).unwrap();
                    self.builder.build_call(release_fn, &[old.into()], "set_release_old").unwrap();
                    return Ok(new_value);
                }

                // The var a symbol names (clojure.core's too, as
                // `(set! *warn-on-reflection* true)` names it).
                let resolved_name = self.global_name(target);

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
                let resolved_name = self.global_name(name);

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

            // As Clojure's reader: the pattern, compiled where it is read.
            Expr::Regex(pattern) => self.compile_expr(&Expr::Call {
                func: "re-pattern".to_string(),
                args: vec![Expr::String(pattern.clone())],
                pos: Pos::NONE,
            }),

            // A form that did not compile when it was rewritten.
            Expr::Error { message, pos } => self.at(*pos, |_| Err(message.clone())),

            // A default data reader's literal: its text, read into the value.
            Expr::Tagged { tag, text } => self.compile_expr(&Expr::Call {
                func: format!("__clorus_read_{tag}"),
                args: vec![Expr::String(text.clone())],
                pos: Pos::NONE,
            }),

            Expr::String(s) => Ok(self.string_literal(s)),

            Expr::Char(ch) => self.box_char(*ch),

            // A BigInt or ratio: made from its canonical text.
            Expr::BigNum(text) => {
                let c_str = self.builder.build_global_string_ptr(text, "bignum").unwrap();
                let literal = self
                    .module
                    .get_function("clorus_number_literal")
                    .ok_or("clorus_number_literal not declared")?;
                Ok(self
                    .builder
                    .build_call(literal, &[c_str.as_pointer_value().into()], "bignum")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .ok_or("clorus_number_literal returns no value")?
                    .into_pointer_value())
            }

            // A keyword literal is a constant, interned once (see
            // `keyword_literal`).
            Expr::Keyword(k) => Ok(self.keyword_literal(k)),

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
                let value = self.compile_let(bindings, body, Want::Object)?.ok_or("a let made no value")?;
                Ok(value.into_pointer_value())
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
                    self.retain_if_bare_symbol_alias(value_expr, new_value)?;
                    pending.push((var_value, var_ptr, new_value));
                }
                // The binding takes its own reference to the value; the var
                // stays alive through its global.
                for (var_value, var_ptr, new_value) in &pending {
                    self.builder
                        .build_call(
                            push_binding_fn,
                            &[(*var_ptr).into(), (*new_value).into()],
                            "binding_push",
                        )
                        .unwrap();
                    self.release_value(*new_value)?;
                    self.release_value(*var_value)?;
                }
                let bound_vars: Vec<_> = pending.into_iter().map(|(_, var_ptr, _)| var_ptr).collect();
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
                // A result the body borrows (a local) must outlive the scope.
                self.retain_if_bare_symbol_alias(body, result)?;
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
                let Some(value) = value else {
                    // `(def name)`: the var, its value as it was.
                    let none = self.context.ptr_type(AddressSpace::default()).const_null();
                    return self.define_var(name, none, metadata);
                };
                self.record_constant(&mangled_name, value, metadata);
                self.note_type_definition(name, value);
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
                hints,
            } => {
                let frame = format!("{}/{name}", self.namespace.current);
                self.in_frame(frame, |this| this.compile_defn_expr(name, params, rest_param, body, metadata, hints))
            }

            Expr::DefnMulti {
                name,
                arities,
                metadata,
            } => {
                let frame = format!("{}/{name}", self.namespace.current);
                self.in_frame(frame, |this| this.compile_defn_multi_expr(name, arities, metadata))
            }

            Expr::Fn { params, rest_param, body, hints } => {
                let frame = format!("{}/fn", self.frame_name());
                self.in_frame(frame, |this| {
                    this.compile_closure(&[bodies::Arity { params, rest_param: rest_param.as_ref(), body, hints }])
                })
            }

            Expr::FnMulti { arities } => {
                let arities: Vec<bodies::Arity<'_>> = arities.iter().map(bodies::Arity::of).collect();
                let frame = format!("{}/fn", self.frame_name());
                self.in_frame(frame, |this| this.compile_closure(&arities))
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

            Expr::Loop { bindings, body } => {
                let value = self.compile_loop(bindings, body, Want::Object)?.ok_or("a loop made no value")?;
                Ok(value.into_pointer_value())
            }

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
            // Only ever inside quoted data, which it is.
            Expr::QuotedMeta { .. } => self.compile_quoted(expr),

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

                        let type_match = self.catch_matches(&catch_clause.exception_type, payload, i)?;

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
                            .insert(catch_clause.binding.clone(), Local::object(catch_alloca));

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

            Expr::Throw { expr, .. } => {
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
                self.thrown = Some(wrapped);
                Ok(wrapped)
            }

            // A loop marked `^:simd`: compiled as marked (see `bodies`).
            Expr::Hinted { tag, expr } if clorus_syntax::ast::simd_loop(tag).is_some() => {
                self.simd_next = clorus_syntax::ast::simd_loop(tag);
                let compiled = self.compile_expr(expr);
                self.simd_next = None;
                compiled
            }
            // A hint is for the compiler; the value is its expression's.
            Expr::Hinted { expr, .. } => self.compile_expr(expr),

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

            Expr::Call { func, args, .. } => {
                // `lazy-seq` delays its body, so it has to be handled before
                // the ordinary call path would compile every argument.
                if self.variables.contains_key(func.as_str()) {
                    return self.compile_local_call(func, args);
                }
                if func == "lazy-seq" {
                    return self.compile_core_call(func, args);
                }

                // The core function a call names, bare or core-qualified as
                // syntax-quote writes it (`clojure.core/+`): None when a var
                // of this namespace's or a name referred from another one
                // has the name, as `(defn inc ...)` makes `inc` its own.
                let core = self.inlined(func, &primitives::Scope::new());
                if let Some(op) = core {
                    self.warn_if_boxed_math(op, args);
                }

                // Arithmetic compiles inline.
                if let Some((binary, variadic)) = core.and_then(Self::numeric_op) {
                    return self.compile_numeric_op(binary, variadic, args);
                }
                if core == Some("mod") {
                    return self.compile_mod(args);
                }
                // `aset` of an array not known here (one that is compiles
                // inline, as a primitive): as Clojure's inlined `aset`, its
                // index is converted, as `(int i)` converts it, before its
                // value is evaluated.
                if core == Some("aset") && args.len() == 3 {
                    let index = Expr::Call { func: "__clorus_array_index".to_string(), args: vec![args[1].clone()], pos: Pos::NONE };
                    return self.compile_core_call("__clorus_aset", &[args[0].clone(), index, args[2].clone()]);
                }

                // A function that builds a record, inlined where the records
                // it is passed need not be built.
                if core.is_none() {
                    if let Some(result) = self.compile_inlined_record_call(func, args)? {
                        return Ok(result);
                    }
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

                        // A core intrinsic named through clojure.core or an
                        // alias of it: (:require [clojure.core :as c]) (c/dec x).
                        if resolved_namespace == Self::CORE_NAMESPACE && self.is_core_function(func_name) {
                            return self.compile_core_call(func_name, args);
                        }

                        // The definition the qualified name names, whatever
                        // locals shadow its bare name: math/add is
                        // clorus_math_add; clojure.core/f the root `f`.
                        let mangled_name = Self::mangle_symbol(resolved_namespace, func_name);

                        if self.functions.contains_key(&mangled_name) {
                            if let Some(value) = self.compile_call_raw(func, args)? {
                                return self.boxed_call_result(func, args, value);
                            }
                            if let Some(result) = self.compile_owned_static_call(func, args)? {
                                return Ok(result);
                            }
                            let mark = self.temporaries.len();
                            let arg_values = self.compile_arguments(args)?;
                            return match self.resolve_static_function(&mangled_name, arg_values.len())? {
                                StaticTarget::Found(resolved_name, function) => {
                                    self.compile_static_call(mark, &mangled_name, &resolved_name, function, arg_values, None)
                                }
                                StaticTarget::WrongArity | StaticTarget::Missing => {
                                    self.compile_arity_error(mark, &mangled_name, func, arg_values.len())
                                }
                            };
                        }

                        // A function the program writes in Rust.
                        if namespace_or_alias == "rust" && func_name == "inline*" {
                            return self.compile_rust_inline_call(args);
                        }

                        // A Rust path's function, through the bridge.
                        if let Some(path) = self.rust_call_path(namespace_or_alias, func_name) {
                            return self.compile_rust_bridge_call(&path?, args);
                        }

                    }

                    // A qualified var holding a value rather than a defn -- a
                    // MultiFn, a function stored with def, a callable
                    // collection -- is called through the value.
                    let mark = self.temporaries.len();
                    let value = self.compile_argument(&Expr::Symbol(func.clone()))?;
                    return self.compile_function_value_call(mark, value, args, "qualified_value_call");
                }

                // A core function the compiler compiles itself.
                if core.is_some_and(|name| self.is_core_function(name)) {
                    return self.compile_core_call(func, args);
                }

                // Check if function name is a local variable (first-class functions)
                // This allows: (fn [f] (f 42))

                // A local defn in the current namespace must shadow a
                // :refer/:rename import of the same name (matching Clojure:
                // a namespace's own definitions always win over anything
                // referred in), so the current-namespace mangled name has
                // to be tried BEFORE falling back to imports -- not after.
                // Checking imports first meant `(defn union [...] ...)`
                // shadowing a `:refer [union]` from clorus.set was silently
                // ignored: every direct call `(union a b)` kept resolving
                // to the imported one instead of the local definition.
                let current_ns_mangled = Self::mangle_symbol(&self.namespace.current, func);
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
                    // The var it names, as any symbol resolves: an alias, a
                    // referred name (a multimethod or other value a library
                    // defines), or core.
                    let resolved_name = self.global_name(func);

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
                        // Called through the var, as Clojure calls it: it is
                        // read when called, and a wrong number of arguments
                        // names it. Held (retained) for the call.
                        let retain_fn = self
                            .module
                            .get_function("clorus_retain")
                            .ok_or("clorus_retain not declared")?;
                        self.builder.build_call(retain_fn, &[raw_func_val.into()], "retain_called_var").unwrap();
                        let mark = self.temporaries.len();
                        self.hold_temporary(raw_func_val);
                        return self.compile_function_value_call(mark, raw_func_val, args, "global_dynamic_call");
                    }
                }

                // Look up the function (clone to avoid borrow issues)
                // Try the resolved name first, then fall back to simple name
                // For multi-arity functions, try to find the specific arity variant
                if let Some(value) = self.compile_call_raw(func, args)? {
                    return self.boxed_call_result(func, args, value);
                }
                if let Some(result) = self.compile_owned_static_call(func, args)? {
                    return Ok(result);
                }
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
                        match self.resolve_static_function(candidate, arg_values.len())? {
                            StaticTarget::Missing => continue,
                            target => {
                                found = Some((candidate.clone(), target));
                                break;
                            }
                        }
                    }
                    let Some((var_name, target)) = found else {
                        return Err(self.unresolved(func));
                    };
                    (var_name, target, arg_values)
                };

                let (var_name, target, arg_values) = function;
                match target {
                    StaticTarget::Found(resolved_name, function) => {
                        self.compile_static_call(mark, &var_name, &resolved_name, function, arg_values, None)
                    }
                    _ => self.compile_arity_error(mark, &var_name, func, arg_values.len()),
                }
            }

            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if self.prims_enabled() && self.ty(condition) == Ty::Prim(Prim::Boolean) {
                    let test = self.compile_condition(condition)?;
                    return self.compile_if_branches(test, then_branch, else_branch, None);
                }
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

                self.compile_if_branches(cond_bool, then_branch, else_branch, Some((cond_val_ptr, cond_exception_bb)))
            }

            Expr::Ns {
                name,
                requires,
                rust_imports,
            } => {
                // Update namespace context
                self.namespace.current = name.clone();
                clorus_syntax::classes::set_namespace(name);

                for spec in requires {
                    self.namespace.apply_require(spec)?;
                }
                self.record_requires(requires)?;
                // *ns* is the namespace, as Clojure's ns does (in-ns 'name);
                // and the lib is loaded, as its ns adds it to *loaded-libs*.
                let mut calls = vec!["__clorus_set_ns"];
                if name != Self::CORE_NAMESPACE {
                    calls.push("__clorus_lib_loaded");
                }
                for func in calls {
                    let call = Expr::Call { func: func.to_string(), args: vec![Expr::String(name.clone())], pos: Pos::NONE };
                    let value = self.compile_expr(&call)?;
                    self.release_value(value)?;
                }

                // A Rust path an `ns` imports is called through the bridge.
                for rust_import in rust_imports {
                    let path = rust_import.library.split("::").map(rust_bridge::rust_name).collect::<Vec<_>>().join("::");
                    let alias = rust_bridge::rust_import_alias(&rust_import.library, rust_import.alias.as_deref());
                    self.namespace.aliases.insert(alias.clone(), format!("{}{path}", rust_bridge::RUST_PATH_PREFIX));
                    // For a `reify` naming an imported Rust trait.
                    clorus_syntax::classes::import_rust(name, &alias, &path);
                    if rust_import.only.is_some() || !rust_import.rename.is_empty() {
                        let selection = crate::namespace_context::RustSelection {
                            only: rust_import.only.clone(),
                            rename: rust_import.rename.clone(),
                        };
                        self.namespace.rust_selections.insert(alias, selection);
                    } else {
                        self.namespace.rust_selections.remove(&alias);
                    }
                }

                self.nil_value()
            }

            Expr::Require { specs } => {
                for spec in specs {
                    self.namespace.apply_require(spec)?;
                }
                self.record_requires(specs)?;
                self.nil_value()
            }

            Expr::Declare { names } => {
                // As Clojure's: each name a var with no value, marked
                // :declared, as (def ^:declared name); the last var is the
                // value. Calls compiled before the definition go through the
                // var.
                let declared = Some(vec![(Expr::Keyword("declared".to_string()), Expr::Bool(true))]);
                let none = self.context.ptr_type(AddressSpace::default()).const_null();
                let mut last = None;
                for name in names {
                    self.add_forward_declaration(name);
                    if let Some(var) = last.replace(self.define_var(name, none, &declared)?) {
                        self.release_value(var)?;
                    }
                }
                match last {
                    Some(var) => Ok(var),
                    None => self.nil_value(),
                }
            }

            Expr::Use { module, imports: _ } => {
                if let Some(library) = module.strip_prefix("rust.") {
                    return Err(format!(
                        "(use {module}) is not how Rust is imported: import it in the ns form, (ns ... (:rust [{library}]))"
                    ));
                }
                if module != Self::CORE_NAMESPACE {
                    return Err(format!("Unknown module: {module}"));
                }
                self.declare_core_functions();
                self.nil_value()
            }

            Expr::List(list, ..) if !list.is_empty() => {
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

                // A symbol at the head is a call (the reader makes it one).
                if let Expr::Symbol(func) = &list[0] {
                    self.compile_expr(&Expr::Call { func: func.clone(), args: list[1..].to_vec(), pos: Pos::NONE })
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
            Expr::List(..) => {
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
                symbols::declare_like(&self.module, function);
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
    /// Release a virtual record's value (see `unbuilt_slots`), tested for
    /// null here, so where it is never built the release folds away.
    pub(super) fn release_if_built(&self, value: PointerValue<'ctx>) {
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).expect("a local is released in a function");
        let release = self.context.append_basic_block(function, "release_built");
        let done = self.context.append_basic_block(function, "released_built");
        let unbuilt = self.builder.build_is_null(value, "unbuilt").unwrap();
        self.builder.build_conditional_branch(unbuilt, done, release).unwrap();
        self.builder.position_at_end(release);
        let release_fn = self.module.get_function("clorus_release").expect("clorus_release is declared");
        self.builder.build_call(release_fn, &[value.into()], "release").unwrap();
        self.builder.build_unconditional_branch(done).unwrap();
        self.builder.position_at_end(done);
    }

    pub(super) fn release_value(&self, value: PointerValue<'ctx>) -> Result<(), String> {
        let release = self.module.get_function("clorus_release").ok_or("clorus_release not declared")?;
        self.builder.build_call(release, &[value.into()], "release").unwrap();
        Ok(())
    }

    /// Record requires at run time, as `ns` and `require` do in Clojure:
    /// the current namespace's aliases and the vars it refers, for `resolve`
    /// and the `ns-` functions.
    fn record_requires(&mut self, specs: &[clorus_syntax::ast::RequireSpec]) -> Result<(), String> {
        let ns = self.namespace.current.clone();
        let call = |func: &str, args: [&str; 3]| Expr::Call {
            func: func.to_string(),
            args: args.iter().filter(|a| !a.is_empty()).map(|a| Expr::String(a.to_string())).collect(),
            pos: Pos::NONE,
        };
        let mut calls = Vec::new();
        for spec in specs {
            let module = spec.module.as_str();
            if let Some(alias) = &spec.alias {
                calls.push(call("__clorus_ns_add_alias", [&ns, alias, module]));
            }
            for (local, source) in spec.referred_names() {
                calls.push(call("__clorus_ns_add_refer", [&ns, local, &format!("{module}/{source}")]));
            }
            if spec.refer_all {
                calls.push(call("__clorus_ns_refer_all", [&ns, module, ""]));
            }
        }
        for call in calls {
            let value = self.compile_expr(&call)?;
            self.release_value(value)?;
        }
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
        // Where it is defined, and its parameter lists, go to the var as
        // they are, not as a map built at every def: the var makes them
        // entries of its metadata when that is asked for (see
        // clorus_define_var).
        let (place, rest) = split_place(metadata.as_deref().unwrap_or_default());
        let (arglists, rest) = split_arglists(rest);
        let meta = match rest.is_empty() {
            false => Some(self.compile_expr(&Expr::Map(rest))?),
            true => None,
        };
        let i64_type = self.context.i64_type();
        let (line, column, file) = match place {
            Some((line, column, file)) => (
                i64_type.const_int(line as u64, true),
                i64_type.const_int(column as u64, true),
                self.builder.build_global_string_ptr(&file, "var_file").unwrap().as_pointer_value(),
            ),
            None => (i64_type.const_zero(), i64_type.const_zero(), value_ptr_type.const_null()),
        };
        let arglists = match arglists {
            Some(text) => self.builder.build_global_string_ptr(&text, "var_arglists").unwrap().as_pointer_value(),
            None => value_ptr_type.const_null(),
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
                    line.into(),
                    column.into(),
                    file.into(),
                    arglists.into(),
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

    /// The global compiled code tests before calling the function of the
    /// var `mangled_name` directly; see `track_direct_calls`.
    fn direct_flag_name(mangled_name: &str) -> String {
        format!("{mangled_name}.direct")
    }

    /// Calls of the function `defn` just made the root of `var` (named
    /// `name` in the current namespace) are compiled as direct calls that
    /// first test a flag: the runtime sets it when the var's root is
    /// replaced (redefinition, `alter-var-root`, `with-redefs`) or the var
    /// is dynamic, and from then on those calls go through the var, so
    /// they see its current value as Clojure's do.
    pub(super) fn track_direct_calls(&mut self, name: &str, var: PointerValue<'ctx>) -> Result<(), String> {
        let mangled_name = Self::mangle_symbol(&self.namespace.current, name);
        let flag = self.global_slot(&Self::direct_flag_name(&mangled_name));
        let track = self
            .module
            .get_function("clorus_var_track_direct")
            .ok_or("clorus_var_track_direct not declared")?;
        self.builder
            .build_call(track, &[var.into(), flag.as_pointer_value().into()], "")
            .map_err(|e| e.to_string())?;
        Ok(())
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


    /// The object-file symbol of a function compiled from Clorus source.
    /// Names of the root namespace are bare (`send`, `read`), and would
    /// otherwise bind to, or replace, the C library functions of the same
    /// name when the program is linked; qualified names already carry the
    /// `clorus_` prefix.
    pub(super) fn symbol_name(name: &str) -> String {
        if name.starts_with("clorus_") {
            name.to_string()
        } else {
            format!("clorus_core_{name}")
        }
    }

    /// Symbol for `name` defined in `namespace`: bare in the core (root)
    /// namespace, otherwise `clorus_<ns>_<name>` (see `qualified_symbol`).
    pub(super) fn mangle_symbol(namespace: &str, name: &str) -> String {
        if namespace == Self::CORE_NAMESPACE {
            name.to_string()
        } else {
            Self::qualified_symbol(namespace, name)
        }
    }

    /// The run-time name of the class `name` names: a host class, or a
    /// record or type the program has defined (`my_ns.Point`, or an
    /// imported `Point`). None for any other symbol, which, as in Clojure,
    /// names no class.
    fn class_named(&self, name: &str) -> Option<String> {
        if let Some(class) = clorus_syntax::protocols::host_class_name(name) {
            return Some(class);
        }
        let class = clorus_syntax::protocols::class_name(name)?;
        let (namespace, simple) = class.rsplit_once('.')?;
        let var = Self::mangle_symbol(namespace, simple);
        (self.globals.contains_key(&var) || self.functions.contains_key(&var)).then_some(class)
    }

    /// `clorus_<ns>_<name>` with `.` and `-` mapped to `_`.
    pub(super) fn qualified_symbol(namespace: &str, name: &str) -> String {
        format!(
            "clorus_{}_{}",
            namespace.replace(['.', '-'], "_"),
            name.replace('-', "_")
        )
    }
}

/// Where a compile error is: the innermost call with a position around the
/// expression that raised it (an error outside any such call has none, and
/// is placed at its top-level form), and what in that call it is about.
#[derive(Debug, Clone)]
pub struct ErrorPlace {
    pub pos: Pos,
    pub subject: Option<ErrorSubject>,
    /// The file `pos` is in, when not the one whose form raised the error:
    /// a Rust call the bridge built after its form was compiled.
    pub file: Option<String>,
}

/// A symbol an error is about, to point at inside the call it is in, and
/// what to say there.
#[derive(Debug, Clone)]
pub struct ErrorSubject {
    pub symbol: String,
    pub label: Option<String>,
    /// When the error is that the symbol names nothing: the locals in scope
    /// where it is, to suggest the name likely meant.
    pub unresolved_among: Option<Vec<String>>,
    /// A suggestion the compiler already knows, shown as `help:`.
    pub help: Option<String>,
}

/// Where a def is: its line, column and file.
type DefPlace = (i64, i64, String);

/// A def's metadata as the text of its parameter lists (see
/// `ARGLISTS_TEXT`), and the rest of it.
fn split_arglists(mut entries: Vec<(Expr, Expr)>) -> (Option<String>, Vec<(Expr, Expr)>) {
    let at = entries.iter().position(|(k, v)| {
        matches!((k, v), (Expr::Keyword(k), Expr::String(_)) if k == clorus_syntax::ast::ARGLISTS_TEXT)
    });
    let text = at.map(|at| match entries.remove(at).1 {
        Expr::String(text) => text,
        _ => unreachable!("the entry found is a string"),
    });
    (text, entries)
}

/// A def's metadata as where it is defined (`:line`, `:column` and `:file`,
/// all given as constants), and the rest of it.
fn split_place(entries: &[(Expr, Expr)]) -> (Option<DefPlace>, Vec<(Expr, Expr)>) {
    let constant = |key: &str| {
        entries.iter().find_map(|(k, v)| match (k, v) {
            (Expr::Keyword(k), value) if k == key => Some(value),
            _ => None,
        })
    };
    let place = match (constant("line"), constant("column"), constant("file")) {
        (Some(Expr::Long(line)), Some(Expr::Long(column)), Some(Expr::String(file))) => {
            Some((*line, *column, file.clone()))
        }
        _ => None,
    };
    let is_place_key = |k: &Expr| matches!(k, Expr::Keyword(k) if place.is_some() && matches!(k.as_str(), "line" | "column" | "file"));
    let rest = entries.iter().filter(|(k, _)| !is_place_key(k)).cloned().collect();
    (place, rest)
}
