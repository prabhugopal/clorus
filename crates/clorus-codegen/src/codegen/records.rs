//! Records and types the compiler knows the layout of: where a value is
//! statically an instance of one (a `^R` hint, `(->R ...)`), reading one of
//! its primitive fields is a check that it is an `R` and a load of the
//! field's raw value, not a lookup by keyword and a box. See
//! `docs/design/RECORDS.md`.

use clorus_syntax::Expr;
use inkwell::values::BasicValueEnum;

use super::primitives::Scope;
use super::{CodeGen, Prim};

/// A `defrecord` or `deftype` compiled in this session.
#[derive(Debug, Clone)]
pub(super) struct RecordType {
    /// The var holding its prototype, qualified (`ns/name`).
    pub prototype: String,
    /// Its fields, in declared order.
    pub fields: Vec<String>,
    /// Each field's primitive type, when hinted `^double` or `^long`.
    pub prims: Vec<Option<Prim>>,
}

impl<'ctx> CodeGen<'ctx> {
    /// Note the type `(def prototype (__clorus_define_type kind (name T)
    /// [fields] ... [field-types] ...))` defines, under the var `T` and its
    /// constructor `->T`, so hints and calls can name it.
    pub(super) fn note_type_definition(&mut self, prototype: &str, value: &Expr) {
        let Expr::Call { func, args, .. } = value else { return };
        if func != "__clorus_define_type" || args.len() != 7 {
            return;
        }
        let name = match &args[1] {
            Expr::Call { func, args, .. } if func == "name" => match args.first() {
                Some(Expr::Symbol(name)) => name.clone(),
                _ => return,
            },
            _ => return,
        };
        let Expr::Vector(fields) = &args[2] else { return };
        let Expr::Vector(types) = &args[5] else { return };
        let fields: Option<Vec<String>> =
            fields.iter().map(|f| if let Expr::Keyword(k) = f { Some(k.clone()) } else { None }).collect();
        let Some(fields) = fields else { return };
        let prims = types
            .iter()
            .map(|t| match t {
                Expr::Keyword(k) if k == "double" => Some(Prim::Double),
                Expr::Keyword(k) if k == "long" => Some(Prim::Long),
                _ => None,
            })
            .collect();
        let id = self.record_types.len();
        let namespace = self.namespace.current.clone();
        self.record_types.push(RecordType { prototype: format!("{namespace}/{prototype}"), fields, prims });
        self.record_names.insert(Self::mangle_symbol(&namespace, &name), id);
        self.record_names.insert(Self::mangle_symbol(&namespace, &format!("->{name}")), id);
    }

    /// The type a `^tag` hint names, when it is one compiled here.
    pub(super) fn record_hint(&self, tag: &str) -> Option<usize> {
        self.record_names.get(&self.global_name(tag)).copied()
    }

    /// The record or type `expr` statically is an instance of: a hinted
    /// expression, a local known to be one, or a call of its constructor.
    pub(super) fn record_of(&self, expr: &Expr, scope: &Scope) -> Option<usize> {
        match expr {
            Expr::Hinted { tag, expr } => self.record_hint(tag).or_else(|| self.record_of(expr, scope)),
            Expr::Symbol(name) => match scope.iter().rev().find(|(local, ..)| local == name) {
                Some((_, _, record)) => *record,
                None => self.variables.get(name).and_then(|local| local.record),
            },
            Expr::Call { func, .. } if self.local_prim(func, scope).is_none() => {
                self.record_names.get(&self.global_name(func)).copied()
            }
            _ => None,
        }
    }

    /// `(.-field x)` (`__clorus_field`) of a primitive field of a type `x`
    /// is known to be: the type, the field's position and its type.
    pub(super) fn record_field(&self, args: &[Expr], scope: &Scope) -> Option<(usize, usize, Prim)> {
        let [target, Expr::Keyword(field)] = args else { return None };
        let id = self.record_of(target, scope)?;
        let record = &self.record_types[id];
        let index = record.fields.iter().position(|f| f == field)?;
        Some((id, index, record.prims[index]?))
    }

    /// The raw value of the primitive field `(.-field x)` reads: a check
    /// that `x` is an instance of its type (else the cast error a wrong
    /// hint gives in Clojure), then the field's value.
    pub(super) fn compile_record_field(&mut self, args: &[Expr]) -> Result<BasicValueEnum<'ctx>, String> {
        let (id, index, prim) = self.record_field(args, &Scope::new()).ok_or("not a known record field")?;
        // The var holding its prototype, borrowed: the runtime reads its
        // root, a value that is never freed.
        let prototype = self.global_name(&self.record_types[id].prototype.clone());
        let global = self.global_slot(&prototype);
        let mark = self.temporaries.len();
        let target = self.compile_argument(&args[0])?;
        let ptr = self.context.ptr_type(inkwell::AddressSpace::default());
        let type_value = self.builder.build_load(ptr, global.as_pointer_value(), "type_var").unwrap().into_pointer_value();
        let i32_type = self.context.i32_type();
        let raw_type = self.prim_type(prim);
        let out = self.entry_alloca(raw_type, "field");
        let reader = match prim {
            Prim::Double => "clorus_record_double",
            _ => "clorus_record_long",
        };
        let function = self.module.get_function(reader).ok_or_else(|| format!("{reader} not declared"))?;
        let index = i32_type.const_int(index as u64, false);
        let found = self
            .builder
            .build_call(function, &[target.into(), type_value.into(), index.into(), out.into()], "is_instance")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{reader} returns no value"))?
            .into_int_value();
        let failed = self.builder.build_int_compare(inkwell::IntPredicate::EQ, found, i32_type.const_zero(), "not_instance").unwrap();
        self.raise_when_with(failed, "clorus_record_cast_error", &[target.into(), type_value.into()])?;
        let value = self.builder.build_load(raw_type, out, "field_value").unwrap();
        self.release_arguments(mark)?;
        Ok(value)
    }
}
