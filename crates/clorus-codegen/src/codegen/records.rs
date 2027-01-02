//! Records and types the compiler knows the layout of: where a value is
//! statically an instance of one (a `^R` hint, `(->R ...)`), reading one of
//! its primitive fields is a check that it is an `R` and a load of the
//! field's raw value, not a lookup by keyword and a box. See
//! `docs/design/RECORDS.md`.

use clorus_syntax::{Expr, Pattern};
use inkwell::values::{BasicValueEnum, IntValue, PointerValue};
use inkwell::{AddressSpace, IntPredicate};

use super::primitives::{Local, Scope, Ty};
use super::{CodeGen, Prim};

/// A `defrecord` or `deftype` compiled in this session.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct RecordType {
    /// The var holding its prototype, qualified (`ns/name`).
    pub prototype: String,
    /// Its fields, in declared order.
    pub fields: Vec<String>,
    /// Each field's primitive type, when hinted `^double` or `^long`.
    pub prims: Vec<Option<Prim>>,
    /// A `defrecord`'s, whose instances have their own layout (the
    /// runtime's `record`); a `deftype`'s are maps.
    pub is_record: bool,
    /// Its constructor `->T`, mangled.
    pub constructor: String,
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
        let is_record = matches!(&args[0], Expr::Keyword(k) if k == "record");
        let id = self.record_types.len();
        let namespace = self.namespace.current.clone();
        let constructor = Self::mangle_symbol(&namespace, &format!("->{name}"));
        self.record_types.push(RecordType {
            prototype: format!("{namespace}/{prototype}"),
            fields,
            prims,
            is_record,
            constructor: constructor.clone(),
        });
        self.record_names.insert(Self::mangle_symbol(&namespace, &name), id);
        self.record_names.insert(constructor, id);
        self.record_prototypes.insert(Self::mangle_symbol(&namespace, prototype), id);
    }

    /// The var holding the prototype of the type `id`, borrowed.
    fn prototype_var(&mut self, id: usize) -> PointerValue<'ctx> {
        let prototype = self.global_name(&self.record_types[id].prototype.clone());
        let global = self.global_slot(&prototype);
        let ptr = self.context.ptr_type(AddressSpace::default());
        self.builder.build_load(ptr, global.as_pointer_value(), "type_var").unwrap().into_pointer_value()
    }

    /// The runtime's type of the record type `id` (its `TypeInfo`), as code
    /// compiled for this definition of it checks instances against: looked
    /// up once, then kept in a global of its own. A later definition of the
    /// record is another type, as a class redefined is in Clojure.
    fn record_info(&mut self, id: usize) -> Result<PointerValue<'ctx>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let name = format!("{}#record-info{id}", self.global_name(&self.record_types[id].prototype.clone()));
        let cache = self.global_slot(&name);
        let cached = self.builder.build_load(ptr, cache.as_pointer_value(), "record_info").unwrap().into_pointer_value();
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("no function")?;
        let start = self.builder.get_insert_block().ok_or("no block")?;
        let fill = self.context.append_basic_block(function, "record_info_fill");
        let have = self.context.append_basic_block(function, "record_info_have");
        let missing = self.builder.build_is_null(cached, "record_info_missing").unwrap();
        self.builder.build_conditional_branch(missing, fill, have).unwrap();
        self.builder.position_at_end(fill);
        let var = self.prototype_var(id);
        let lookup = self.module.get_function("clorus_record_info").ok_or("clorus_record_info not declared")?;
        let found = self
            .builder
            .build_call(lookup, &[var.into()], "record_info_found")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("clorus_record_info returns no value")?
            .into_pointer_value();
        self.builder.build_store(cache.as_pointer_value(), found).unwrap();
        let fill_end = self.builder.get_insert_block().ok_or("no block")?;
        self.builder.build_unconditional_branch(have).unwrap();
        self.builder.position_at_end(have);
        let info = self.builder.build_phi(ptr, "record_info").unwrap();
        info.add_incoming(&[(&cached, start), (&found, fill_end)]);
        Ok(info.as_basic_value().into_pointer_value())
    }

    /// `(__clorus_new_record prototype fields...)`: for a record whose type
    /// is known here and whose primitive fields' values are primitive, its
    /// fields passed raw (`clorus_record_from_slots`), none of them boxed;
    /// otherwise the runtime converts and checks them (`clorus_new_record`).
    pub(super) fn compile_new_record(&mut self, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let raw = match args.first() {
            Some(Expr::Symbol(prototype)) if self.prims_enabled() => {
                self.record_prototypes.get(&self.global_name(prototype)).copied().filter(|&id| {
                    let record = &self.record_types[id];
                    record.is_record
                        && record.fields.len() + 1 == args.len()
                        && record.prims.iter().zip(&args[1..]).all(|(prim, arg)| match prim {
                            Some(Prim::Double) => self.ty(arg).number().is_some(),
                            Some(prim) => self.ty(arg) == Ty::Prim(*prim),
                            None => true,
                        })
                })
            }
            _ => None,
        };
        let Some(id) = raw else {
            return self.compile_collection("clorus_new_record", args.iter(), args.len());
        };
        let i64_type = self.context.i64_type();
        let mark = self.temporaries.len();
        let mut bits = Vec::with_capacity(args.len() - 1);
        for (index, arg) in args[1..].iter().enumerate() {
            bits.push(match self.record_types[id].prims[index] {
                Some(prim) => {
                    let raw = self.compile_number(arg, prim)?;
                    self.field_bits(raw, prim)
                }
                None => {
                    let value = self.compile_argument(arg)?;
                    self.builder.build_ptr_to_int(value, i64_type, "field_bits").unwrap()
                }
            });
        }
        let record = self.build_record(id, &bits)?;
        self.release_arguments(mark)?;
        Ok(record)
    }

    /// A field's raw value of the primitive type `prim` as the bits its slot
    /// holds.
    pub(super) fn field_bits(&self, raw: BasicValueEnum<'ctx>, prim: Prim) -> IntValue<'ctx> {
        match prim {
            Prim::Double => self.builder.build_bit_cast(raw, self.context.i64_type(), "field_bits").unwrap().into_int_value(),
            _ => raw.into_int_value(),
        }
    }

    /// A new record of the type `id`, its fields' slots `bits` (an object
    /// field's value borrowed): `clorus_record_from_slots`.
    pub(super) fn build_record(&mut self, id: usize, bits: &[IntValue<'ctx>]) -> Result<PointerValue<'ctx>, String> {
        let i64_type = self.context.i64_type();
        let array = i64_type.array_type(bits.len() as u32);
        let slots = self.entry_alloca(array, "record_slots");
        for (index, field) in bits.iter().enumerate() {
            let at = unsafe {
                self.builder.build_gep(array, slots, &[i64_type.const_zero(), i64_type.const_int(index as u64, false)], "record_slot")
            }
            .unwrap();
            self.builder.build_store(at, *field).unwrap();
        }
        let info = self.record_info(id)?;
        let build = self.module.get_function("clorus_record_from_slots").ok_or("clorus_record_from_slots not declared")?;
        let count = self.context.i32_type().const_int(bits.len() as u64, false);
        Ok(self
            .builder
            .build_call(build, &[info.into(), slots.into(), count.into()], "record")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("clorus_record_from_slots returns no value")?
            .into_pointer_value())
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

    /// The record type `(let [name init] ...)` binds a virtual record of:
    /// one never built, its fields locals instead, as the JVM's escape
    /// analysis removes an object that does not leave its method. That is
    /// when `init` calls the constructor `->R` of a `defrecord` whose fields
    /// are all `^double` or `^long`, with a number each field takes, and the
    /// rest of the `let` (`later` bindings and `body`) uses `name` only as
    /// `(.-field name)` of one of its fields. Any other use (passing it,
    /// returning it, `(:x name)`, a closure, a binding of the same name)
    /// needs the record, so it is built.
    pub(super) fn virtual_record(&self, name: &str, init: &Expr, later: &[(Pattern, Box<Expr>)], body: &Expr) -> Option<usize> {
        if !self.prims_enabled() {
            return None;
        }
        let init = match init {
            Expr::Hinted { expr, .. } => expr,
            init => init,
        };
        let Expr::Call { func, args, .. } = init else { return None };
        if self.variables.contains_key(func) {
            return None;
        }
        let constructor = self.global_name(func);
        let id = *self.record_names.get(&constructor)?;
        let record = &self.record_types[id];
        let takes = |prim: &Option<Prim>, arg: &Expr| match prim {
            Some(Prim::Double) => self.ty(arg).number().is_some(),
            Some(prim) => self.ty(arg) == Ty::Prim(*prim),
            None => false,
        };
        let fits = record.is_record
            && record.constructor == constructor
            && record.fields.len() == args.len()
            && record.prims.iter().zip(args).all(|(prim, arg)| takes(prim, arg));
        let only_fields = |expr: &Expr| only_fields_read(name, &record.fields, expr);
        (fits && later.iter().all(|(_, init)| only_fields(init)) && only_fields(body)).then_some(id)
    }

    /// The record type the loop binding `k` of `bindings` is kept as the
    /// fields of, across iterations (see `docs/design/RECORDS.md`): when it
    /// binds a symbol to a record made where its fields can be kept (see
    /// `makes_record`), no later binding reads it, and every `recur` to this
    /// loop passes it another of the type, so building one each iteration
    /// is what keeping it saves. What the loop's body does with it decides
    /// nothing: a use that needs the record builds it (`materialize`).
    pub(super) fn loop_record(&self, k: usize, bindings: &[(Pattern, Box<Expr>)], body: &Expr) -> Option<usize> {
        if !self.prims_enabled() {
            return None;
        }
        let (Pattern::Symbol(name), init) = &bindings[k] else { return None };
        let id = self.makes_record(init)?;
        if bindings[k + 1..].iter().any(|(_, later)| mentions(name, later)) {
            return None;
        }
        let mut passed = Vec::new();
        recur_args(k, bindings.len(), body, &mut passed);
        (!passed.is_empty() && passed.iter().all(|arg| self.makes_record(arg) == Some(id))).then_some(id)
    }

    /// Bind `name` to the virtual record `(->R args...)` (`init`) of the
    /// type `id`: each argument compiled, in order, to its field's slot.
    /// Its value's slot, returned for the `let` to release, holds null
    /// until something needs the record itself (see `materialize`).
    pub(super) fn bind_virtual_record(&mut self, name: &str, id: usize, init: &Expr) -> Result<PointerValue<'ctx>, String> {
        let init = match init {
            Expr::Hinted { expr, .. } => expr,
            init => init,
        };
        let Expr::Call { args, .. } = init else { return Err("a virtual record is a constructor's call".into()) };
        let mut slots = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            let prim = self.record_types[id].prims[index].ok_or("a virtual record's fields are primitive")?;
            let raw = self.compile_number(arg, prim)?;
            let field = &self.record_types[id].fields[index];
            let slot = self.prim_slot(prim, &format!("{name}.{field}"));
            self.builder.build_store(slot, raw).unwrap();
            slots.push(slot);
        }
        self.virtual_fields.push(slots);
        let fields = self.virtual_fields.len() - 1;
        let slot = self.unbuilt_slot(name);
        self.variables.insert(name.to_string(), Local { record: Some(id), fields: Some(fields), ..Local::object(slot) });
        Ok(slot)
    }

    /// The value's slot of a virtual record, null: it is not built.
    pub(super) fn unbuilt_slot(&mut self, name: &str) -> PointerValue<'ctx> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let slot = self.entry_alloca(ptr, name);
        self.builder.build_store(slot, ptr.const_null()).unwrap();
        self.unbuilt_slots.insert(slot);
        slot
    }

    /// Where the local `name` is a virtual record and something needs the
    /// record itself, not its fields (a use as a value, a closure or `go`
    /// block capturing it, a call of it, `set!`): build it from its fields
    /// into its value's slot, once, which whoever bound it releases. Its
    /// fields stay as they were (a record is immutable), so field reads
    /// keep reading them. Nothing for any other local.
    pub(super) fn materialize(&mut self, name: &str) -> Result<(), String> {
        let Some(local) = self.variables.get(name).copied() else { return Ok(()) };
        let (Some(fields), Some(id)) = (local.fields, local.record) else { return Ok(()) };
        let ptr = self.context.ptr_type(AddressSpace::default());
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("no function")?;
        let build = self.context.append_basic_block(function, "materialize");
        let done = self.context.append_basic_block(function, "materialized");
        let current = self.builder.build_load(ptr, local.slot, name).unwrap().into_pointer_value();
        let unbuilt = self.builder.build_is_null(current, "unbuilt").unwrap();
        self.builder.build_conditional_branch(unbuilt, build, done).unwrap();
        self.builder.position_at_end(build);
        let prims = self.record_types[id].prims.clone();
        let mut values = Vec::with_capacity(prims.len());
        for (slot, prim) in self.virtual_fields[fields].clone().into_iter().zip(prims) {
            let prim = prim.ok_or("a virtual record's fields are primitive")?;
            values.push(self.builder.build_load(self.prim_type(prim), slot, "virtual_field").unwrap());
        }
        let record = self.record_of_fields(id, &values)?;
        self.builder.build_store(local.slot, record).unwrap();
        self.builder.build_unconditional_branch(done).unwrap();
        self.builder.position_at_end(done);
        Ok(())
    }

    /// The fields' slots of the virtual record `target` is a local of, and
    /// its value's slot.
    pub(super) fn virtual_slots(&self, target: &Expr) -> Option<(usize, PointerValue<'ctx>)> {
        let name = match target {
            Expr::Symbol(name) => name,
            Expr::Hinted { expr, .. } => match expr.as_ref() {
                Expr::Symbol(name) => name,
                _ => return None,
            },
            _ => return None,
        };
        self.variables.get(name).and_then(|local| Some((local.fields?, local.slot)))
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
        if let Some((fields, value_slot)) = self.virtual_slots(&args[0]) {
            let slot = self.virtual_fields[fields][index];
            if !self.checked_virtuals.contains(&fields) {
                return Ok(self.builder.build_load(self.prim_type(prim), slot, "virtual_field").unwrap());
            }
            // A loop's: its fields while its value's slot is null, else the
            // value a `recur` passed, read and checked as any value is.
            let ptr = self.context.ptr_type(AddressSpace::default());
            let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("no function")?;
            let as_fields = self.context.append_basic_block(function, "virtual_field");
            let as_value = self.context.append_basic_block(function, "virtual_value");
            let done = self.context.append_basic_block(function, "virtual_done");
            let value = self.builder.build_load(ptr, value_slot, "virtual_value").unwrap().into_pointer_value();
            let unbuilt = self.builder.build_is_null(value, "unbuilt").unwrap();
            self.builder.build_conditional_branch(unbuilt, as_fields, as_value).unwrap();
            self.builder.position_at_end(as_fields);
            let field = self.builder.build_load(self.prim_type(prim), slot, "virtual_field").unwrap();
            self.builder.build_unconditional_branch(done).unwrap();
            self.builder.position_at_end(as_value);
            let read = self.read_record_field(id, index, prim, value)?;
            let read_end = self.builder.get_insert_block().ok_or("no block")?;
            self.builder.build_unconditional_branch(done).unwrap();
            self.builder.position_at_end(done);
            let phi = self.builder.build_phi(self.prim_type(prim), "field_value").unwrap();
            phi.add_incoming(&[(&field, as_fields), (&read, read_end)]);
            return Ok(phi.as_basic_value());
        }
        let mark = self.temporaries.len();
        let target = self.compile_argument(&args[0])?;
        let value = self.read_record_field(id, index, prim, target)?;
        self.release_arguments(mark)?;
        Ok(value)
    }

    /// The primitive field `index` of `target`, a value hinted to be an
    /// instance of the type `id` (borrowed): loaded in place from a record
    /// of the type, read by the runtime from anything else, which raises
    /// the cast error a wrong hint gives.
    fn read_record_field(&mut self, id: usize, index: usize, prim: Prim, target: PointerValue<'ctx>) -> Result<BasicValueEnum<'ctx>, String> {
        let raw_type = self.prim_type(prim);
        if !self.record_types[id].is_record {
            return self.read_field_through_runtime(id, index, prim, target);
        }
        // A record in its own layout, of this type: the field loaded where
        // it is. Anything else (another type, a record as a map, not a
        // record) through the runtime, which reads it or raises.
        let ptr = self.context.ptr_type(AddressSpace::default());
        let i8_type = self.context.i8_type();
        let expected = self.record_info(id)?;
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("no function")?;
        let check_tag = self.context.append_basic_block(function, "field_tag");
        let check_type = self.context.append_basic_block(function, "field_type");
        let fast = self.context.append_basic_block(function, "field_fast");
        let slow = self.context.append_basic_block(function, "field_slow");
        let done = self.context.append_basic_block(function, "field_done");
        let is_null = self.builder.build_is_null(target, "field_target_null").unwrap();
        let immediate = self.is_immediate(target);
        let not_box = self.builder.build_or(is_null, immediate, "field_not_box").unwrap();
        self.builder.build_conditional_branch(not_box, slow, check_tag).unwrap();

        self.builder.position_at_end(check_tag);
        let offset = |n: usize| self.context.i64_type().const_int(n as u64, false);
        let tag_at = unsafe { self.builder.build_gep(i8_type, target, &[offset(clorus_runtime::value::VALUE_TAG_OFFSET)], "tag_at") }.unwrap();
        let tag = self.invariant_load(i8_type.into(), tag_at, "tag").into_int_value();
        let record_tag = i8_type.const_int(clorus_runtime::value::ValueTag::Record as u64, false);
        let is_record = self.builder.build_int_compare(IntPredicate::EQ, tag, record_tag, "is_record").unwrap();
        self.builder.build_conditional_branch(is_record, check_type, slow).unwrap();

        self.builder.position_at_end(check_type);
        let data_at = unsafe { self.builder.build_gep(i8_type, target, &[offset(clorus_runtime::value::VALUE_DATA_OFFSET)], "data_at") }.unwrap();
        let block = self.invariant_load(ptr.into(), data_at, "record").into_pointer_value();
        let info_at = unsafe { self.builder.build_gep(i8_type, block, &[offset(clorus_runtime::record::RECORD_INFO_OFFSET)], "info_at") }.unwrap();
        let info = self.invariant_load(ptr.into(), info_at, "info").into_pointer_value();
        let same = self.builder.build_int_compare(IntPredicate::EQ, info, expected, "same_type").unwrap();
        self.builder.build_conditional_branch(same, fast, slow).unwrap();

        self.builder.position_at_end(fast);
        let field_offset = clorus_runtime::record::RECORD_FIELDS_OFFSET + 8 * index;
        let field_at = unsafe { self.builder.build_gep(i8_type, block, &[offset(field_offset)], "field_at") }.unwrap();
        let fast_value = self.invariant_load(raw_type, field_at, "field");
        self.builder.build_unconditional_branch(done).unwrap();

        self.builder.position_at_end(slow);
        let slow_value = self.read_field_through_runtime(id, index, prim, target)?;
        let slow_end = self.builder.get_insert_block().ok_or("no block")?;
        self.builder.build_unconditional_branch(done).unwrap();

        self.builder.position_at_end(done);
        let value = self.builder.build_phi(raw_type, "field_value").unwrap();
        value.add_incoming(&[(&fast_value, fast), (&slow_value, slow_end)]);
        Ok(value.as_basic_value())
    }

    /// The primitive field `index` of `target`, an instance of the type
    /// `id`, read by the runtime: raises the cast error a wrong hint gives
    /// when `target` is not one.
    fn read_field_through_runtime(&mut self, id: usize, index: usize, prim: Prim, target: PointerValue<'ctx>) -> Result<BasicValueEnum<'ctx>, String> {
        let type_value = self.prototype_var(id);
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
        let failed = self.builder.build_int_compare(IntPredicate::EQ, found, i32_type.const_zero(), "not_instance").unwrap();
        self.raise_when_with(failed, "clorus_record_cast_error", &[target.into(), type_value.into()])?;
        Ok(self.builder.build_load(raw_type, out, "field_value").unwrap())
    }
}

/// Whether `expr` uses the local `name` only as `(.-field name)` of one of
/// `fields`: a virtual record's whole use (see `CodeGen::virtual_record`).
fn only_fields_read(name: &str, fields: &[String], expr: &Expr) -> bool {
    let is_name = |target: &Expr| match target {
        Expr::Symbol(s) => s == name,
        Expr::Hinted { expr, .. } => matches!(expr.as_ref(), Expr::Symbol(s) if s == name),
        _ => false,
    };
    match expr {
        Expr::Symbol(s) => s != name,
        Expr::Call { func, args, .. } if func == "__clorus_field" => match args.as_slice() {
            [target, Expr::Keyword(field)] if is_name(target) => fields.contains(field),
            _ => args.iter().all(|arg| only_fields_read(name, fields, arg)),
        },
        Expr::Call { func, .. } if func == name => false,
        Expr::SetBang { target, .. } if target == name => false,
        // A closure would capture it; a binding of the same name (or a
        // pattern that may bind it) shadows it: either way, not followed.
        Expr::Fn { .. }
        | Expr::FnMulti { .. }
        | Expr::Letfn { .. }
        | Expr::Defn { .. }
        | Expr::DefnMulti { .. }
        | Expr::Try { .. } => !mentions(name, expr),
        Expr::Let { bindings, .. } | Expr::Loop { bindings, .. }
            if bindings.iter().any(|(pattern, _)| !matches!(pattern, Pattern::Symbol(s) if s != name)) =>
        {
            !mentions(name, expr)
        }
        _ => expr.children().into_iter().all(|child| only_fields_read(name, fields, child)),
    }
}

/// The argument at `k` of each `recur` of `count` arguments in `expr` that
/// goes to the loop `expr` is the body of: none in a nested loop or
/// function, which `recur` goes to instead.
fn recur_args<'e>(k: usize, count: usize, expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Recur { args } => {
            if args.len() == count {
                out.push(&args[k]);
            }
        }
        Expr::Loop { .. } | Expr::Fn { .. } | Expr::FnMulti { .. } | Expr::Defn { .. } | Expr::DefnMulti { .. } => {}
        // Its functions' recurs are theirs; its body's, the loop's.
        Expr::Letfn { body, .. } => recur_args(k, count, body, out),
        _ => {
            for child in expr.children() {
                recur_args(k, count, child, out);
            }
        }
    }
}

/// Whether `expr` mentions the name `name` anywhere.
fn mentions(name: &str, expr: &Expr) -> bool {
    match expr {
        Expr::Symbol(s) => s == name,
        Expr::Call { func, .. } if func == name => true,
        Expr::SetBang { target, .. } if target == name => true,
        _ => expr.children().into_iter().any(|child| mentions(name, child)),
    }
}
