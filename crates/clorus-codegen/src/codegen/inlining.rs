//! Inlining small functions that build records, so the records passed
//! between them are never built: `(v+ v (v* g dt))`, where `v*` and `v+`
//! each return `(->V3 ...)` of arithmetic on their parameters' fields,
//! computes `v*`'s result as three doubles and hands them to `v+`'s fields
//! directly. See `docs/design/RECORDS.md`.
//!
//! Each inlined call keeps Clojure's meaning of a call through a var: its
//! arguments are evaluated in order, then its var's direct-call flag is
//! tested (as `compile_raw_call` does), each call's flag separately. While
//! the var holds the function compiled here, its body runs inline; once the
//! var is replaced (redefinition, `with-redefs`), the call goes through the
//! var with the arguments as objects. A record an inlined call made, passed
//! to a replaced function, is built then, once, from the fields already
//! computed; a replaced function's result, passed to an inlined one, is
//! whatever it returned, checked by the inlined body where it reads a field
//! (as `(.-x ^V3 b)` checks in Clojure), not where it is passed.
//!
//! The paths are compiled apart, not merged: the code after a call whose
//! var was unchanged sees the record as its fields, and the code after one
//! whose var was replaced sees an object. Each path builds nothing it does
//! not need, at the cost of compiling what follows once per path; `DEPTH`
//! bounds how far calls nest.

use clorus_syntax::{Expr, Pattern};
use inkwell::values::{BasicValueEnum, PointerValue};
use inkwell::AddressSpace;

use super::primitives::{Local, Scope, Ty};
use super::{CodeGen, Prim};

/// How many inlined calls deep the records passed between them stay
/// fields: `(v+ v (v* g dt))` is two.
const DEPTH: usize = 2;

/// The largest body inlined, in expressions.
const BODY_BUDGET: usize = 48;

/// A parameter of a function that builds a record.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum Param {
    /// `^long` or `^double`: passed unboxed.
    Prim(Prim),
    /// `^R`, a record type whose fields are all primitive: read only by
    /// its fields.
    Record(usize),
}

/// A function that can be inlined where the records it is passed are built
/// (see the module): one fixed arity with no return hint, its parameters
/// `^long`, `^double` or `^R`, and its body `(->R fields...)` of a record
/// whose fields are all primitive, each field arithmetic on its parameters
/// (numbers, `^long`/`^double` parameters, `(.-field p)` of an `^R` one,
/// and the operators the compiler inlines).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct RecordFn {
    /// The namespace it was defined in, whose names its body uses.
    pub namespace: String,
    pub params: Vec<(String, Param)>,
    /// The record type its body builds.
    pub record: usize,
    /// The arguments its body gives `->R`.
    pub fields: Vec<Expr>,
}

/// An argument of an inlined call, evaluated.
#[derive(Clone)]
enum Arg<'ctx> {
    Prim(BasicValueEnum<'ctx>, Prim),
    /// A record's fields, raw.
    Fields(usize, Vec<BasicValueEnum<'ctx>>),
    /// A value (pending as a temporary, or borrowed).
    Object(PointerValue<'ctx>),
}

/// What the code after an inlined call does with its result, on each path.
type Then<'a, 'ctx> = &'a mut dyn FnMut(&mut CodeGen<'ctx>, Arg<'ctx>) -> Result<(), String>;

/// What the code after a call's arguments does with them, on each path.
type ThenAll<'a, 'ctx> = &'a mut dyn FnMut(&mut CodeGen<'ctx>, Vec<Arg<'ctx>>) -> Result<(), String>;

/// What makes a record argument: its constructor, or an inlined call.
enum Maker {
    Constructor(usize),
    Function(String, RecordFn),
}

impl<'ctx> CodeGen<'ctx> {
    /// Note the function `defn` just compiled as `mangled`, when it builds a
    /// record and can be inlined (see `RecordFn`); a definition that cannot
    /// replaces one that could.
    pub(super) fn note_record_function(
        &mut self,
        mangled: &str,
        params: &[Pattern],
        rest_param: &Option<String>,
        body: &Expr,
        hints: &clorus_syntax::ast::Hints,
    ) {
        self.record_fns.remove(mangled);
        if let Some(function) = self.record_function(params, rest_param, body, hints) {
            self.record_fns.insert(mangled.to_string(), function);
        }
    }

    fn record_function(
        &self,
        params: &[Pattern],
        rest_param: &Option<String>,
        body: &Expr,
        hints: &clorus_syntax::ast::Hints,
    ) -> Option<RecordFn> {
        if !self.prims_enabled() || rest_param.is_some() || hints.ret.is_some() {
            return None;
        }
        let mut named = Vec::with_capacity(params.len());
        for (i, pattern) in params.iter().enumerate() {
            let Pattern::Symbol(name) = pattern else { return None };
            let hint = hints.param(i)?;
            let param = match Self::hinted_prim(Some(hint)) {
                Some(prim) => Param::Prim(prim),
                None => Param::Record(self.record_hint(hint).filter(|&id| self.all_prim_record(id))?),
            };
            named.push((name.clone(), param));
        }
        let body = match body {
            Expr::Hinted { expr, .. } => expr,
            body => body,
        };
        let Expr::Call { func, args, .. } = body else { return None };
        if named.iter().any(|(name, _)| name == func) {
            return None;
        }
        let record = self.constructor_of(func, args.len())?;
        let mut budget = BODY_BUDGET;
        if !args.iter().all(|arg| self.inline_arithmetic(arg, &named, &mut budget)) {
            return None;
        }
        // Each field's expression is of a type the field takes.
        let mut scope: Scope = named
            .iter()
            .map(|(name, param)| match param {
                Param::Prim(prim) => (name.clone(), Some(*prim), None),
                Param::Record(id) => (name.clone(), None, Some(*id)),
            })
            .collect();
        let prims = self.record_types[record].prims.clone();
        let typed = args.iter().zip(&prims).all(|(arg, prim)| match (self.infer(arg, &mut scope), prim) {
            (Ty::Prim(Prim::Long | Prim::Double), Some(Prim::Double)) => true,
            (Ty::Prim(own), Some(prim)) => own == *prim,
            _ => false,
        });
        typed.then(|| RecordFn { namespace: self.namespace.current.clone(), params: named, record, fields: args.clone() })
    }

    /// Whether every field of the record type `id` is `^long` or `^double`.
    fn all_prim_record(&self, id: usize) -> bool {
        let record = &self.record_types[id];
        record.is_record && record.prims.iter().all(Option::is_some)
    }

    /// The record type `(func args)` of `argc` arguments constructs, when
    /// `func` is the constructor `->R` of a `defrecord` whose fields are all
    /// primitive, given one argument per field.
    fn constructor_of(&self, func: &str, argc: usize) -> Option<usize> {
        if self.variables.contains_key(func) {
            return None;
        }
        let constructor = self.global_name(func);
        let id = *self.record_names.get(&constructor)?;
        let record = &self.record_types[id];
        (record.constructor == constructor && record.fields.len() == argc && self.all_prim_record(id)).then_some(id)
    }

    /// Whether `expr` is arithmetic on `params` (see `RecordFn`), within
    /// `budget` expressions.
    fn inline_arithmetic(&self, expr: &Expr, params: &[(String, Param)], budget: &mut usize) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let param = |name: &str| params.iter().find(|(n, _)| n == name).map(|(_, param)| *param);
        match expr {
            Expr::Long(_) | Expr::Double(_) => true,
            Expr::Symbol(name) => matches!(param(name), Some(Param::Prim(_))),
            Expr::Hinted { expr, .. } => self.inline_arithmetic(expr, params, budget),
            Expr::Call { func, args, .. } if func == "__clorus_field" => match args.as_slice() {
                [target, Expr::Keyword(field)] => {
                    let target = match target {
                        Expr::Hinted { expr, .. } => expr.as_ref(),
                        target => target,
                    };
                    match target {
                        Expr::Symbol(name) => match param(name) {
                            Some(Param::Record(id)) => self.record_types[id].fields.contains(field),
                            _ => false,
                        },
                        _ => false,
                    }
                }
                _ => false,
            },
            Expr::Call { func, args, .. } => {
                param(func).is_none()
                    && self.inlined(func, &Scope::new()).is_some()
                    && args.iter().all(|arg| self.inline_arithmetic(arg, params, budget))
            }
            _ => false,
        }
    }

    /// Whether `function`'s body means here what it meant where it was
    /// defined: compiled in the same namespace, none of the operators it
    /// calls named by a local here.
    fn inlinable_here(&self, function: &RecordFn) -> bool {
        fn calls<'e>(expr: &'e Expr, out: &mut Vec<&'e str>) {
            if let Expr::Call { func, .. } = expr {
                out.push(func);
            }
            for child in expr.children() {
                calls(child, out);
            }
        }
        if function.namespace != self.namespace.current {
            return false;
        }
        let mut called = Vec::new();
        for field in &function.fields {
            calls(field, &mut called);
        }
        called
            .into_iter()
            .all(|func| func == "__clorus_field" || (!self.variables.contains_key(func) && self.inlined(func, &Scope::new()).is_some()))
    }

    /// What makes the record `expr` evaluates to, when it is made where
    /// inlining can keep it as fields: a constructor's call with a number
    /// for each field, or a call of a function that builds one.
    fn maker(&self, expr: &Expr) -> Option<Maker> {
        let expr = match expr {
            Expr::Hinted { expr, .. } => expr,
            expr => expr,
        };
        let Expr::Call { func, args, .. } = expr else { return None };
        if let Some(id) = self.constructor_of(func, args.len()) {
            let prims = &self.record_types[id].prims;
            let numbers = args.iter().zip(prims).all(|(arg, prim)| match (self.ty(arg), prim) {
                (Ty::Prim(Prim::Long | Prim::Double), Some(Prim::Double)) => true,
                (Ty::Prim(own), Some(prim)) => own == *prim,
                _ => false,
            });
            return numbers.then_some(Maker::Constructor(id));
        }
        let (var, _) = self.static_callee(func, args.len())?;
        let function = self.record_fns.get(&var)?.clone();
        self.inlinable_here(&function).then_some(Maker::Function(var, function))
    }

    /// The record type `expr` makes, by its form alone: a call of a
    /// constructor `->R` of a record whose fields are all primitive, or of a
    /// function that builds one (see `RecordFn`). Whether its arguments are
    /// numbers is decided where it is compiled (`compile_made_into`).
    pub(super) fn makes_record(&self, expr: &Expr) -> Option<usize> {
        let expr = match expr {
            Expr::Hinted { expr, .. } => expr,
            expr => expr,
        };
        let Expr::Call { func, args, .. } = expr else { return None };
        if let Some(id) = self.constructor_of(func, args.len()) {
            return Some(id);
        }
        let (var, _) = self.static_callee(func, args.len())?;
        let function = self.record_fns.get(&var)?;
        self.inlinable_here(function).then_some(function.record)
    }

    /// The record `expr` makes, kept as its fields where it can be: its
    /// fields stored into `into` and null, or the record it made as a value
    /// (a replaced function's result), owned. None when `expr` is not made
    /// where it can be kept as fields (see `maker`), to compile as a value.
    pub(super) fn compile_made_into(&mut self, expr: &Expr, into: &[PointerValue<'ctx>]) -> Result<Option<PointerValue<'ctx>>, String> {
        let Some(maker) = self.maker(expr) else { return Ok(None) };
        let ptr = self.context.ptr_type(AddressSpace::default());
        let mark = self.temporaries.len();
        let current = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("outside a function")?;
        let done = self.context.append_basic_block(current, "made_done");
        let mut incoming: Vec<(PointerValue<'ctx>, inkwell::basic_block::BasicBlock<'ctx>)> = Vec::new();
        self.made_record(expr, maker, DEPTH, &mut |this, made| {
            let value = match made {
                Arg::Fields(_, fields) => {
                    for (slot, field) in into.iter().zip(&fields) {
                        this.builder.build_store(*slot, *field).unwrap();
                    }
                    ptr.const_null()
                }
                Arg::Object(value) => value,
                Arg::Prim(..) => return Err("a record is made".into()),
            };
            this.release_arguments(mark)?;
            if !this.terminated() {
                incoming.push((value, this.builder.get_insert_block().ok_or("no block")?));
                this.builder.build_unconditional_branch(done).unwrap();
            }
            Ok(())
        })?;
        self.builder.position_at_end(done);
        if incoming.is_empty() {
            self.builder.build_unreachable().unwrap();
            let after = self.context.append_basic_block(current, "made_never");
            self.builder.position_at_end(after);
            return Ok(Some(ptr.const_null()));
        }
        let phi = self.builder.build_phi(ptr, "made").unwrap();
        for (value, block) in &incoming {
            phi.add_incoming(&[(value, *block)]);
        }
        Ok(Some(phi.as_basic_value().into_pointer_value()))
    }

    /// When `arg` is a local that is a virtual record of the type `id`: its
    /// fields' index in `virtual_fields`, its value's slot, and whether that
    /// slot is read first (a loop's, see `checked_virtuals`).
    fn virtual_local(&self, arg: &Expr, id: usize) -> Option<(usize, PointerValue<'ctx>, bool)> {
        let name = match arg {
            Expr::Symbol(name) => name,
            Expr::Hinted { expr, .. } => match expr.as_ref() {
                Expr::Symbol(name) => name,
                _ => return None,
            },
            _ => return None,
        };
        let local = self.variables.get(name)?;
        let fields = local.fields.filter(|_| local.record == Some(id))?;
        Some((fields, local.slot, self.checked_virtuals.contains(&fields)))
    }

    /// The virtual record local `local` (see `virtual_local`) as an
    /// argument: its fields, or, for a loop's that holds a value, that
    /// value, borrowed; `then` runs with it on each path.
    fn virtual_argument(&mut self, id: usize, local: (usize, PointerValue<'ctx>, bool), then: Then<'_, 'ctx>) -> Result<(), String> {
        let (fields, slot, checked) = local;
        let ptr = self.context.ptr_type(AddressSpace::default());
        let load_fields = |this: &mut CodeGen<'ctx>| -> Result<Vec<BasicValueEnum<'ctx>>, String> {
            let prims = this.record_types[id].prims.clone();
            this.virtual_fields[fields]
                .clone()
                .into_iter()
                .zip(prims)
                .map(|(slot, prim)| Ok(this.builder.build_load(this.prim_type(prim.ok_or("a primitive field")?), slot, "virtual_field").unwrap()))
                .collect()
        };
        if !checked {
            let values = load_fields(self)?;
            return then(self, Arg::Fields(id, values));
        }
        let current = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("outside a function")?;
        let as_fields = self.context.append_basic_block(current, "virtual_fields");
        let as_object = self.context.append_basic_block(current, "virtual_object");
        let value = self.builder.build_load(ptr, slot, "virtual_value").unwrap().into_pointer_value();
        let unbuilt = self.builder.build_is_null(value, "unbuilt").unwrap();
        self.builder.build_conditional_branch(unbuilt, as_fields, as_object).unwrap();
        let pending = self.temporaries.clone();
        self.builder.position_at_end(as_fields);
        let values = load_fields(self)?;
        then(self, Arg::Fields(id, values))?;
        self.temporaries = pending;
        self.builder.position_at_end(as_object);
        then(self, Arg::Object(value))
    }

    /// The record type a maker's record is.
    fn made(&self, maker: &Maker) -> usize {
        match maker {
            Maker::Constructor(id) => *id,
            Maker::Function(_, function) => function.record,
        }
    }

    /// `(func args)` compiled with the function inlined (see the module),
    /// when it builds a record and a record it is passed is made by a
    /// constructor or another such call; None otherwise, to compile it as
    /// an ordinary call.
    pub(super) fn compile_inlined_record_call(&mut self, func: &str, args: &[Expr]) -> Result<Option<PointerValue<'ctx>>, String> {
        if !self.prims_enabled() {
            return Ok(None);
        }
        let Some((var, _)) = self.static_callee(func, args.len()) else { return Ok(None) };
        let Some(function) = self.record_fns.get(&var).cloned() else { return Ok(None) };
        if !self.inlinable_here(&function) {
            return Ok(None);
        }
        let passed_made = function.params.iter().zip(args).any(|((_, param), arg)| match param {
            Param::Record(id) => {
                self.virtual_local(arg, *id).is_some() || self.maker(arg).is_some_and(|maker| self.made(&maker) == *id)
            }
            Param::Prim(_) => false,
        });
        if !passed_made {
            return Ok(None);
        }
        let mark = self.temporaries.len();
        let current = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("call outside a function")?;
        let done = self.context.append_basic_block(current, "inlined_done");
        let mut incoming: Vec<(PointerValue<'ctx>, inkwell::basic_block::BasicBlock<'ctx>)> = Vec::new();
        self.inline_call(&var, &function, args, DEPTH, &mut |this, result| {
            // The call's value: owned by whoever receives it.
            let value = match result {
                Arg::Fields(id, fields) => this.record_of_fields(id, &fields)?,
                Arg::Object(value) => value,
                Arg::Prim(..) => return Err("an inlined call returns a record".into()),
            };
            this.release_arguments(mark)?;
            if !this.terminated() {
                incoming.push((value, this.builder.get_insert_block().ok_or("no block")?));
                this.builder.build_unconditional_branch(done).unwrap();
            }
            Ok(())
        })?;
        self.builder.position_at_end(done);
        if incoming.is_empty() {
            self.builder.build_unreachable().unwrap();
            let after = self.context.append_basic_block(current, "inlined_never");
            self.builder.position_at_end(after);
            return self.nil_value().map(Some);
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        let phi = self.builder.build_phi(ptr, "inlined_result").unwrap();
        for (value, block) in &incoming {
            phi.add_incoming(&[(value, *block)]);
        }
        Ok(Some(phi.as_basic_value().into_pointer_value()))
    }

    /// The call of `function` (the function of the var `var`) on `args`,
    /// inlined: `then` runs on each path with its result, the record's
    /// fields where the var was unchanged, a value where it was replaced.
    fn inline_call(&mut self, var: &str, function: &RecordFn, args: &[Expr], depth: usize, then: Then<'_, 'ctx>) -> Result<(), String> {
        self.inline_arguments(function, args, 0, Vec::new(), depth, &mut |this, values| this.inline_guarded(var, function, values, &mut *then))
    }

    /// Evaluate `args[i..]` in order, after `values` (those before), then
    /// run `then` with all of them, on each path a record argument made.
    fn inline_arguments(
        &mut self,
        function: &RecordFn,
        args: &[Expr],
        i: usize,
        mut values: Vec<Arg<'ctx>>,
        depth: usize,
        then: ThenAll<'_, 'ctx>,
    ) -> Result<(), String> {
        if self.terminated() {
            return Ok(());
        }
        let Some(arg) = args.get(i) else { return then(self, values) };
        match function.params[i].1 {
            Param::Prim(prim) => {
                let value = self.compile_as(arg, prim)?;
                values.push(Arg::Prim(value, prim));
                self.inline_arguments(function, args, i + 1, values, depth, then)
            }
            Param::Record(id) if self.virtual_local(arg, id).is_some() => {
                let local = self.virtual_local(arg, id).ok_or("a virtual record")?;
                self.virtual_argument(id, local, &mut |this, made| {
                    let mut values = values.clone();
                    values.push(made);
                    this.inline_arguments(function, args, i + 1, values, depth, &mut *then)
                })
            }
            Param::Record(id) => match self.maker(arg).filter(|maker| depth > 1 && self.made(maker) == id) {
                Some(maker) => self.made_record(arg, maker, depth - 1, &mut |this, made| {
                    if let Arg::Object(value) = made {
                        this.hold_temporary(value);
                    }
                    let mut values = values.clone();
                    values.push(made);
                    this.inline_arguments(function, args, i + 1, values, depth, &mut *then)
                }),
                None => {
                    let value = self.compile_argument(arg)?;
                    values.push(Arg::Object(value));
                    self.inline_arguments(function, args, i + 1, values, depth, then)
                }
            },
        }
    }

    /// The record `expr` makes (by `maker`), kept as its fields where it
    /// can be: `then` runs with it on each path.
    fn made_record(&mut self, expr: &Expr, maker: Maker, depth: usize, then: Then<'_, 'ctx>) -> Result<(), String> {
        let expr = match expr {
            Expr::Hinted { expr, .. } => expr,
            expr => expr,
        };
        let Expr::Call { args, .. } = expr else { return Err("a record is made by a call".into()) };
        match maker {
            Maker::Constructor(id) => {
                let mut fields = Vec::with_capacity(args.len());
                for (arg, prim) in args.iter().zip(self.record_types[id].prims.clone()) {
                    fields.push(self.compile_number(arg, prim.ok_or("a primitive field")?)?);
                }
                then(self, Arg::Fields(id, fields))
            }
            Maker::Function(var, function) => self.inline_call(&var, &function, args, depth, then),
        }
    }

    /// The call of `function` with its arguments `values` evaluated: its
    /// var's flag tested, then its body inline or a call through the var.
    fn inline_guarded(&mut self, var: &str, function: &RecordFn, values: Vec<Arg<'ctx>>, then: Then<'_, 'ctx>) -> Result<(), String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let flag = self.globals.get(&Self::direct_flag_name(var), &self.module);
        let var_global = self.globals.get(var, &self.module);
        let (Some(flag), Some(var_global)) = (flag, var_global) else {
            return self.inline_body(function, &values, then);
        };
        let current = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("call outside a function")?;
        let direct = self.context.append_basic_block(current, "inline_direct");
        let through_var = self.context.append_basic_block(current, "inline_through_var");
        let flag = self.builder.build_load(ptr, flag.as_pointer_value(), "direct_flag").unwrap();
        if let Some(load) = flag.into_pointer_value().as_instruction() {
            load.set_alignment(8).map_err(|e| e.to_string())?;
            load.set_atomic_ordering(inkwell::AtomicOrdering::Monotonic).map_err(|e| e.to_string())?;
        }
        let is_direct = self.builder.build_is_null(flag.into_pointer_value(), "is_direct").unwrap();
        self.builder.build_conditional_branch(is_direct, direct, through_var).unwrap();

        // Each path releases what is pending on it: the second starts from
        // what was pending where they split.
        let pending = self.temporaries.clone();
        self.builder.position_at_end(direct);
        self.inline_body(function, &values, &mut *then)?;
        self.temporaries = pending;

        // Replaced: whatever the var holds, called with objects; a record
        // kept as fields is built now, once.
        self.builder.position_at_end(through_var);
        let inner = self.temporaries.len();
        let mut objects = Vec::with_capacity(values.len());
        for value in &values {
            let object = match value {
                Arg::Prim(raw, prim) => self.box_prim(*raw, *prim)?,
                Arg::Fields(id, fields) => self.record_of_fields(*id, fields)?,
                Arg::Object(value) => {
                    objects.push(*value);
                    continue;
                }
            };
            self.hold_temporary(object);
            objects.push(object);
        }
        let callee = self.builder.build_load(ptr, var_global.as_pointer_value(), "var").unwrap().into_pointer_value();
        let result = self.call_value(callee, &objects, "inline_var_call")?;
        self.raise_if_exception(result);
        self.release_arguments(inner)?;
        then(self, Arg::Object(result))
    }

    /// `function`'s body with its parameters bound to `values`: its record's
    /// fields, computed; `then` runs with them.
    fn inline_body(&mut self, function: &RecordFn, values: &[Arg<'ctx>], then: Then<'_, 'ctx>) -> Result<(), String> {
        // The function's math is its own, not a `:reassoc` loop's it is
        // inlined into: compiled as its call would run it.
        let reassoc = std::mem::replace(&mut self.reassoc_depth, 0);
        let inlined = self.inline_body_here(function, values, then);
        self.reassoc_depth = reassoc;
        inlined
    }

    fn inline_body_here(&mut self, function: &RecordFn, values: &[Arg<'ctx>], then: Then<'_, 'ctx>) -> Result<(), String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let outer = self.variables.clone();
        for ((name, param), value) in function.params.iter().zip(values) {
            let local = match value {
                Arg::Prim(raw, prim) => {
                    let slot = self.prim_slot(*prim, name);
                    self.builder.build_store(slot, *raw).unwrap();
                    Local::unboxed(slot, *prim)
                }
                Arg::Fields(id, fields) => {
                    let mut slots = Vec::with_capacity(fields.len());
                    for (field, prim) in fields.iter().zip(self.record_types[*id].prims.clone()) {
                        let slot = self.prim_slot(prim.ok_or("a primitive field")?, name);
                        self.builder.build_store(slot, *field).unwrap();
                        slots.push(slot);
                    }
                    self.virtual_fields.push(slots);
                    // An inlined body only reads its fields, so this is
                    // never built.
                    let unbuilt = self.unbuilt_slot(name);
                    Local { record: Some(*id), fields: Some(self.virtual_fields.len() - 1), ..Local::object(unbuilt) }
                }
                Arg::Object(value) => {
                    let slot = self.entry_alloca(ptr, name);
                    self.builder.build_store(slot, *value).unwrap();
                    let record = match param {
                        Param::Record(id) => Some(*id),
                        Param::Prim(_) => None,
                    };
                    Local { record, ..Local::object(slot) }
                }
            };
            self.variables.insert(name.clone(), local);
        }
        let prims = self.record_types[function.record].prims.clone();
        let mut fields = Vec::with_capacity(function.fields.len());
        let mut result = Ok(());
        for (field, prim) in function.fields.iter().zip(prims) {
            match prim.ok_or_else(|| "a primitive field".to_string()).and_then(|prim| self.compile_number(field, prim)) {
                Ok(value) => fields.push(value),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        self.variables = outer;
        result?;
        then(self, Arg::Fields(function.record, fields))
    }

    /// A new record of the type `id`, of the raw fields `fields`.
    pub(super) fn record_of_fields(&mut self, id: usize, fields: &[BasicValueEnum<'ctx>]) -> Result<PointerValue<'ctx>, String> {
        let prims = self.record_types[id].prims.clone();
        let mut bits = Vec::with_capacity(fields.len());
        for (field, prim) in fields.iter().zip(prims) {
            bits.push(self.field_bits(*field, prim.ok_or("a primitive field")?));
        }
        self.build_record(id, &bits)
    }
}
