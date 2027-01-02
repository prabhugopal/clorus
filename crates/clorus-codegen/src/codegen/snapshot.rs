//! What the compiler knows after the modules compiled so far, kept with
//! their machine code so a later process can compile against them without
//! compiling them again: each table as it is, its LLVM functions and
//! globals by symbol name, and a module declaring them.
//!
//! Only what lasts between top-level forms is kept. What a form uses while
//! it is compiled (its locals, loop, temporaries, handlers) must be empty
//! when the snapshot is taken, or there is none.

use std::collections::{HashMap, HashSet};

use inkwell::memory_buffer::MemoryBuffer;
use inkwell::module::Module;
use inkwell::values::{FunctionValue, GlobalValue};
use serde::{Deserialize, Serialize};

use super::inlining::RecordFn;
use super::primitives::RawSignature;
use super::records::RecordType;
use super::symbols::{Linkable, Symbols};
use super::CodeGen;
use crate::namespace_context::NamespaceContext;
use clorus_syntax::ast::Expr;

/// The compiler's lasting tables, with no LLVM handles.
#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    /// Bitcode of a module declaring every function and global below.
    declarations: Vec<u8>,
    /// The module being compiled, as it was: declarations only, those the
    /// modules before it made, which every module begins with.
    current: Vec<u8>,
    current_name: String,
    globals: Vec<(String, String)>,
    functions: Vec<(String, String)>,
    owned_entries: Vec<(String, String)>,
    function_call_frames: Vec<(String, String)>,
    function_signatures: HashMap<String, (usize, bool)>,
    raw_signatures: HashMap<String, RawSignature>,
    constants: HashMap<String, Expr>,
    record_types: Vec<RecordType>,
    record_names: HashMap<String, usize>,
    record_prototypes: HashMap<String, usize>,
    record_fns: HashMap<String, RecordFn>,
    rust_trait_types: HashMap<String, Vec<String>>,
    namespace: NamespaceContext,
    lambda_counter: usize,
    forward_declarations: HashSet<String>,
    finished_symbols: HashSet<String>,
}

fn names<'ctx, V: Linkable<'ctx> + super::symbols::Named>(symbols: &Symbols<V>) -> Vec<(String, String)> {
    let mut names: Vec<(String, String)> = symbols.iter().map(|(name, value)| (name.clone(), value.symbol())).collect();
    names.sort();
    names
}

impl<'ctx> CodeGen<'ctx> {
    /// A snapshot of what the compiler knows, between top-level forms with
    /// everything compiled handed to `take_module`.
    pub fn snapshot(&self) -> Result<Snapshot, String> {
        if self.module.get_functions().any(|f| f.count_basic_blocks() > 0)
            || self.module.get_globals().any(|g| g.get_initializer().is_some())
        {
            return Err("a snapshot needs a module with no definitions; take the module first".into());
        }
        let in_a_form = !self.variables.is_empty()
            || self.loop_context.is_some()
            || !self.owned_locals.is_empty()
            || !self.temporaries.is_empty()
            || !self.exception_handlers.is_empty()
            || !self.unchecked_accesses.is_empty()
            || self.global_init_fn.is_some()
            || !self.rust_calls.is_empty()
            || !self.rust_calls_new.is_empty()
            || !self.returned_calls.is_empty();
        if in_a_form {
            return Err("a snapshot is taken between forms, with no Rust calls".into());
        }
        let declarations = self.context.create_module("clorus_snapshot");
        for (_, function) in self.functions.iter().chain(self.owned_entries.iter()).chain(self.function_call_frames.iter()) {
            function.in_module(&declarations);
        }
        for (_, global) in self.globals.iter() {
            global.in_module(&declarations);
        }
        Ok(Snapshot {
            declarations: declarations.write_bitcode_to_memory().as_slice().to_vec(),
            current: self.module.write_bitcode_to_memory().as_slice().to_vec(),
            current_name: self.module.get_name().to_string_lossy().into_owned(),
            globals: names(&self.globals),
            functions: names(&self.functions),
            owned_entries: names(&self.owned_entries),
            function_call_frames: names(&self.function_call_frames),
            function_signatures: self.function_signatures.clone(),
            raw_signatures: self.raw_signatures.clone(),
            constants: self.constants.clone(),
            record_types: self.record_types.clone(),
            record_names: self.record_names.clone(),
            record_prototypes: self.record_prototypes.clone(),
            record_fns: self.record_fns.clone(),
            rust_trait_types: self.rust_trait_types.clone(),
            namespace: self.namespace.clone(),
            lambda_counter: self.lambda_counter,
            forward_declarations: self.forward_declarations.clone(),
            finished_symbols: self.finished_symbols.clone(),
        })
    }

    /// Know what `snapshot` knew, in place of what this compiler knows: one
    /// that has compiled nothing yet of what it covers. Its code is not
    /// compiled again; the JIT must be given the machine code it was made
    /// with. Nothing changes when it fails.
    pub fn restore(&mut self, snapshot: Snapshot) -> Result<(), String> {
        let buffer = MemoryBuffer::create_from_memory_range_copy(&snapshot.declarations, "clorus_snapshot");
        let declarations = Module::parse_bitcode_from_buffer(&buffer, self.context)
            .map_err(|e| format!("a snapshot's declarations: {e}"))?;
        let buffer = MemoryBuffer::create_from_memory_range_copy(&snapshot.current, &snapshot.current_name);
        let current = Module::parse_bitcode_from_buffer(&buffer, self.context)
            .map_err(|e| format!("a snapshot's module: {e}"))?;
        let functions = |names: &[(String, String)]| -> Result<Vec<(String, FunctionValue<'ctx>)>, String> {
            names
                .iter()
                .map(|(name, symbol)| match declarations.get_function(symbol) {
                    Some(function) => Ok((name.clone(), function)),
                    None => Err(format!("a snapshot declares no function {symbol}")),
                })
                .collect()
        };
        let (functions_, owned_entries, call_frames) =
            (functions(&snapshot.functions)?, functions(&snapshot.owned_entries)?, functions(&snapshot.function_call_frames)?);
        let globals: Vec<(String, GlobalValue<'ctx>)> = snapshot
            .globals
            .iter()
            .map(|(name, symbol)| match declarations.get_global(symbol) {
                Some(global) => Ok((name.clone(), global)),
                None => Err(format!("a snapshot declares no global {symbol}")),
            })
            .collect::<Result<_, String>>()?;
        for (name, function) in functions_ {
            self.functions.insert(name, function);
        }
        for (name, function) in owned_entries {
            self.owned_entries.insert(name, function);
        }
        for (name, function) in call_frames {
            self.function_call_frames.insert(name, function);
        }
        for (name, global) in globals {
            self.globals.insert(name, global);
        }
        self.function_signatures = snapshot.function_signatures;
        self.raw_signatures = snapshot.raw_signatures;
        self.constants = snapshot.constants;
        self.record_types = snapshot.record_types;
        self.record_names = snapshot.record_names;
        self.record_prototypes = snapshot.record_prototypes;
        self.record_fns = snapshot.record_fns;
        self.rust_trait_types = snapshot.rust_trait_types;
        self.namespace = snapshot.namespace;
        self.lambda_counter = snapshot.lambda_counter;
        self.forward_declarations = snapshot.forward_declarations;
        self.finished_symbols = snapshot.finished_symbols;
        // Read back, a module is named after its buffer; its name is part
        // of its IR.
        current.set_name(&snapshot.current_name);
        self.module = current;
        self.interfaces.push(declarations);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clorus_syntax::parse;
    use inkwell::context::Context;

    /// The functions `codegen`'s current module defines, and declares.
    fn functions(codegen: &CodeGen<'_>) -> (Vec<String>, Vec<String>) {
        let (mut defined, mut declared) = (Vec::new(), Vec::new());
        for function in codegen.module.get_functions() {
            let name = function.get_name().to_string_lossy().into_owned();
            if function.count_basic_blocks() > 0 { defined.push(name) } else { declared.push(name) }
        }
        (defined, declared)
    }

    #[test]
    fn a_restored_compiler_compiles_against_what_it_restored() {
        let context = Context::create();
        let mut first = CodeGen::new(&context, "first");
        let forms = clorus_syntax::parse_and_expand("(defn twice [^long x] (* 2 x)) (defn add [a b] (+ a b)) (def base 40)").unwrap();
        for (i, form) in forms.iter().enumerate() {
            first.wrap_in_function(form, &format!("form_{i}")).unwrap();
        }
        let _compiled = first.take_module("next");
        let snapshot = first.snapshot().unwrap();
        // Written and read back, as the standard library's cache keeps it.
        let snapshot: Snapshot = bincode::deserialize(&bincode::serialize(&snapshot).unwrap()).unwrap();

        let call = clorus_syntax::parse_and_expand("(add (twice base) 2)").unwrap();
        let mut compiled = Vec::new();
        for codegen in [&mut first, &mut CodeGen::new(&context, "second")] {
            if codegen.module.get_name().to_str() == Ok("second") {
                codegen.restore(bincode::deserialize(&bincode::serialize(&snapshot).unwrap()).unwrap()).unwrap();
            }
            codegen.wrap_in_function(&call[0], "call").unwrap();
            // Named apart: the module's ID and source file name.
            let ir = codegen.module.print_to_string().to_string();
            let body: Vec<&str> = ir.lines().filter(|l| !l.starts_with("; ModuleID") && !l.starts_with("source_filename")).collect();
            compiled.push((body.join("\n"), functions(codegen)));
        }
        // The same module, word for word: the restored compiler calls the
        // definitions it restored, the raw `^long` entry and the var, as
        // the one that compiled them does.
        assert_eq!(compiled[0].0, compiled[1].0);
        let (defined, declared) = &compiled[1].1;
        assert_eq!(defined, &vec!["call".to_string()]);
        assert!(declared.iter().any(|f| f.contains("twice")), "{declared:?}");
    }

    #[test]
    fn a_snapshot_is_taken_between_forms_only() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");
        codegen.wrap_in_function(&parse("(defn f [] 1)").unwrap()[0], "form").unwrap();
        // Its definitions are not yet handed on.
        assert!(codegen.snapshot().is_err());
        let _compiled = codegen.take_module("next");
        assert!(codegen.snapshot().is_ok());
    }

    #[test]
    fn a_snapshot_that_does_not_match_its_declarations_changes_nothing() {
        let context = Context::create();
        let mut first = CodeGen::new(&context, "first");
        first.wrap_in_function(&parse("(defn f [] 1)").unwrap()[0], "form").unwrap();
        let _compiled = first.take_module("next");
        let mut snapshot = first.snapshot().unwrap();
        snapshot.functions.push(("missing".into(), "no_such_symbol".into()));
        let mut second = CodeGen::new(&context, "second");
        let before = second.module.print_to_string().to_string();
        assert!(second.restore(snapshot).is_err());
        assert!(second.functions.iter().next().is_none());
        assert_eq!(second.module.print_to_string().to_string(), before);
    }
}
