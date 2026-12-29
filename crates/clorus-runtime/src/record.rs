//! A `defrecord`'s instance in a layout of its own: its type, then its
//! fields, a `^double` or `^long` one as its raw bits, in one block (see
//! docs/design/RECORDS.md, phase 2). A record does what hot code asks of
//! it (built, freed, counted, a field read, assoc'd) itself; everything
//! else works on its *map form*, the same record as a map carrying its
//! type (`map_form`), equal to it, which the map code knows.

use std::alloc::Layout;
use std::sync::Arc;

use crate::interfaces::{
    Associative, ContainsKey, Counted, ILookup, IPersistentCollection, Raises, Seqable, ValueType,
};
use crate::map::{ClorusHashMap, FieldType, TypeInfo};
use crate::value::{clorus_release, clorus_retain, Value, ValueTag};

/// A record's block. `fields` holds `len` slots: a primitive field's bits,
/// or an owned value (never null: nil is nil's value).
#[repr(C)]
pub struct Record {
    /// Its type, kept for the program's life (`keep_type`).
    info: *const TypeInfo,
    /// Null, or a map of the keys `assoc` added that are not fields, owned.
    extra: *mut Value,
    len: u32,
    fields: [u64; 0],
}

/// Where compiled code finds a record's type and its fields (see the
/// compiler's `records`).
pub const RECORD_INFO_OFFSET: usize = std::mem::offset_of!(Record, info);
pub const RECORD_FIELDS_OFFSET: usize = std::mem::offset_of!(Record, fields);

fn layout(len: usize) -> Layout {
    Layout::from_size_align(std::mem::size_of::<Record>() + len * 8, std::mem::align_of::<Record>())
        .expect("a record's size fits")
}

/// Keep `info`, a record type's, for the program's life, as a class
/// lives: so its records hold it without counting it.
pub(crate) fn keep_type(info: &Arc<TypeInfo>) {
    std::mem::forget(Arc::clone(info));
}

/// The record `val` is (its tag is `Record`).
pub(crate) unsafe fn of<'a>(val: *mut Value) -> &'a Record {
    unsafe { &*((*val).as_ptr() as *const Record) }
}

/// Whether `val` is a record in this layout.
pub(crate) unsafe fn is_record(val: *mut Value) -> bool {
    !val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Record
}

impl Record {
    pub(crate) fn info(&self) -> &'static TypeInfo {
        unsafe { &*self.info }
    }

    fn slots(&self) -> &[u64] {
        unsafe { std::slice::from_raw_parts(self.fields.as_ptr(), self.len as usize) }
    }

    /// The field at `index`, as a value, owned.
    pub(crate) unsafe fn field(&self, index: usize) -> *mut Value {
        let bits = self.slots()[index];
        match self.info().field_types.get(index) {
            Some(FieldType::Double) => Value::double(f64::from_bits(bits)),
            Some(FieldType::Long) => Value::long(bits as i64),
            _ => unsafe { crate::interfaces::retained(bits as *mut Value) },
        }
    }

    /// Its keys that are not fields, borrowed, when it has some.
    fn extra(&self) -> Option<&ClorusHashMap> {
        (!self.extra.is_null()).then(|| unsafe { &*((*self.extra).as_ptr() as *const ClorusHashMap) })
    }

    fn count(&self) -> u64 {
        self.len as u64 + self.extra().map_or(0, |m| m.count())
    }
}

/// A new record of type `info`: its fields' slots `slots` (whose values it
/// takes), and `extra` (which it takes; null for none).
unsafe fn alloc(info: &'static TypeInfo, slots: &[u64], extra: *mut Value) -> *mut Value {
    let block = unsafe { block(info, slots.len(), extra) };
    unsafe { std::ptr::copy_nonoverlapping(slots.as_ptr(), (*block).fields.as_mut_ptr(), slots.len()) };
    Value::from_ptr(ValueTag::Record, block as *mut u8)
}

/// A record block of type `info` with `len` fields, not yet set.
unsafe fn block(info: &'static TypeInfo, len: usize, extra: *mut Value) -> *mut Record {
    let layout = layout(len);
    let block = unsafe { std::alloc::alloc(layout) } as *mut Record;
    if block.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    unsafe { block.write(Record { info, extra, len: len as u32, fields: [] }) };
    block
}

/// The slot `val` makes for field `index` of `info`: a primitive field's
/// bits, the value retained otherwise. Err: the error a value the field
/// cannot hold raises (`val` must already be converted, as `->R`'s hinted
/// parameters and `convert_field` convert it).
unsafe fn slot(info: &TypeInfo, index: usize, val: *mut Value) -> Result<u64, *mut Value> {
    let is = |tag| !val.is_null() && unsafe { crate::value::tag_of(val) } == tag;
    match info.field_types.get(index) {
        Some(FieldType::Double) if is(ValueTag::Double) => Ok(unsafe { (*val).as_double() }.to_bits()),
        Some(FieldType::Long) if is(ValueTag::Long) => Ok(unsafe { crate::value::long_of(val) } as u64),
        Some(FieldType::Double) => Err(crate::protocols::cast_error(nil_for(val), "java.lang.Double")),
        Some(FieldType::Long) => Err(crate::protocols::cast_error(nil_for(val), "java.lang.Long")),
        _ => {
            let val = nil_for(val);
            unsafe { clorus_retain(val) };
            Ok(val as u64)
        }
    }
}

fn nil_for(val: *mut Value) -> *mut Value {
    if val.is_null() { Value::nil() } else { val }
}

/// Release the values among `slots` (fields of `info`).
unsafe fn release_slots(info: &TypeInfo, slots: &[u64]) {
    for (index, &bits) in slots.iter().enumerate() {
        if !matches!(info.field_types.get(index), Some(FieldType::Double | FieldType::Long)) {
            unsafe { clorus_release(bits as *mut Value) };
        }
    }
}

/// `(->R fields...)` of a record type `info`: its fields `values`, in
/// declared order (borrowed), already converted.
pub(crate) unsafe fn build(info: &'static TypeInfo, values: &[*mut Value]) -> *mut Value {
    let mut slots = Vec::with_capacity(values.len());
    for (index, &val) in values.iter().enumerate() {
        match unsafe { slot(info, index, val) } {
            Ok(bits) => slots.push(bits),
            Err(e) => {
                unsafe { release_slots(info, &slots) };
                return e;
            }
        }
    }
    unsafe { alloc(info, &slots, std::ptr::null_mut()) }
}

/// Free the record block `record` (its value's box is the caller's).
pub(crate) unsafe fn free(record: *mut Record) {
    let r = unsafe { &*record };
    unsafe { release_slots(r.info(), r.slots()) };
    if !r.extra.is_null() {
        unsafe { clorus_release(r.extra) };
    }
    unsafe { std::alloc::dealloc(record as *mut u8, layout(r.len as usize)) };
}

/// A copy of `r` whose field `index` is `slot` (taken), or with `extra`
/// (taken) for its extra keys; its other fields' values retained.
unsafe fn copy_with(r: &Record, replace: Option<(usize, u64)>, extra: Option<*mut Value>) -> *mut Value {
    let info = r.info();
    let mut slots = r.slots().to_vec();
    for (index, bits) in slots.iter_mut().enumerate() {
        if replace.is_some_and(|(at, _)| at == index) {
            *bits = replace.unwrap().1;
        } else if !matches!(info.field_types.get(index), Some(FieldType::Double | FieldType::Long)) {
            unsafe { clorus_retain(*bits as *mut Value) };
        }
    }
    let extra = extra.unwrap_or_else(|| {
        if !r.extra.is_null() {
            unsafe { clorus_retain(r.extra) };
        }
        r.extra
    });
    unsafe { alloc(info, &slots, extra) }
}

/// The record `val` as a map carrying its type, owned: its fields in
/// declared order, then its extra keys, and its metadata.
pub(crate) unsafe fn map_form(val: *mut Value) -> Raises<*mut Value> {
    let r = unsafe { of(val) };
    let info = r.info();
    let keys = info.field_keywords();
    let type_info = unsafe {
        Arc::increment_strong_count(r.info);
        Arc::from_raw(r.info)
    };
    let mut map = if (r.len as usize) <= crate::map::ARRAY_MAP_LIMIT {
        let entries = (0..r.len as usize)
            .map(|i| {
                let key = keys[i] as *mut Value;
                unsafe { clorus_retain(key) };
                (key, unsafe { r.field(i) })
            })
            .collect();
        ClorusHashMap::array_map(entries, Some(type_info))
    } else {
        let mut map = ClorusHashMap::empty_typed(Some(type_info));
        for (i, &key) in keys.iter().enumerate() {
            let value = unsafe { r.field(i) };
            let next = unsafe { ClorusHashMap::assoc(map, key as *mut Value, value) };
            unsafe { clorus_release(value) };
            unsafe { crate::map::release_map(map) };
            map = next?;
        }
        map
    };
    if let Some(extra) = r.extra() {
        for (key, value) in extra.entries_iter() {
            let next = unsafe { ClorusHashMap::assoc(map, key, value) };
            unsafe { crate::map::release_map(map) };
            map = next?;
        }
    }
    let form = Value::from_ptr(ValueTag::HashMap, map as *mut u8);
    Ok(crate::value::keeping_meta(val, form))
}

/// `f` of the record `val`'s map form, which it borrows.
pub(crate) unsafe fn with_map_form<T>(val: *mut Value, f: impl FnOnce(*mut Value) -> Raises<T>) -> Raises<T> {
    let form = unsafe { map_form(val) }?;
    let result = f(form);
    unsafe { clorus_release(form) };
    result
}

/// The value at `key` in the record `val`, owned, when it has one.
pub(crate) unsafe fn get(val: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
    let r = unsafe { of(val) };
    if let Some(index) = r.info().field_index(key) {
        return Ok(Some(unsafe { r.field(index) }));
    }
    match r.extra() {
        Some(extra) => Ok(extra.lookup(key)?.map(|v| unsafe { crate::interfaces::retained(v) })),
        None => Ok(None),
    }
}

/// `(assoc val key value)` of the record `val`: a field replaced, as the
/// field holds it, or another key added to its extra keys. Its metadata
/// is kept, as Clojure's records keep it.
pub(crate) unsafe fn assoc(val: *mut Value, key: *mut Value, value: *mut Value) -> Raises<*mut Value> {
    let r = unsafe { of(val) };
    let info = r.info();
    let value = nil_for(value);
    let result = if let Some(index) = info.field_index(key) {
        let converted = unsafe { info.convert_field(key, value) }?;
        let stored = converted.unwrap_or(value);
        let bits = unsafe { slot(info, index, stored) };
        if let Some(c) = converted {
            unsafe { clorus_release(c) };
        }
        unsafe { copy_with(r, Some((index, bits?)), None) }
    } else {
        let base = if r.extra.is_null() { crate::map::clorus_map_empty() } else { unsafe { crate::interfaces::retained(r.extra) } };
        let extra = unsafe { crate::map::clorus_map_assoc(base, key, value) };
        unsafe { clorus_release(base) };
        if unsafe { crate::value::tag_of(extra) } == ValueTag::Exception {
            return Err(extra);
        }
        unsafe { copy_with(r, None, Some(extra)) }
    };
    Ok(crate::value::keeping_meta(val, result))
}

/// The type object of records in this layout (see crate::interfaces).
pub(crate) struct RecordType;
pub(crate) static RECORD: RecordType = RecordType;

impl ValueType for RecordType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        Some(self)
    }
    fn contains(&self) -> Option<&dyn ContainsKey> {
        Some(self)
    }
    fn associative(&self) -> Option<&dyn Associative> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
}

impl crate::interfaces::IObj for RecordType {
    /// A copy sharing its field values.
    unsafe fn share(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { copy_with(of(this), None, None) })
    }
}

impl Seqable for RecordType {
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        unsafe { with_map_form(this, |form| crate::map::MAP.seq(form)) }
    }
}

impl Counted for RecordType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { of(this) }.count() as i64)
    }
}

impl ILookup for RecordType {
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        unsafe { get(this, key) }
    }
}

impl ContainsKey for RecordType {
    unsafe fn contains_key(&self, this: *mut Value, key: *mut Value) -> Raises<bool> {
        let r = unsafe { of(this) };
        if r.info().field_index(key).is_some() {
            return Ok(true);
        }
        Ok(match r.extra() {
            Some(extra) => extra.lookup(key)?.is_some(),
            None => false,
        })
    }
}

impl Associative for RecordType {
    unsafe fn assoc(&self, this: *mut Value, key: *mut Value, val: *mut Value) -> Raises<*mut Value> {
        unsafe { assoc(this, key, val) }
    }
}

impl IPersistentCollection for RecordType {
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        unsafe { with_map_form(this, |form| crate::map::MAP.conj(form, item)) }
    }
    unsafe fn empty(&self, this: *mut Value) -> Raises<*mut Value> {
        Err(crate::error::raise(crate::error::Kind::Unsupported, &format!("Can't create empty: {}", unsafe { of(this) }.info().name)))
    }
}

/// `(= left right)` where one is a record in this layout: two of the same
/// type field by field; otherwise as their map forms.
pub(crate) unsafe fn equals(left: *mut Value, right: *mut Value) -> bool {
    if unsafe { is_record(left) && is_record(right) } {
        let (l, r) = unsafe { (of(left), of(right)) };
        if std::ptr::eq(l.info, r.info) {
            let fields_equal = l.slots().iter().zip(r.slots()).enumerate().all(|(index, (&a, &b))| {
                match l.info().field_types.get(index) {
                    // Numerically, as Clojure's `=` of doubles (0.0 = -0.0).
                    Some(FieldType::Double) => f64::from_bits(a) == f64::from_bits(b),
                    Some(FieldType::Long) => a == b,
                    _ => unsafe { crate::value::clorus_equals(a as *mut Value, b as *mut Value) },
                }
            });
            return fields_equal
                && match (l.extra.is_null(), r.extra.is_null()) {
                    (true, true) => true,
                    (false, false) => unsafe { crate::value::clorus_equals(l.extra, r.extra) },
                    _ => false,
                };
        }
    }
    let form = |v: *mut Value| if unsafe { is_record(v) } { unsafe { map_form(v) } } else { Ok(unsafe { crate::interfaces::retained(v) }) };
    let (Ok(a), Ok(b)) = (form(left), form(right)) else { return false };
    let equal = unsafe { crate::value::clorus_equals(a, b) };
    unsafe { clorus_release(a) };
    unsafe { clorus_release(b) };
    equal
}

impl Record {
    /// The raw slot of field `index`: a primitive field's bits.
    pub(crate) fn bits(&self, index: usize) -> Option<u64> {
        self.slots().get(index).copied()
    }
}

/// `(dissoc val key)` of the record `val`, as Clojure's: a field removed
/// leaves a plain map (its map form's dissoc); another key removed, or one
/// it lacks, gives a new record (Clojure's builds one either way).
pub(crate) unsafe fn dissoc(val: *mut Value, key: *mut Value) -> Raises<*mut Value> {
    let r = unsafe { of(val) };
    if r.info().field_index(key).is_some() {
        return unsafe {
            with_map_form(val, |form| {
                let result = crate::collections::clorus_map_dissoc(form, key);
                if crate::value::tag_of(result) == ValueTag::Exception { Err(result) } else { Ok(result) }
            })
        };
    }
    let unchanged = || Ok(crate::value::keeping_meta(val, unsafe { copy_with(r, None, None) }));
    let Some(extra) = r.extra() else { return unchanged() };
    if extra.lookup(key)?.is_none() {
        return unchanged();
    }
    let rest = unsafe { crate::collections::clorus_map_dissoc(r.extra, key) };
    if unsafe { crate::value::tag_of(rest) } == ValueTag::Exception {
        return Err(rest);
    }
    let rest = if unsafe { crate::collections::clorus_count(rest) } == 0 {
        unsafe { clorus_release(rest) };
        std::ptr::null_mut()
    } else {
        rest
    };
    Ok(crate::value::keeping_meta(val, unsafe { copy_with(r, None, Some(rest)) }))
}

/// The record type the var `var` holds the prototype of (borrowed), or
/// null when it holds no record type's: compiled code keeps it to check
/// that a value is one of its records (see the compiler's `records`).
///
/// # Safety
///
/// `var` is a live value: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_record_info(var: *mut Value) -> *const TypeInfo {
    unsafe {
        crate::var::with_root(var, |prototype| match crate::protocols::type_info(prototype) {
            Some(info) if info.kind == crate::map::TypeKind::Record => info as *const TypeInfo,
            _ => std::ptr::null(),
        })
    }
}

/// `(->R fields...)` as compiled code builds it: the record type the var
/// `var` holds the prototype of, its fields `slots` (`count` of them, in
/// declared order): a `^double` or `^long` field's bits, any other a value,
/// borrowed.
///
/// # Safety
///
/// `var` is a live value; `slots` points to `count` slots, each value among
/// them live: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_record_from_slots(var: *mut Value, slots: *const u64, count: u32) -> *mut Value {
    let info = unsafe { clorus_record_info(var) };
    if info.is_null() || unsafe { (*info).fields.len() } != count as usize {
        return crate::error::raise(crate::error::Kind::IllegalArgument, "new record: not a record type");
    }
    let info: &'static TypeInfo = unsafe { &*info };
    let slots = unsafe { std::slice::from_raw_parts(slots, count as usize) };
    let block = unsafe { block(info, slots.len(), std::ptr::null_mut()) };
    let fields = unsafe { (*block).fields.as_mut_ptr() };
    for (index, &bits) in slots.iter().enumerate() {
        let bits = match info.field_types.get(index) {
            Some(FieldType::Double | FieldType::Long) => bits,
            _ => {
                let val = nil_for(bits as *mut Value);
                unsafe { clorus_retain(val) };
                val as u64
            }
        };
        unsafe { fields.add(index).write(bits) };
    }
    Value::from_ptr(ValueTag::Record, block as *mut u8)
}
