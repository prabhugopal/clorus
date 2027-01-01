//! Code as data: reader forms as runtime values and back, for macros, which
//! receive the forms of their call as values and return a form as a value,
//! and for `read-string` and `clojure.edn`, which read text to values.

use std::ffi::CString;

use crate::value::{clorus_release, Value, ValueTag};
use clorus_syntax::pos::Pos;
use clorus_syntax::reader::Form;

/// The runtime value of code `form`, as quoting it would give, each list
/// with its place as `:line` and `:column` metadata. The caller owns the
/// returned reference. Code's only tagged literals are the default data
/// readers' (`#uuid`, `#inst`): the reader rejects any other tag in code.
/// An exception value when one of them does not read.
pub fn to_value(form: &Form) -> *mut Value {
    Values { positions: true, tagged: &mut |tag: &str, value| {
        let result = crate::instant::default_reader(tag, value);
        unsafe { crate::value::clorus_release(value) };
        result.unwrap_or_else(|| unreachable!("the reader rejects the tag #{tag} in code"))
    } }
    .of(form)
}

/// How forms become values.
pub struct Values<'t> {
    /// Whether a list gets its place as metadata (code does; text read by
    /// `read-string` does not, as Clojure's).
    pub positions: bool,
    /// The value of a tagged literal: called with the tag and the tagged
    /// value (owned), it returns a value or an exception value (owned).
    pub tagged: &'t mut dyn FnMut(&str, *mut Value) -> *mut Value,
}

impl Values<'_> {
    /// The value of `form`, owned: an exception value when a tagged
    /// literal's reader threw one.
    pub fn of(&mut self, form: &Form) -> *mut Value {
        let mut thrown = None;
        let value = self.convert(form, &mut thrown);
        match thrown {
            Some(exception) => {
                unsafe { clorus_release(value) };
                exception
            }
            None => value,
        }
    }

    /// The value of `form`; a tagged literal whose reader throws leaves its
    /// exception in `thrown` (the first only) and nil in its place.
    fn convert(&mut self, form: &Form, thrown: &mut Option<*mut Value>) -> *mut Value {
        use crate::{list, map, set, vector};
        match form {
            Form::Nil => Value::nil(),
            Form::Bool(b) => Value::boolean(*b),
            Form::Long(n) => Value::long(*n),
            Form::Double(n) => Value::double(*n),
            Form::BigNum(text) => crate::bignum::literal(text).expect("the reader's canonical text"),
            Form::String(s) => Value::string(s),
            Form::Char(c) => Value::char(*c),
            Form::Regex(source) => borrowed(Value::string(source), crate::regex::clorus_re_pattern),
            Form::Symbol(name) => {
                let name = CString::new(name.as_str()).expect("symbol names hold no NUL");
                unsafe { crate::value::clorus_symbol(name.as_ptr()) }
            }
            Form::Keyword(name) => {
                let name = CString::new(name.as_str()).expect("keyword names hold no NUL");
                unsafe { crate::keyword::clorus_keyword(name.as_ptr()) }
            }
            // Built back to front: cons adds at the front. Its place in the
            // source is its :line and :column metadata, as Clojure's reader
            // gives a list.
            Form::List(items, pos) => {
                let mut list = list::clorus_list_empty();
                for item in items.iter().rev() {
                    let item = self.convert(item, thrown);
                    list = conj(list, item, list::clorus_list_cons);
                }
                if !self.positions || !pos.is_known() {
                    return list;
                }
                let at = Form::Map(vec![
                    (Form::Keyword("line".into()), Form::Long(pos.line as i64)),
                    (Form::Keyword("column".into()), Form::Long(pos.column as i64)),
                ]);
                let meta = self.convert(&at, thrown);
                let with = unsafe { crate::var::clorus_with_meta(list, meta) };
                crate::value::release_all([list, meta]);
                with
            }
            Form::Vector(items) => {
                let mut vec = vector::clorus_vector_empty();
                for item in items {
                    let item = self.convert(item, thrown);
                    vec = conj(vec, item, vector::clorus_vector_conj);
                }
                vec
            }
            Form::Set(items) => {
                let mut set = set::clorus_set_empty();
                for item in items {
                    let item = self.convert(item, thrown);
                    set = conj(set, item, set::clorus_set_conj);
                }
                set
            }
            Form::Map(entries) => {
                let mut map = map::clorus_map_empty();
                for (k, v) in entries {
                    let (key, value) = (self.convert(k, thrown), self.convert(v, thrown));
                    let next = unsafe { map::clorus_map_assoc(map, key, value) };
                    crate::value::release_all([map, key, value]);
                    map = next;
                }
                map
            }
            Form::Meta { meta, form } => {
                // Merged into a list's place (explicit keys win), as
                // Clojure's reader merges them.
                let merged;
                let meta = match (form.as_ref(), meta.as_ref()) {
                    (Form::List(_, pos), Form::Map(entries)) if self.positions && pos.is_known() => {
                        let place = [("line", pos.line), ("column", pos.column)];
                        // Its place, each key given its explicit value,
                        // then the other explicit keys: Clojure's order.
                        let mut all: Vec<(Form, Form)> = place
                            .iter()
                            .map(|(key, n)| {
                                let key = Form::Keyword((*key).into());
                                let value = entries.iter().find(|(k, _)| *k == key).map_or(Form::Long(i64::from(*n)), |(_, v)| v.clone());
                                (key, value)
                            })
                            .collect();
                        let given: Vec<(Form, Form)> = entries.iter().filter(|(k, _)| !all.iter().any(|(key, _)| key == k)).cloned().collect();
                        all.extend(given);
                        merged = Form::Map(all);
                        &merged
                    }
                    (_, meta) => meta,
                };
                let (value, meta) = (self.convert(form, thrown), self.convert(meta, thrown));
                let with = unsafe { crate::var::clorus_with_meta(value, meta) };
                crate::value::release_all([value, meta]);
                with
            }
            Form::Tagged { tag, form } => {
                let value = self.convert(form, thrown);
                if thrown.is_some() {
                    return value;
                }
                let result = (self.tagged)(tag, value);
                if unsafe { crate::value::clorus_is_exception(result) } {
                    *thrown = Some(result);
                    return Value::nil();
                }
                result
            }
        }
    }
}

/// `add(coll, item)`, releasing both: the runtime's collection functions
/// borrow their arguments.
fn conj(coll: *mut Value, item: *mut Value, add: unsafe extern "C" fn(*mut Value, *mut Value) -> *mut Value) -> *mut Value {
    let next = unsafe { add(coll, item) };
    unsafe { clorus_release(coll) };
    unsafe { clorus_release(item) };
    next
}

fn borrowed(arg: *mut Value, f: unsafe extern "C" fn(*mut Value) -> *mut Value) -> *mut Value {
    let result = unsafe { f(arg) };
    unsafe { clorus_release(arg) };
    result
}

/// The form `value` is, for the compiler to analyze. Borrows `value`.
/// Values that are not code (an atom, a function) are an error, as
/// Clojure's compiler can't embed them in code it compiles either.
///
/// # Safety
///
/// `value` is null or a live value, borrowed: see the [calling convention](crate#calling-convention).
pub unsafe fn from_value(value: *mut Value) -> Result<Form, String> {
    if value.is_null() {
        return Ok(Form::Nil);
    }
    let form = {
        // Read through the pointer only once its tag says it is a box: a
        // long may be held in the pointer itself.
        let v = || unsafe { &*value };
        match unsafe { crate::value::tag_of(value) } {
            ValueTag::Nil => Form::Nil,
            ValueTag::Bool => Form::Bool(unsafe { v().as_bool() }),
            ValueTag::Long => Form::Long(unsafe { crate::value::long_of(value) }),
            ValueTag::Double => Form::Double(unsafe { v().as_double() }),
            ValueTag::BigInt | ValueTag::Ratio => Form::BigNum(unsafe { crate::bignum::printed(value) }),
            ValueTag::Decimal => Form::BigNum(unsafe { crate::decimal::printed(value) }),
            ValueTag::String => Form::String(unsafe { v().as_string() }.to_string()),
            ValueTag::Char => Form::Char(unsafe { v().as_char() }),
            ValueTag::Symbol => Form::Symbol(unsafe { v().as_symbol() }.to_string()),
            ValueTag::Keyword => Form::Keyword(unsafe { v().as_keyword() }.trim_start_matches(':').to_string()),
            ValueTag::Regex => Form::Regex(
                unsafe { crate::regex::pattern_of(value) }.expect("a regex value holds a pattern").source.clone(),
            ),
            ValueTag::Vector => Form::Vector(elements(value)?),
            ValueTag::HashSet => Form::Set(elements(value)?),
            ValueTag::HashMap | ValueTag::Record => Form::Map(
                elements(value)?
                    .into_iter()
                    .map(|entry| match entry {
                        Form::Vector(mut kv) if kv.len() == 2 => {
                            let v = kv.pop().expect("two items");
                            (kv.pop().expect("two items"), v)
                        }
                        other => unreachable!("a map's seq holds [key value] entries, not {other:?}"),
                    })
                    .collect(),
            ),
            // Lists and every other seq (concat, map, a lazy seq) are lists of code.
            tag if tag.is_seq() => Form::List(elements(value)?, Pos::NONE),
            // A UUID or an instant is code as its literal is.
            ValueTag::Uuid | ValueTag::Inst => {
                let (tag, text) = crate::instant::literal(value).expect("a UUID or an instant");
                Form::Tagged { tag: tag.to_string(), form: Box::new(Form::String(text)) }
            }
            other => {
                return Err(format!(
                    "a {} value is not code",
                    crate::value::tag_name(other)
                ))
            }
        }
    };
    with_meta(value, form)
}

/// The elements of a seqable value, as forms.
fn elements(coll: *mut Value) -> Result<Vec<Form>, String> {
    use crate::collections::{clorus_first, clorus_rest, clorus_seq};
    let is_empty = |seq: *mut Value| seq.is_null() || unsafe { crate::value::tag_of(seq) } == ValueTag::Nil;
    let mut forms = Vec::new();
    let mut seq = unsafe { clorus_seq(coll) };
    while !is_empty(seq) {
        let first = unsafe { clorus_first(seq) };
        let form = unsafe { from_value(first) };
        unsafe { clorus_release(first) };
        let rest = unsafe { clorus_rest(seq) };
        unsafe { clorus_release(seq) };
        seq = unsafe { clorus_seq(rest) };
        unsafe { clorus_release(rest) };
        forms.push(form?);
    }
    if !seq.is_null() {
        unsafe { clorus_release(seq) };
    }
    Ok(forms)
}

/// `form` with the metadata `value` carries, if any.
fn with_meta(value: *mut Value, form: Form) -> Result<Form, String> {
    let meta = unsafe { crate::var::clorus_meta(value) };
    if meta.is_null() {
        return Ok(form);
    }
    let result = if unsafe { crate::value::tag_of(meta) } == ValueTag::Nil {
        Ok(form)
    } else {
        unsafe { from_value(meta) }.map(|meta| placed(form, meta))
    };
    unsafe { clorus_release(meta) };
    result
}

/// `form` with metadata `meta`: a list's `:line` and `:column` are its
/// position, and any other metadata stays metadata.
fn placed(form: Form, meta: Form) -> Form {
    let (mut form, Form::Map(entries)) = (form, meta) else { unreachable!("metadata is a map") };
    let number = |key: &str| {
        entries.iter().find_map(|(k, v)| match (k, v) {
            (Form::Keyword(k), Form::Long(n)) if k == key && *n > 0 => Some(*n as usize),
            _ => None,
        })
    };
    let rest: Vec<(Form, Form)> = match (&mut form, number("line"), number("column")) {
        (Form::List(_, pos), Some(line), Some(column)) => {
            *pos = Pos::new(line, column);
            entries
                .into_iter()
                .filter(|(k, _)| !matches!(k, Form::Keyword(k) if k == "line" || k == "column"))
                .collect()
        }
        _ => entries,
    };
    if rest.is_empty() {
        form
    } else {
        Form::Meta { meta: Box::new(Form::Map(rest)), form: Box::new(form) }
    }
}
