//! Code as data: reader forms as runtime values and back, for macros, which
//! receive the forms of their call as values and return a form as a value.

use std::ffi::CString;

use clorus_runtime::value::{clorus_release, Value, ValueTag};
use clorus_syntax::pos::Pos;
use clorus_syntax::reader::Form;

/// The runtime value of `form`, as quoting it would give. The caller owns
/// the returned reference.
pub fn to_value(form: &Form) -> *mut Value {
    use clorus_runtime::{list, map, set, vector};
    match form {
        Form::Nil => Value::nil(),
        Form::Bool(b) => Value::boolean(*b),
        Form::Long(n) => Value::long(*n),
        Form::Double(n) => Value::double(*n),
        Form::String(s) => Value::string(s),
        Form::Char(c) => Value::char(*c),
        Form::Regex(source) => borrowed(Value::string(source), clorus_runtime::regex::clorus_re_pattern),
        Form::Symbol(name) => {
            let name = CString::new(name.as_str()).expect("symbol names hold no NUL");
            clorus_runtime::value::clorus_symbol(name.as_ptr())
        }
        Form::Keyword(name) => {
            let name = CString::new(name.as_str()).expect("keyword names hold no NUL");
            clorus_runtime::keyword::clorus_keyword(name.as_ptr())
        }
        // Built back to front: cons adds at the front. Its place in the
        // source is its :line and :column metadata, as Clojure's reader
        // gives a list.
        Form::List(items, pos) => {
            let list = items.iter().rev().fold(list::clorus_list_empty(), |list, item| {
                conj(list, to_value(item), list::clorus_list_cons)
            });
            if !pos.is_known() {
                return list;
            }
            let at = Form::Map(vec![
                (Form::Keyword("line".into()), Form::Long(pos.line as i64)),
                (Form::Keyword("column".into()), Form::Long(pos.column as i64)),
            ]);
            let meta = to_value(&at);
            let with = clorus_runtime::var::clorus_with_meta(list, meta);
            [list, meta].into_iter().for_each(|v| clorus_release(v));
            with
        }
        Form::Vector(items) => items
            .iter()
            .fold(vector::clorus_vector_empty(), |vec, item| conj(vec, to_value(item), vector::clorus_vector_conj)),
        Form::Set(items) => {
            items.iter().fold(set::clorus_set_empty(), |set, item| conj(set, to_value(item), set::clorus_set_conj))
        }
        Form::Map(entries) => entries.iter().fold(map::clorus_map_empty(), |map, (k, v)| {
            let (key, value) = (to_value(k), to_value(v));
            let next = map::clorus_map_assoc(map, key, value);
            [map, key, value].into_iter().for_each(|v| clorus_release(v));
            next
        }),
        Form::Meta { meta, form } => {
            let (value, meta) = (to_value(form), to_value(meta));
            let with = clorus_runtime::var::clorus_with_meta(value, meta);
            [value, meta].into_iter().for_each(|v| clorus_release(v));
            with
        }
        // A tag with no data reader reads as its form.
        Form::Tagged { form, .. } => to_value(form),
    }
}

/// `add(coll, item)`, releasing both: the runtime's collection functions
/// borrow their arguments.
fn conj(coll: *mut Value, item: *mut Value, add: extern "C" fn(*mut Value, *mut Value) -> *mut Value) -> *mut Value {
    let next = add(coll, item);
    clorus_release(coll);
    clorus_release(item);
    next
}

fn borrowed(arg: *mut Value, f: extern "C" fn(*mut Value) -> *mut Value) -> *mut Value {
    let result = f(arg);
    clorus_release(arg);
    result
}

/// The form `value` is, for the compiler to analyze. Borrows `value`.
/// Values that are not code (an atom, a function) are an error, as
/// Clojure's compiler can't embed them in code it compiles either.
pub fn from_value(value: *mut Value) -> Result<Form, String> {
    if value.is_null() {
        return Ok(Form::Nil);
    }
    let form = unsafe {
        let v = &*value;
        match v.tag() {
            ValueTag::Nil => Form::Nil,
            ValueTag::Bool => Form::Bool(v.as_bool()),
            ValueTag::Long => Form::Long(v.as_long()),
            ValueTag::Double => Form::Double(v.as_double()),
            ValueTag::String => Form::String(v.as_string().to_string()),
            ValueTag::Char => Form::Char(v.as_char()),
            ValueTag::Symbol => Form::Symbol(v.as_symbol().to_string()),
            ValueTag::Keyword => Form::Keyword(v.as_keyword().trim_start_matches(':').to_string()),
            ValueTag::Regex => Form::Regex(
                clorus_runtime::regex::pattern_of(value).expect("a regex value holds a pattern").source.clone(),
            ),
            ValueTag::Vector => Form::Vector(elements(value)?),
            ValueTag::HashSet => Form::Set(elements(value)?),
            ValueTag::HashMap => Form::Map(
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
            ValueTag::List | ValueTag::LazySeq | ValueTag::SeqNode | ValueTag::VectorSeq => {
                Form::List(elements(value)?, Pos::NONE)
            }
            other => {
                return Err(format!(
                    "a macro returned a {} value, which is not code",
                    clorus_runtime::value::tag_name(other)
                ))
            }
        }
    };
    with_meta(value, form)
}

/// The elements of a seqable value, as forms.
fn elements(coll: *mut Value) -> Result<Vec<Form>, String> {
    use clorus_runtime::collections::{clorus_first, clorus_rest, clorus_seq};
    let is_empty = |seq: *mut Value| seq.is_null() || unsafe { (*seq).tag() } == ValueTag::Nil;
    let mut forms = Vec::new();
    let mut seq = clorus_seq(coll);
    while !is_empty(seq) {
        let first = clorus_first(seq);
        let form = from_value(first);
        clorus_release(first);
        let rest = clorus_rest(seq);
        clorus_release(seq);
        seq = clorus_seq(rest);
        clorus_release(rest);
        forms.push(form?);
    }
    if !seq.is_null() {
        clorus_release(seq);
    }
    Ok(forms)
}

/// `form` with the metadata `value` carries, if any.
fn with_meta(value: *mut Value, form: Form) -> Result<Form, String> {
    let meta = clorus_runtime::var::clorus_meta(value);
    if meta.is_null() {
        return Ok(form);
    }
    let result = if unsafe { (*meta).tag() } == ValueTag::Nil {
        Ok(form)
    } else {
        from_value(meta).map(|meta| placed(form, meta))
    };
    clorus_release(meta);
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
