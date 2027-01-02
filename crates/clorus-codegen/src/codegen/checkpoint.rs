//! Undoing a top-level form that failed to compile, so a session (a REPL)
//! goes on as if it had never been entered.

use std::collections::{HashMap, HashSet};

use inkwell::values::{FunctionValue, GlobalValue};

use super::symbols::Symbols;
use super::{CodeGen, ExceptionTarget, Local};
use crate::namespace_context::NamespaceContext;

/// What the compiler knew before a top-level form; see `CodeGen::checkpoint`.
pub struct Checkpoint<'ctx> {
    /// The functions the current module declared.
    declared: HashSet<String>,
    variables: HashMap<String, Local<'ctx>>,
    globals: Symbols<GlobalValue<'ctx>>,
    functions: Symbols<FunctionValue<'ctx>>,
    owned_entries: Symbols<FunctionValue<'ctx>>,
    function_signatures: HashMap<String, (usize, bool)>,
    raw_signatures: HashMap<String, super::primitives::RawSignature>,
    function_call_frames: Symbols<FunctionValue<'ctx>>,
    namespace: NamespaceContext,
    forward_declarations: HashSet<String>,
    function_exception_exits: HashMap<FunctionValue<'ctx>, ExceptionTarget<'ctx>>,
}

impl<'ctx> CodeGen<'ctx> {
    /// What the compiler knows now, before a top-level form, for `rollback`.
    /// The current module must hold declarations only (everything compiled
    /// so far handed to `take_module`), since a rollback discards it.
    pub fn checkpoint(&self) -> Result<Checkpoint<'ctx>, String> {
        if self.module.get_functions().any(|f| f.count_basic_blocks() > 0)
            || self.module.get_globals().any(|g| g.get_initializer().is_some())
        {
            return Err("a checkpoint needs a module with no definitions; take the module first".into());
        }
        Ok(Checkpoint {
            declared: self.module.get_functions().map(|f| symbol_name(f.get_name())).collect(),
            variables: self.variables.clone(),
            globals: self.globals.clone(),
            functions: self.functions.clone(),
            owned_entries: self.owned_entries.clone(),
            function_signatures: self.function_signatures.clone(),
            raw_signatures: self.raw_signatures.clone(),
            function_call_frames: self.function_call_frames.clone(),
            namespace: self.namespace.clone(),
            forward_declarations: self.forward_declarations.clone(),
            function_exception_exits: self.function_exception_exits.clone(),
        })
    }

    /// Forget everything compiled since `checkpoint`: its code (the current
    /// module, replaced by one declaring what it declared) and what the
    /// compiler learned from it. What earlier modules defined stays known
    /// (`finished_symbols`), since the session's engine holds it.
    pub fn rollback(&mut self, checkpoint: Checkpoint<'ctx>) {
        let name = symbol_name(self.module.get_name());
        let failed = std::mem::replace(&mut self.module, self.context.create_module(&name));
        // A function the form defined is dropped, unless it was declared
        // before (a `declare`d function the form went on to define).
        for function in failed.get_functions() {
            let symbol = symbol_name(function.get_name());
            if function.count_basic_blocks() == 0 || checkpoint.declared.contains(&symbol) {
                super::symbols::declare_like(&self.module, function);
            }
        }
        drop(failed);

        self.variables = checkpoint.variables;
        self.globals = checkpoint.globals;
        self.functions = checkpoint.functions;
        self.owned_entries = checkpoint.owned_entries;
        self.function_signatures = checkpoint.function_signatures;
        self.raw_signatures = checkpoint.raw_signatures;
        self.function_call_frames = checkpoint.function_call_frames;
        self.namespace = checkpoint.namespace;
        clorus_syntax::classes::set_namespace(&self.namespace.current);
        self.forward_declarations = checkpoint.forward_declarations;
        self.function_exception_exits = checkpoint.function_exception_exits;
        // The form may have failed anywhere inside a function or a loop.
        self.loop_context = None;
        self.owned_locals.clear();
        self.last_uses.clear();
        self.recur_barriers = 0;
        self.temporaries.clear();
        self.exception_handlers.clear();
        self.global_init_fn = None;
        self.global_init_block = None;
        self.builder.clear_insertion_position();
    }
}

fn symbol_name(name: &std::ffi::CStr) -> String {
    name.to_str().expect("LLVM symbol names are UTF-8").to_string()
}
