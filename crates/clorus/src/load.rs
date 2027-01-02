//! Loading a program the way Clojure loads it: top-level forms are compiled
//! and run in order in one JIT session, so compiling a form can use what the
//! forms before it defined, including at compile time, which is what macros
//! that run as code need.
//!
//! Forms compiled since the last flush share one LLVM module and run, in
//! order, at the next [`Loader::flush`]: before anything runs at compile
//! time, and at the end. Adding a module to the JIT has a fixed cost, so
//! this keeps a program to a few modules rather than one per form.

use clorus_codegen::CodeGen;
use clorus_runtime::value::Value;
use clorus_syntax::Expr;
use inkwell::execution_engine::ExecutionEngine;
use inkwell::module::Module;
use inkwell::targets::{CodeModel, RelocMode, Target, TargetMachine};
use inkwell::OptimizationLevel;

/// The IR optimizations each module gets before the JIT generates code for
/// it: the cheap ones that clean up what the compiler emits (locals kept
/// in registers, redundant loads and boxing folded away, branches
/// simplified), then the loop ones that matter for numeric code: work
/// that doesn't change in a loop moved out of it (`licm`, before and
/// after `loop-rotate` puts each loop's test at its end, the shape the
/// vectorizer takes), counters widened and their ranges known (`indvars`,
/// which removes the per-index int check where the counter can't leave
/// int's range), redundant
/// values removed across the loop (`gvn`), and, once that is cleaned up,
/// loops vectorized where that keeps their meaning (`loop-vectorize`, as
/// built code's are, so a loop runs as fast in the REPL as built).
///
/// Function passes only: an interprocedural pass (as `default<O2>` runs)
/// infers attributes of a module's functions that later modules' IR then
/// declares, so a module's IR would depend on whether the ones before it
/// were optimized or loaded from the cache, and the cache would miss on
/// every run. With the generated code cached (see `object_cache`) these
/// cost only when a module's code is new. `instcombine` stops after one
/// round, as in LLVM's own pipelines: checking that one was enough aborts
/// the process when it was not.
const OPTIMIZATIONS: &str = "function(sroa,early-cse,instcombine<no-verify-fixpoint>,simplifycfg,loop-mssa(licm,loop-rotate,licm),indvars,gvn,instcombine<no-verify-fixpoint>,simplifycfg,loop-vectorize,instcombine<no-verify-fixpoint>,simplifycfg)";

/// How hard the JIT works at generating machine code.
const CODE_GENERATION: OptimizationLevel = OptimizationLevel::Less;

/// Set (to anything but `0`) to check every object key recorded for a
/// standard library module against the one its IR gives, reporting any
/// that differ and using its IR's: what CI runs, so a recorded key is
/// never wrong unnoticed.
pub const CHECK_KEYS_ENV: &str = "CLORUS_CHECK_OBJECT_KEYS";

/// The object cache key a module was given, and its fingerprint: a hash of
/// the names it defines, in order. A repeated load gives each module the
/// same IR, so the same key; the fingerprint catches a module that is not
/// the one recorded, such as after the load split its modules elsewhere.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModuleKey {
    pub object: String,
    pub fingerprint: String,
}

impl ModuleKey {
    fn fingerprint_of(module: &Module) -> String {
        let mut hasher = blake3::Hasher::new();
        for function in module.get_functions().filter(|f| f.count_basic_blocks() > 0) {
            hasher.update(function.get_name().to_bytes());
            hasher.update(&[0]);
        }
        hasher.update(&[1]);
        for global in module.get_globals().filter(|g| g.get_initializer().is_some()) {
            hasher.update(global.get_name().to_bytes());
            hasher.update(&[0]);
        }
        hasher.finalize().to_hex()[..32].to_string()
    }
}

/// A JIT session that compiles and runs top-level forms in order.
pub(crate) use crate::object_cache::CachedObject;

pub struct Loader<'ctx> {
    engine: ExecutionEngine<'ctx>,
    /// Every module added so far. The engine owns their code, but later
    /// modules refer to their definitions, so they stay alive with it.
    modules: Vec<Module<'ctx>>,
    /// Wrappers of the forms compiled since the last flush, in order.
    pending: Vec<String>,
    /// External symbols already found in this process.
    resolved: std::collections::HashSet<String>,
    forms_loaded: usize,
    /// How many forms had been loaded when each module after the first was
    /// added, in order: where this session's modules end.
    module_ends: Vec<usize>,
    /// This machine, which the optimizations are for.
    target: TargetMachine,
    /// The object cache key of each module added, with its fingerprint
    /// (see `ModuleKey`), in order; None for one not keyed.
    module_keys: Vec<Option<ModuleKey>>,
    /// Keys recorded for the next modules to be added (see `expect_keys`).
    expected_keys: std::collections::VecDeque<ModuleKey>,
    /// Whether a recorded key is checked against the one its module's IR
    /// gives, as `CLORUS_CHECK_OBJECT_KEYS` asks (see `expect_keys`).
    check_keys: bool,
    /// How many modules have been added, the first included: each is
    /// named by its number, which is part of its IR and so of its key.
    modules_added: usize,
    /// The forms each module added after the first runs, in order.
    module_forms: Vec<Vec<String>>,
    /// Declared last: dropped after the engine, which uses it.
    object_cache: Option<crate::object_cache::ObjectCache>,
}

impl<'ctx> Loader<'ctx> {
    /// Start a session from what `codegen` has compiled so far: the runtime
    /// declarations, and any linked library bitcode.
    pub fn new(codegen: &mut CodeGen<'ctx>) -> Result<Self, String> {
        register_runtime_symbols();
        let first = codegen.take_module("clorus_load_0");
        verify(&first)?;
        let engine = first.create_jit_execution_engine(CODE_GENERATION).map_err(|e| format!("JIT error: {e}"))?;
        let object_cache = crate::object_cache::ObjectCache::attach(&engine, CODE_GENERATION, OPTIMIZATIONS);
        let target = host_target_machine()?;
        let mut loader = Loader {
            engine,
            modules: Vec::new(),
            pending: Vec::new(),
            resolved: Default::default(),
            forms_loaded: 0,
            module_ends: Vec::new(),
            module_keys: Vec::new(),
            expected_keys: Default::default(),
            check_keys: std::env::var_os(CHECK_KEYS_ENV).is_some_and(|v| !v.is_empty() && v != "0"),
            target,
            modules_added: 1,
            module_forms: Vec::new(),
            object_cache,
        };
        // The engine has made this process's symbols searchable.
        loader.check_externals_resolve(&first, codegen)?;
        loader.modules.push(first);
        Ok(loader)
    }

    /// Compile `expr`; it runs at the next flush, after the forms before it.
    pub fn load(&mut self, codegen: &mut CodeGen<'ctx>, expr: &Expr) -> Result<(), String> {
        self.forms_loaded += 1;
        let wrapper = codegen.wrap_in_function(expr, &format!("clorus_form_{}", self.forms_loaded))?;
        self.pending.push(wrapper.get_name().to_string_lossy().into_owned());
        Ok(())
    }

    /// How many forms have been loaded so far.
    pub fn forms_loaded(&self) -> usize {
        self.forms_loaded
    }

    /// How many forms had been loaded when each module was added, in order.
    /// The machine code cache is keyed by module, so code loaded again
    /// reuses it only when its modules end where they ended before.
    pub fn module_ends(&self) -> &[usize] {
        &self.module_ends
    }

    /// The object cache key of each module added, in order (see
    /// `expect_keys`).
    pub fn module_keys(&self) -> &[Option<ModuleKey>] {
        &self.module_keys
    }

    /// The keys `module_keys` gave for the modules a load added, for the
    /// next modules to be added when the same load is repeated: a module
    /// whose fingerprint matches its recorded one is keyed by it without
    /// hashing its IR, and one whose does not, as usual. An empty list
    /// stops using recorded keys. Returns how many of those expected before
    /// were not used.
    pub fn expect_keys(&mut self, keys: Vec<ModuleKey>) -> usize {
        std::mem::replace(&mut self.expected_keys, keys.into()).len()
    }

    /// Whether recorded keys are checked (see `CHECK_KEYS_ENV`).
    pub fn checks_keys(&self) -> bool {
        self.check_keys
    }

    /// Forget the forms compiled since the last flush without running them
    /// (their code was discarded; see `CodeGen::rollback`).
    pub fn discard_pending(&mut self) {
        self.pending.clear();
    }

    /// Add what has been compiled since the last flush to the session and
    /// run the pending forms in order. Returns what the last of them
    /// evaluates to (nil when none was pending). An exception no form caught
    /// ends the load, as in Clojure.
    ///
    /// Within a `Program`, use `Program::flush`, which runs the forms with
    /// nothing borrowed.
    pub fn flush(&mut self, codegen: &mut CodeGen<'ctx>) -> Result<Owned, String> {
        let forms = self.take_pending(codegen)?;
        run_forms(&forms)
    }

    /// Add what has been compiled since the last flush to the session, and
    /// take the pending forms, compiled, to run in order (`run_forms`).
    /// The Rust adapters their code calls are built first.
    pub fn take_pending(&mut self, codegen: &mut CodeGen<'ctx>) -> Result<Vec<Form>, String> {
        self.take_pending_binding(codegen, Binding::Now)
    }

    /// `take_pending`, the Rust adapters their code calls built as
    /// `binding` says.
    pub fn take_pending_binding(&mut self, codegen: &mut CodeGen<'ctx>, binding: Binding) -> Result<Vec<Form>, String> {
        self.add_pending(codegen, binding)?;
        std::mem::take(&mut self.pending).iter().map(|symbol| self.function::<Form>(symbol)).collect()
    }

    /// The value of the global `symbol` (a var's root), as the forms run so
    /// far have left it. Borrowed: the global keeps its reference.
    pub fn global_value(&self, symbol: &str) -> Option<*mut clorus_runtime::value::Value> {
        // MCJIT looks any symbol up by name, a global's as a function's.
        let address = self.engine.get_function_address(symbol).ok()?;
        // SAFETY: Clorus globals hold a `Value*`.
        Some(unsafe { *(address as *const *mut clorus_runtime::value::Value) })
    }

    /// The compiled function `symbol`, as `F`, which the caller chooses to
    /// match the signature it was compiled with.
    pub fn function<F: Copy>(&self, symbol: &str) -> Result<F, String> {
        let address = self
            .engine
            .get_function_address(symbol)
            .map_err(|e| format!("JIT: {symbol}: {e:?}"))?;
        assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<usize>());
        // SAFETY: `symbol` was compiled with the signature `F` names; the
        // caller chooses `F` to match what it compiled.
        Ok(unsafe { std::mem::transmute_copy(&address) })
    }

    fn add_pending(&mut self, codegen: &mut CodeGen<'ctx>, binding: Binding) -> Result<(), String> {
        if !codegen.has_definitions() {
            return Ok(());
        }
        // The Rust adapters this code calls are built and loaded first, so
        // their symbols resolve; or, at a flush only so a macro can run,
        // each one no bridge has yet is bound when it is first called.
        if binding == Binding::Now {
            codegen.prepare_rust_calls()?;
        }
        let module = codegen.take_module(&format!("clorus_load_{}", self.modules_added));
        if binding == Binding::AtFirstCall && !bind_at_first_call(&module, codegen) {
            codegen.prepare_rust_calls()?;
        }
        if std::env::var_os("CLORUS_DUMP_IR").is_some() {
            use std::io::Write;
            if let Ok(mut file) =
                std::fs::OpenOptions::new().create(true).append(true).open("/tmp/clorus_dump.ll")
            {
                let _ = file.write_all(module.print_to_string().to_bytes());
            }
        }
        // A module a recorded key finds the object of is the one verified
        // and compiled when the key was made: its IR is not used again.
        let expected = self.expected_keys.pop_front();
        let fingerprint = ModuleKey::fingerprint_of(&module);
        let cached = match (&self.object_cache, expected) {
            (Some(cache), Some(key)) if self.check_keys && key.fingerprint == fingerprint => {
                verify(&module)?;
                let cached = cache.prepare(&module);
                let hashed = cache.key(&module);
                if hashed.as_deref() != Some(key.object.as_str()) {
                    eprintln!(
                        "clorus: the object key recorded for module {} ({}) is not the one its IR gives ({}); using its IR's",
                        self.modules_added,
                        key.object,
                        hashed.as_deref().unwrap_or("none"),
                    );
                }
                cached
            }
            (Some(cache), Some(key)) if key.fingerprint == fingerprint && cache.prepare_named(&module, &key.object) => true,
            (Some(cache), _) => {
                verify(&module)?;
                cache.prepare(&module)
            }
            (None, _) => {
                verify(&module)?;
                false
            }
        };
        let key = self.object_cache.as_ref().and_then(|cache| cache.key(&module));
        self.module_keys.push(key.map(|object| ModuleKey { object, fingerprint }));
        if !cached {
            module
                .run_passes(OPTIMIZATIONS, &self.target, inkwell::passes::PassBuilderOptions::create())
                .map_err(|e| format!("JIT: optimizing: {e}"))?;
        }
        self.check_externals_resolve(&module, codegen)?;
        self.engine.add_module(&module).map_err(|()| "JIT: module added twice".to_string())?;
        self.modules.push(module);
        self.added(self.pending.clone());
        Ok(())
    }

    /// Note a module added, whose forms are `forms`.
    fn added(&mut self, forms: Vec<String>) {
        self.modules_added += 1;
        self.module_ends.push(self.forms_loaded);
        self.module_forms.push(forms);
    }

    /// The forms each module added after the first runs, in order.
    pub fn module_forms(&self) -> &[Vec<String>] {
        &self.module_forms
    }

    /// The cached machine code of every module `keys` names, read; none
    /// unless all of it is cached (see `add_cached_module`).
    pub(crate) fn read_objects(&self, keys: &[ModuleKey]) -> Option<Vec<CachedObject>> {
        let cache = self.object_cache.as_ref()?;
        keys.iter().map(|key| cache.read(&key.object)).collect()
    }

    /// Add the module `key` names from `object`, its machine code, with no
    /// IR: one whose compiler state was restored (`CodeGen::restore`).
    /// Its forms, `forms`, are returned to run in order, as a flush's are.
    pub(crate) fn add_cached_module(&mut self, key: &ModuleKey, object: CachedObject, forms: &[String]) -> Result<Vec<Form>, String> {
        object.add_to(&self.engine);
        self.forms_loaded += forms.len();
        self.module_keys.push(Some(key.clone()));
        self.added(forms.to_vec());
        forms.iter().map(|symbol| self.function::<Form>(symbol)).collect()
    }

    /// Every function `module` only declares must be defined by a module
    /// loaded before it or resolve in this process, as the JIT resolves it:
    /// one that does neither would be called at address 0.
    fn check_externals_resolve(&mut self, module: &Module, codegen: &CodeGen) -> Result<(), String> {
        let mut unresolved = Vec::new();
        for function in module.get_functions().filter(|f| f.count_basic_blocks() == 0) {
            let name = function.get_name().to_string_lossy();
            if name.starts_with("llvm.") || codegen.defines_symbol(&name) || self.resolved.contains(&*name) {
                continue;
            }
            if inkwell::support::search_for_address_of_symbol(&name).is_some() {
                self.resolved.insert(name.into_owned());
            } else {
                unresolved.push(name.into_owned());
            }
        }
        if unresolved.is_empty() {
            Ok(())
        } else {
            Err(format!("JIT: no definition for external function(s): {}", unresolved.join(", ")))
        }
    }
}

/// A top-level form, compiled: called, it returns the form's value.
pub type Form = unsafe extern "C" fn() -> *mut u8;

/// When the Rust adapters code calls are built, as the code is added to
/// the session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Binding {
    /// Before the code is added: their symbols resolve as it is, and a
    /// call the bridge cannot build is the load's error there.
    Now,
    /// When one is first called, for code that runs only so the forms
    /// after it compile (so a macro can run): most such code defines
    /// functions and calls no Rust, and building the bridge once for
    /// every form a macro expands would build it once a form.
    AtFirstCall,
}

thread_local! {
    /// Why a Rust adapter could not be bound on its first call, as the
    /// load reports it (see `take_unbound`).
    static UNBOUND: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Why a Rust adapter code called could not be bound since this was last
/// asked, if one could not: the bridge could not build it.
pub fn take_unbound() -> Option<String> {
    UNBOUND.with(|unbound| unbound.borrow_mut().take())
}

/// The function binding an adapter on its first call: builds the adapters
/// the running program calls (see `Program::prepare_rust`) unless one with
/// this name is loaded, then the adapter's address; null when it cannot
/// be built, saying why (`UNBOUND`).
extern "C" fn clorus_jit_bind_adapter(name: *const std::ffi::c_char) -> *mut std::ffi::c_void {
    // SAFETY: the stub passes its adapter's name, a NUL-terminated constant.
    let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy();
    let found = || inkwell::support::search_for_address_of_symbol(&name).map(|address| address as *mut std::ffi::c_void);
    if let Some(address) = found() {
        return address;
    }
    let why = match crate::program::prepare_rust() {
        Ok(()) => match found() {
            Some(address) => return address,
            None => format!("{name}: the Rust bridge was built without this adapter"),
        },
        Err(message) => message,
    };
    UNBOUND.with(|unbound| unbound.borrow_mut().get_or_insert(why).clone());
    std::ptr::null_mut()
}

/// What a call of an adapter that could not be bound returns: the error
/// why, raised.
extern "C" fn clorus_jit_unbound_adapter(name: *const std::ffi::c_char) -> *mut Value {
    // SAFETY: as in `clorus_jit_bind_adapter`.
    let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy();
    let why = UNBOUND.with(|unbound| unbound.borrow().clone()).unwrap_or_else(|| format!("{name} could not be built"));
    clorus_runtime::error::raise(clorus_runtime::error::Kind::Compile, &why)
}

/// Turn each Rust adapter `module` declares that no loaded bridge defines
/// into a stub of the module's own, which binds it on its first call
/// (`clorus_jit_bind_adapter`) and calls it, as a dynamic linker's lazy
/// binding does: the address found is kept, so later calls cost a load
/// and a branch. False, changing nothing, when one returns no value (which
/// a failed binding could not be returned as).
fn bind_at_first_call(module: &Module<'_>, codegen: &CodeGen<'_>) -> bool {
    use inkwell::module::Linkage;
    use inkwell::values::{BasicMetadataValueEnum, BasicValue};
    let unbound: Vec<_> = module
        .get_functions()
        .filter(|f| f.count_basic_blocks() == 0)
        .filter(|f| {
            let name = f.get_name().to_string_lossy();
            codegen.is_rust_adapter(&name) && inkwell::support::search_for_address_of_symbol(&name).is_none()
        })
        .collect();
    if unbound.is_empty() {
        return true;
    }
    if unbound.iter().any(|f| !f.get_type().get_return_type().is_some_and(|ty| ty.is_pointer_type())) {
        return false;
    }
    let context = module.get_context();
    let ptr = context.ptr_type(inkwell::AddressSpace::default());
    let declare = |name: &str| {
        module.get_function(name).unwrap_or_else(|| module.add_function(name, ptr.fn_type(&[ptr.into()], false), None))
    };
    let bind = declare("clorus_jit_bind_adapter");
    let failed = declare("clorus_jit_unbound_adapter");
    let builder = context.create_builder();
    for function in unbound {
        let name = function.get_name().to_string_lossy().into_owned();
        function.as_global_value().set_name(&format!("{name}.bind"));
        function.set_linkage(Linkage::Internal);
        let slot = module.add_global(ptr, None, &format!("{name}.bound"));
        slot.set_linkage(Linkage::Internal);
        slot.set_initializer(&ptr.const_null());
        let entry = context.append_basic_block(function, "entry");
        let binding = context.append_basic_block(function, "bind");
        let bound = context.append_basic_block(function, "bound");
        let calling = context.append_basic_block(function, "call");
        let failing = context.append_basic_block(function, "failed");
        let build = || -> Result<(), inkwell::builder::BuilderError> {
            builder.position_at_end(entry);
            let known = builder.build_load(ptr, slot.as_pointer_value(), "known")?.into_pointer_value();
            let load = known.as_instruction_value().expect("a load is an instruction");
            load.set_atomic_ordering(inkwell::AtomicOrdering::Monotonic).expect("a load may be atomic");
            load.set_alignment(8).expect("a load has an alignment");
            let unknown = builder.build_is_null(known, "unknown")?;
            builder.build_conditional_branch(unknown, binding, calling)?;

            builder.position_at_end(binding);
            let symbol = builder.build_global_string_ptr(&name, &format!("{name}.name"))?.as_pointer_value();
            let found = builder
                .build_call(bind, &[symbol.into()], "found")?
                .try_as_basic_value()
                .left()
                .expect("binding returns an address")
                .into_pointer_value();
            let missing = builder.build_is_null(found, "missing")?;
            builder.build_conditional_branch(missing, failing, bound)?;

            builder.position_at_end(bound);
            let store = builder.build_store(slot.as_pointer_value(), found)?;
            store.set_atomic_ordering(inkwell::AtomicOrdering::Monotonic).expect("a store may be atomic");
            store.set_alignment(8).expect("a store has an alignment");
            builder.build_unconditional_branch(calling)?;

            builder.position_at_end(calling);
            let target = builder.build_phi(ptr, "adapter")?;
            target.add_incoming(&[(&known, entry), (&found, bound)]);
            let arguments: Vec<BasicMetadataValueEnum> = function.get_param_iter().map(Into::into).collect();
            let result = builder.build_indirect_call(function.get_type(), target.as_basic_value().into_pointer_value(), &arguments, "result")?;
            builder.build_return(Some(&result.try_as_basic_value().left().expect("an adapter returns a value")))?;

            builder.position_at_end(failing);
            let raised = builder.build_call(failed, &[symbol.into()], "raised")?.try_as_basic_value().left().expect("returns a value");
            builder.build_return(Some(&raised))?;
            Ok(())
        };
        build().expect("the stub's instructions are well formed");
    }
    true
}

/// Run `forms` in order. Returns what the last evaluates to (nil when there
/// is none); an exception nothing caught ends the run, as in Clojure.
pub fn run_forms(forms: &[Form]) -> Result<Owned, String> {
    unsafe { Owned::new(run_forms_raw(forms)) }.into_result()
}

/// Run `forms` in order: what the last evaluates to (nil when there is
/// none), or the exception one raised, which ends the run; owned.
pub fn run_forms_raw(forms: &[Form]) -> *mut Value {
    let mut result: *mut Value = std::ptr::null_mut();
    for form in forms {
        unsafe { clorus_runtime::value::clorus_release(result) };
        // SAFETY: each is a compiled top-level form, which takes nothing.
        result = unsafe { form() } as *mut Value;
        if unsafe { clorus_runtime::value::clorus_is_exception(result) } {
            break;
        }
    }
    result
}

/// A value compiled code returned, which this holds a reference to and
/// releases when dropped.
pub struct Owned(*mut Value);

impl Owned {
    /// Take the reference to `value` the caller holds (null is nil).
    ///
    /// # Safety
    ///
    /// `value` is null or a live value, and the caller's reference to it
    /// is this one's from now on: it is released when this is dropped (see the runtime's [calling convention](clorus_runtime#calling-convention)).
    pub unsafe fn new(value: *mut Value) -> Self {
        Owned(value)
    }

    /// The value as `pr-str` prints it.
    pub fn printed(&self) -> String {
        unsafe { printed(self.0) }
    }

    pub fn as_ptr(&self) -> *mut Value {
        self.0
    }

    /// The value, or an error naming the exception it is (one nothing
    /// caught).
    pub fn into_result(self) -> Result<Owned, String> {
        if unsafe { clorus_runtime::value::clorus_is_exception(self.0) } {
            return Err(unsafe { clorus_runtime::trace::report(self.0) });
        }
        Ok(self)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { clorus_runtime::value::clorus_release(self.0) };
    }
}

/// A value as `pr-str` prints it.
///
/// # Safety
///
/// `value` is null or a live value, borrowed (see the runtime's [calling convention](clorus_runtime#calling-convention)).
pub unsafe fn printed(value: *mut clorus_runtime::value::Value) -> String {
    let rendered = unsafe { clorus_runtime::string::clorus_pr_str(value) };
    if rendered.is_null() {
        return "nil".to_string();
    }
    let text = unsafe { (*rendered).as_string().to_string() };
    unsafe { clorus_runtime::value::clorus_release(rendered) };
    text
}

/// A target machine for this host, as the JIT generates code for it.
fn host_target_machine() -> Result<TargetMachine, String> {
    let triple = TargetMachine::get_default_triple();
    let target = Target::from_triple(&triple).map_err(|e| format!("JIT: {e}"))?;
    target
        .create_target_machine(
            &triple,
            &TargetMachine::get_host_cpu_name().to_string_lossy(),
            &TargetMachine::get_host_cpu_features().to_string_lossy(),
            CODE_GENERATION,
            RelocMode::Default,
            CodeModel::JITDefault,
        )
        .ok_or_else(|| "JIT: no target machine for this host".to_string())
}

fn verify(module: &Module) -> Result<(), String> {
    CodeGen::verify_module(module)
}

/// Map every runtime function the JIT's code calls to its address, once per
/// process, as LLVM looks a symbol up there before searching the process.
/// The process search finds an executable's own functions on macOS, but on
/// Linux only in one linked to export them (`-rdynamic`); mapped, they
/// resolve alike in any binary embedding the JIT, its tests included.
fn register_runtime_symbols() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        // And the functions binding a Rust adapter on its first call.
        let binding: [(&'static str, *const ()); 2] = [
            ("clorus_jit_bind_adapter", clorus_jit_bind_adapter as *const ()),
            ("clorus_jit_unbound_adapter", clorus_jit_unbound_adapter as *const ()),
        ];
        for (symbol, address) in clorus_runtime::keep_alive::runtime_symbols().into_iter().chain(binding) {
            let name = std::ffi::CString::new(symbol).expect("a runtime symbol has no NUL");
            // SAFETY: LLVM copies the name; the address is a function of
            // this process, live for as long as it runs.
            unsafe { llvm_sys::support::LLVMAddSymbol(name.as_ptr(), address as *mut std::ffi::c_void) };
        }
    });
}
