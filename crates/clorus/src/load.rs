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
use inkwell::OptimizationLevel;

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
}

impl<'ctx> Loader<'ctx> {
    /// Start a session from what `codegen` has compiled so far: the runtime
    /// declarations, and any linked library bitcode.
    pub fn new(codegen: &mut CodeGen<'ctx>) -> Result<Self, String> {
        let first = codegen.take_module("clorus_load_0");
        verify(&first)?;
        let engine = first
            .create_jit_execution_engine(OptimizationLevel::None)
            .map_err(|e| format!("JIT error: {e}"))?;
        let mut loader = Loader {
            engine,
            modules: Vec::new(),
            pending: Vec::new(),
            resolved: Default::default(),
            forms_loaded: 0,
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

    /// Forget the forms compiled since the last flush without running them
    /// (their code was discarded; see `CodeGen::rollback`).
    pub fn discard_pending(&mut self) {
        self.pending.clear();
    }

    /// Add what has been compiled since the last flush to the session and
    /// run the pending forms in order. Returns what the last of them
    /// evaluates to (nil when none was pending). An exception no form caught
    /// ends the load, as in Clojure.
    pub fn flush(&mut self, codegen: &mut CodeGen<'ctx>) -> Result<Owned, String> {
        self.add_pending(codegen)?;
        let mut result = Owned::new(std::ptr::null_mut());
        for symbol in std::mem::take(&mut self.pending) {
            let value = self.call(&symbol, |form: unsafe extern "C" fn() -> *mut u8| unsafe { form() })?;
            result = Owned::new(value as *mut Value).into_result()?;
        }
        Ok(result)
    }

    /// The value of the global `symbol` (a var's root), as the forms run so
    /// far have left it. Borrowed: the global keeps its reference.
    pub fn global_value(&self, symbol: &str) -> Option<*mut clorus_runtime::value::Value> {
        // MCJIT looks any symbol up by name, a global's as a function's.
        let address = self.engine.get_function_address(symbol).ok()?;
        // SAFETY: Clorus globals hold a `Value*`.
        Some(unsafe { *(address as *const *mut clorus_runtime::value::Value) })
    }

    /// Flush, then call `symbol` (such as the program's entry point, or a
    /// library's initializer) with `call`.
    pub fn run<F: Copy, R>(
        &mut self,
        codegen: &mut CodeGen<'ctx>,
        symbol: &str,
        call: impl FnOnce(F) -> R,
    ) -> Result<R, String> {
        self.flush(codegen)?;
        self.call(symbol, call)
    }

    fn call<F: Copy, R>(&self, symbol: &str, call: impl FnOnce(F) -> R) -> Result<R, String> {
        let address = self
            .engine
            .get_function_address(symbol)
            .map_err(|e| format!("JIT: {symbol}: {e:?}"))?;
        assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<usize>());
        // SAFETY: `symbol` was compiled with the signature `F` names; the
        // caller chooses `F` to match what it compiled.
        let function: F = unsafe { std::mem::transmute_copy(&address) };
        Ok(call(function))
    }

    fn add_pending(&mut self, codegen: &mut CodeGen<'ctx>) -> Result<(), String> {
        if !codegen.has_definitions() {
            return Ok(());
        }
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
        self.check_externals_resolve(&module, codegen)?;
        self.engine.add_module(&module).map_err(|()| "JIT: module added twice".to_string())?;
        self.modules.push(module);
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

/// A value compiled code returned, which this holds a reference to and
/// releases when dropped.
pub struct Owned(*mut Value);

impl Owned {
    /// Take the reference to `value` the caller holds (null is nil).
    pub fn new(value: *mut Value) -> Self {
        Owned(value)
    }

    pub fn as_ptr(&self) -> *mut Value {
        self.0
    }

    /// The value, or an error naming the exception it is (one nothing
    /// caught).
    pub fn into_result(self) -> Result<Owned, String> {
        if clorus_runtime::value::clorus_is_exception(self.0) {
            let payload = clorus_runtime::value::clorus_exception_payload(self.0);
            return Err(format!("Uncaught exception: {}", printed(payload)));
        }
        Ok(self)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        clorus_runtime::value::clorus_release(self.0);
    }
}

/// A value as `pr-str` prints it.
pub fn printed(value: *mut clorus_runtime::value::Value) -> String {
    let rendered = clorus_runtime::string::clorus_pr_str(value);
    if rendered.is_null() {
        return "nil".to_string();
    }
    let text = unsafe { (*rendered).as_string().to_string() };
    clorus_runtime::value::clorus_release(rendered);
    text
}

fn verify(module: &Module) -> Result<(), String> {
    module.verify().map_err(|error| {
        format!("internal compiler error: invalid LLVM IR\n{}", error.to_string().trim_end())
    })
}

