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

/// A JIT session that compiles and runs top-level forms in order.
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
            target,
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
    pub fn take_pending(&mut self, codegen: &mut CodeGen<'ctx>) -> Result<Vec<Form>, String> {
        self.add_pending(codegen)?;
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

    fn add_pending(&mut self, codegen: &mut CodeGen<'ctx>) -> Result<(), String> {
        if !codegen.has_definitions() {
            return Ok(());
        }
        // The Rust adapters this code calls are built and loaded first, so
        // their symbols resolve.
        codegen.prepare_rust_calls()?;
        let module = codegen.take_module(&format!("clorus_load_{}", self.modules.len()));
        if std::env::var_os("CLORUS_DUMP_IR").is_some() {
            use std::io::Write;
            if let Ok(mut file) =
                std::fs::OpenOptions::new().create(true).append(true).open("/tmp/clorus_dump.ll")
            {
                let _ = file.write_all(module.print_to_string().to_bytes());
            }
        }
        verify(&module)?;
        let cached = self.object_cache.as_ref().is_some_and(|cache| cache.prepare(&module));
        if !cached {
            module
                .run_passes(OPTIMIZATIONS, &self.target, inkwell::passes::PassBuilderOptions::create())
                .map_err(|e| format!("JIT: optimizing: {e}"))?;
        }
        self.check_externals_resolve(&module, codegen)?;
        self.engine.add_module(&module).map_err(|()| "JIT: module added twice".to_string())?;
        self.modules.push(module);
        self.module_ends.push(self.forms_loaded);
        Ok(())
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
        for (symbol, address) in clorus_runtime::keep_alive::runtime_symbols() {
            let name = std::ffi::CString::new(symbol).expect("a runtime symbol has no NUL");
            // SAFETY: LLVM copies the name; the address is a function of
            // this process, live for as long as it runs.
            unsafe { llvm_sys::support::LLVMAddSymbol(name.as_ptr(), address as *mut std::ffi::c_void) };
        }
    });
}
