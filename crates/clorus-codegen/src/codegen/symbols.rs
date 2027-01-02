//! Definitions that outlive the LLVM module they were compiled into.
//!
//! A program can be compiled into one module, or loaded form by form with
//! each top-level form in a module of its own, as Clojure loads a file
//! (see [`CodeGen::take_module`]). A later module refers to what an earlier
//! one defined by declaring it under the same symbol, and the JIT links the
//! two by name. [`Symbols`] keeps the definitions and hands each out as
//! seen from the module being compiled.

use std::collections::HashMap;

use inkwell::attributes::AttributeLoc;
use inkwell::module::Module;
use inkwell::types::BasicTypeEnum;
use inkwell::values::{FunctionValue, GlobalValue};

/// An LLVM function or global that can be referred to from another module.
pub(super) trait Linkable<'ctx>: Copy {
    /// This definition as seen from `module`: itself when it is in
    /// `module`, else a declaration of the same symbol there.
    fn in_module(self, module: &Module<'ctx>) -> Self;
}

impl<'ctx> Linkable<'ctx> for FunctionValue<'ctx> {
    fn in_module(self, module: &Module<'ctx>) -> Self {
        let name = self.get_name().to_str().expect("LLVM symbol names are UTF-8");
        module.get_function(name).unwrap_or_else(|| declare_like(module, self))
    }
}

/// A declaration in `module` of `function`'s symbol, with its type and its
/// attributes: those of the parameters and return value are part of how it
/// is called (an `i1` passed `zeroext`, as Rust reads a `bool`), so every
/// module that calls it must declare them.
pub(super) fn declare_like<'ctx>(module: &Module<'ctx>, function: FunctionValue<'ctx>) -> FunctionValue<'ctx> {
    let name = function.get_name().to_str().expect("LLVM symbol names are UTF-8");
    let declared = module.add_function(name, function.get_type(), None);
    let params = (0..function.count_params()).map(AttributeLoc::Param);
    for loc in params.chain([AttributeLoc::Return, AttributeLoc::Function]) {
        for attribute in function.attributes(loc) {
            declared.add_attribute(loc, attribute);
        }
    }
    declared
}

impl<'ctx> Linkable<'ctx> for GlobalValue<'ctx> {
    fn in_module(self, module: &Module<'ctx>) -> Self {
        let name = self.get_name().to_str().expect("LLVM symbol names are UTF-8");
        module.get_global(name).unwrap_or_else(|| {
            let value_type = BasicTypeEnum::try_from(self.get_value_type())
                .expect("Clorus globals hold first-class values");
            // No initializer: a declaration, defined by the earlier module.
            module.add_global(value_type, None, name)
        })
    }
}

/// An LLVM value with a symbol name.
pub(super) trait Named {
    fn symbol(&self) -> String;
}

impl Named for FunctionValue<'_> {
    fn symbol(&self) -> String {
        self.get_name().to_string_lossy().into_owned()
    }
}

impl Named for GlobalValue<'_> {
    fn symbol(&self) -> String {
        self.get_name().to_string_lossy().into_owned()
    }
}

/// Definitions by Clorus name, each handed out as seen from the current
/// module.
#[derive(Debug, Clone)]
pub(super) struct Symbols<V> {
    entries: HashMap<String, V>,
}

impl<V> Default for Symbols<V> {
    fn default() -> Self {
        Symbols { entries: HashMap::new() }
    }
}

impl<'ctx, V: Linkable<'ctx>> Symbols<V> {
    pub(super) fn get(&self, name: &str, module: &Module<'ctx>) -> Option<V> {
        self.entries.get(name).map(|value| value.in_module(module))
    }

    pub(super) fn contains_key(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// Whether any name starts with `prefix`: a namespace's mangled prefix
    /// names one with a var defined.
    pub(super) fn has_namespace(&self, prefix: &str) -> bool {
        self.entries.keys().any(|name| name.starts_with(prefix))
    }

    /// The LLVM symbol `name` is defined under.
    pub(super) fn symbol(&self, name: &str) -> Option<String>
    where
        V: Named,
    {
        self.entries.get(name).map(|value| value.symbol())
    }

    /// Every name, with its value.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.entries.iter()
    }

    pub(super) fn insert(&mut self, name: String, value: V) {
        self.entries.insert(name, value);
    }

    /// Forget `name`: a redefinition without it (an owned entry the new
    /// definition does not have).
    pub(super) fn remove(&mut self, name: &str) {
        self.entries.remove(name);
    }
}
