//! Errors as Clorus raises them (see docs/design/ERRORS.md): each has a
//! kind and a message in Clorus's words, never Java's.
//!
//! An exception is a value of its own, of the class Clojure throws for its
//! error (`ArithmeticException`, `ExceptionInfo`), from the class table
//! (`clorus_syntax::classes`): `class`, `instance?` and `catch` all follow
//! Java's hierarchy there, so portable code catches what it does on the
//! JVM. Its kind, which `(ex-kind e)` returns, follows its class:
//! `(inc nil)` is `:nil`, as Clojure's is a NullPointerException;
//! `(count 5)` is `:unsupported`.

use crate::map::{ClorusHashMap, FieldType, TypeInfo, TypeKind};
use crate::value::{clorus_release, Value, ValueTag};
use clorus_syntax::classes::{self, Class};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// What kind of error an error is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A value used as a type it is not (Java's ClassCastException).
    Cast,
    /// nil used where a value is needed (NullPointerException).
    Nil,
    /// Overflow, division by zero (ArithmeticException).
    Arithmetic,
    /// An index outside a collection (IndexOutOfBoundsException).
    Index,
    /// A function called with a number of arguments it does not take
    /// (ArityException, an IllegalArgumentException).
    Arity,
    /// An argument a function does not take (IllegalArgumentException).
    IllegalArgument,
    /// An operation its target's state does not allow (IllegalStateException).
    IllegalState,
    /// An operation its target does not have (UnsupportedOperationException).
    Unsupported,
    /// A transient used after `persistent!` (IllegalAccessError, an Error).
    IllegalAccess,
    /// Input or output failed (IOException).
    Io,
    /// An `assert` failed (AssertionError, an Error).
    Assertion,
    /// Text the reader can't read (Clojure's reader throws a plain
    /// RuntimeException).
    Read,
    /// Code `eval` or `load-string` can't compile (Clojure's
    /// CompilerException, a RuntimeException).
    Compile,
    /// What Clojure throws as a plain RuntimeException: a failed agent, a
    /// transaction out of retries.
    Runtime,
    /// A future's code threw: deref throws this, caused by what it threw
    /// (Java's ExecutionException, an Exception but not a
    /// RuntimeException).
    Execution,
    /// A call with no stack left for it (StackOverflowError, an Error).
    StackOverflow,
    /// What code constructs as a plain Exception, Error or Throwable.
    Exception,
    Error,
    Throwable,
}

impl Kind {
    pub const ALL: [Kind; 19] = [
        Kind::Cast,
        Kind::Nil,
        Kind::Arithmetic,
        Kind::Index,
        Kind::Arity,
        Kind::IllegalArgument,
        Kind::IllegalState,
        Kind::Unsupported,
        Kind::IllegalAccess,
        Kind::Io,
        Kind::Assertion,
        Kind::Read,
        Kind::Compile,
        Kind::Runtime,
        Kind::Execution,
        Kind::StackOverflow,
        Kind::Exception,
        Kind::Error,
        Kind::Throwable,
    ];

    /// The kind's name, as `ex-kind` returns it (a keyword without `:`).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Cast => "cast",
            Kind::Nil => "nil",
            Kind::Arithmetic => "arithmetic",
            Kind::Index => "index",
            Kind::Arity => "arity",
            Kind::IllegalArgument => "illegal-argument",
            Kind::IllegalState => "illegal-state",
            Kind::Unsupported => "unsupported",
            Kind::IllegalAccess => "illegal-access",
            Kind::Io => "io",
            Kind::Assertion => "assertion",
            Kind::Read => "read",
            Kind::Compile => "compile",
            Kind::Runtime => "runtime",
            Kind::Execution => "execution",
            Kind::StackOverflow => "stack-overflow",
            Kind::Exception => "exception",
            Kind::Error => "error",
            Kind::Throwable => "throwable",
        }
    }

    /// The class of the exceptions of this kind the runtime raises.
    pub fn class(self) -> &'static Class {
        let class = match self {
            Kind::Cast => "ClassCastException",
            Kind::Nil => "NullPointerException",
            Kind::Arithmetic => "ArithmeticException",
            Kind::Index => "IndexOutOfBoundsException",
            Kind::Arity => "ArityException",
            Kind::IllegalArgument => "IllegalArgumentException",
            Kind::IllegalState => "IllegalStateException",
            Kind::Unsupported => "UnsupportedOperationException",
            Kind::IllegalAccess => "IllegalAccessError",
            Kind::Io => "IOException",
            Kind::Assertion => "AssertionError",
            Kind::Read => "ReaderException",
            Kind::Compile => "CompilerException",
            Kind::Runtime => "RuntimeException",
            Kind::Execution => "ExecutionException",
            Kind::StackOverflow => "StackOverflowError",
            Kind::Exception => "Exception",
            Kind::Error => "Error",
            Kind::Throwable => "Throwable",
        };
        classes::find(class).expect("every kind's class is in the class table")
    }

    pub fn named(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }

}

/// An error of kind `kind` saying `message`.
pub fn raise(kind: Kind, message: &str) -> *mut Value {
    raise_with(kind, message, Value::nil())
}

/// An error of kind `kind` with no message, as the JVM's
/// StackOverflowError has none.
pub fn raise_without_message(kind: Kind) -> *mut Value {
    thrown(exception_of(kind.class(), Value::nil(), Value::nil(), Value::nil()))
}

/// An error of kind `kind` saying `message`, with `data` (taken), for
/// errors whose data says more than their message.
pub fn raise_with(kind: Kind, message: &str, data: *mut Value) -> *mut Value {
    thrown(exception_of(kind.class(), Value::string(message), data, Value::nil()))
}

/// A compile error: `message`, found at `source:line:column` in `phase`
/// (Clojure's: `read-source` reading, `compile-syntax-check` analysing a
/// form), which `report` shows as Clorus shows errors (the source there,
/// marked). Its data has Clojure's keys for where (`:clojure.error/source`,
/// `/line`, `/column`, `/phase`), and an uncaught one is reported as
/// `report`.
pub fn raise_compile(message: &str, phase: &str, source: &str, line: usize, column: usize, report: &str) -> *mut Value {
    let data = crate::value::keyword_map(&[
        ("clojure.error/phase", Value::keyword(phase)),
        ("clojure.error/source", Value::string(source)),
        ("clojure.error/line", Value::long(line as i64)),
        ("clojure.error/column", Value::long(column as i64)),
    ]);
    let payload = exception_of(Kind::Compile.class(), Value::string(message), data, Value::nil());
    let (key, value) = (Value::keyword("report"), Value::string(report));
    let reported = unsafe { crate::map::clorus_map_assoc(payload, key, value) };
    for taken in [key, value, payload] {
        unsafe { clorus_release(taken) };
    }
    thrown(reported)
}

/// An error of the throwable class named `class` (its kind is the
/// nearest kind of its class or superclasses), for an error Clojure code
/// catches by a class more specific than its kind's
/// (`NumberFormatException`, an `:illegal-argument`).
pub fn raise_class(class: &str, message: &str) -> *mut Value {
    let class = clorus_syntax::classes::find(class)
        .filter(|class| class.is_throwable())
        .unwrap_or_else(|| panic!("raise_class: {class} is not a throwable class"));
    thrown(exception_of(class, Value::string(message), Value::nil(), Value::nil()))
}

/// The exception value thrown with `payload` (taken).
fn thrown(payload: *mut Value) -> *mut Value {
    let exception = Value::exception(payload);
    unsafe { clorus_release(payload) };
    exception
}

/// The type of the exceptions of `class`, one for each class.
fn exception_type(class: &'static Class) -> Arc<TypeInfo> {
    static TYPES: OnceLock<HashMap<&'static str, Arc<TypeInfo>>> = OnceLock::new();
    let types = TYPES.get_or_init(|| {
        classes::CLASSES
            .iter()
            .filter(|c| c.is_throwable())
            .map(|c| {
                let fields = ["message", "data", "cause", "kind"].map(String::from).to_vec();
                let info = TypeInfo {
                    field_keys: Default::default(),
                    declared: Vec::new(),
                    name: c.name.to_string(),
                    kind: TypeKind::Exception,
                    field_types: vec![FieldType::Object; fields.len()],
                    fields,
                    methods: std::ptr::null_mut(),
                    invoke: std::ptr::null_mut(),
                };
                (c.name, Arc::new(info))
            })
            .collect()
    });
    types[class.name].clone()
}

/// An exception of `class` (a Throwable), as `catch` binds it: its
/// message, data and cause (each taken; nil when it has none) and the
/// kind its class is.
pub fn exception_of(class: &'static Class, message: *mut Value, data: *mut Value, cause: *mut Value) -> *mut Value {
    let mut payload =
        Value::from_ptr(ValueTag::HashMap, ClorusHashMap::empty_typed(Some(exception_type(class))) as *mut u8);
    let kind = class_kind(class).map_or_else(Value::nil, |k| Value::keyword(k.name()));
    for (key, value) in [("message", message), ("data", data), ("cause", cause), ("kind", kind)] {
        if !is_nil(value) {
            // assoc leaves the map it is given as it is: release it.
            let key = Value::keyword(key);
            let next = unsafe { crate::map::clorus_map_assoc(payload, key, value) };
            unsafe { clorus_release(key) };
            unsafe { clorus_release(payload) };
            payload = next;
        }
        unsafe { clorus_release(value) };
    }
    payload
}

/// The kind an exception of `class` is: its own, or its nearest
/// ancestor's. An ExceptionInfo has none.
fn class_kind(class: &'static Class) -> Option<Kind> {
    if class.name == "ExceptionInfo" {
        return None;
    }
    std::iter::once(class.name)
        .chain(class.ancestors())
        .find_map(|name| classes::find(name).and_then(|c| c.kind))
        .and_then(Kind::named)
}

/// The class of `payload` (borrowed) when it is an exception, as `catch`
/// binds one.
pub(crate) fn payload_class(payload: *mut Value) -> Option<&'static Class> {
    let info = unsafe { crate::protocols::type_info(payload)? };
    (info.kind == TypeKind::Exception).then(|| classes::find(&info.name)).flatten()
}

/// The field `key` of the exception `payload` (borrowed), retained, or
/// nil.
///
/// # Safety
///
/// `payload` is a live value, borrowed: see the [calling convention](crate#calling-convention).
pub unsafe fn field(payload: *mut Value, key: &str) -> *mut Value {
    let key = Value::keyword(key);
    let value = unsafe { crate::map::clorus_map_get(payload, key) };
    unsafe { clorus_release(key) };
    value
}

/// An error of kind `kind` caused by `exception` (taken), which says
/// what it says: as Clojure's loader wraps what a loaded form throws, so
/// `ex-cause` is what was thrown.
///
/// # Safety
///
/// `exception` is a live value; it takes the caller's reference to it: see the [calling convention](crate#calling-convention).
pub unsafe fn wrapping(kind: Kind, exception: *mut Value) -> *mut Value {
    let cause = unsafe { crate::value::clorus_exception_payload(exception) };
    let message = payload_class(cause)
        .map(|_| unsafe { field(cause, "message") })
        .filter(|m| !is_nil(*m))
        .map(|m| {
            let text = unsafe {
                if crate::value::tag_of(m) == ValueTag::String {
                    (*m).as_string().to_string()
                } else {
                    crate::string::value_to_print_string(m)
                }
            };
            unsafe { clorus_release(m) };
            text
        })
        .unwrap_or_else(|| format!("threw {}", described(cause)));
    if !cause.is_null() {
        unsafe { crate::value::header_of(cause).retain() };
    }
    unsafe { clorus_release(exception) };
    thrown(exception_of(kind.class(), Value::string(&message), Value::nil(), cause))
}

/// `(__clorus_error kind message)`: an error of the kind named by the
/// keyword `kind`, for errors raised in Clorus code. Borrows both.
///
/// # Safety
///
/// `kind` and `message` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_error(kind: *mut Value, message: *mut Value) -> *mut Value {
    let named = (!kind.is_null() && unsafe { crate::value::tag_of(kind) } == ValueTag::Keyword)
        .then(|| unsafe { crate::string::value_to_print_string(kind) })
        .and_then(|name| Kind::named(name.trim_start_matches(':')));
    let Some(kind) = named else {
        return raise(Kind::IllegalArgument, "__clorus_error: unknown error kind");
    };
    let text = if !message.is_null() && unsafe { crate::value::tag_of(message) } == ValueTag::String {
        (unsafe { (*message).as_string() }).to_string()
    } else {
        unsafe { crate::string::value_to_print_string(message) }
    };
    raise(kind, &text)
}

/// The error for `val` used as `expected`, a type Clojure names by its
/// class or interface (`java.lang.Number`, `clojure.lang.IFn`): "expected
/// a number, got the string "a"". nil is a `:nil` error, as Clojure's is a
/// NullPointerException; anything else is a `:cast` error.
pub fn cast(val: *mut Value, expected: &str) -> *mut Value {
    expected_but(val, &expected_noun(expected))
}

/// The error for `val` where `wanted` ("a keyword, symbol or string") was
/// needed: a `:nil` error for nil, a `:cast` one for anything else.
pub fn expected_but(val: *mut Value, wanted: &str) -> *mut Value {
    let kind = if is_nil(val) { Kind::Nil } else { Kind::Cast };
    raise(kind, &format!("expected {wanted}, got {}", described(val)))
}

/// The error for an index outside a collection of `count` items.
pub fn index(index: i64, count: i64) -> *mut Value {
    let items = if count == 1 { "item" } else { "items" };
    raise(Kind::Index, &format!("index {index} is out of bounds: the collection has {count} {items}"))
}

fn is_nil(val: *mut Value) -> bool {
    val.is_null() || unsafe { crate::value::tag_of(val) } == ValueTag::Nil
}

/// What Clojure's class or interface `class` is, in Clorus's words: "a
/// number", "a function". A type of the program's own (a record) is named.
pub fn expected_noun(class: &str) -> String {
    let simple = class.rsplit(['.', '$']).next().unwrap_or(class);
    let noun = match simple {
        "Number" | "Long" | "Integer" | "Double" | "Float" => "a number",
        "String" | "CharSequence" => "a string",
        "Character" => "a character",
        "Boolean" => "a boolean",
        "Keyword" => "a keyword",
        "Named" => "a keyword or a symbol",
        "Symbol" => "a symbol",
        "Comparable" => "a value that can be compared (a number, string, keyword, symbol, boolean, character or vector)",
        "IFn" | "AFunction" | "Fn" => "a function",
        "Associative" => "a map or a vector",
        "IPersistentMap" | "Map" => "a map",
        "IPersistentVector" => "a vector",
        "IPersistentSet" | "Set" => "a set",
        "IPersistentStack" => "a vector or a list",
        "IPersistentCollection" => "a collection",
        "Entry" | "MapEntry" => "a map entry",
        "IDeref" => "something to deref (an atom, var, delay, future or promise)",
        "IAtom" => "an atom",
        "IRef" | "IReference" => "a reference (an atom, ref, agent or var)",
        "Ref" => "a ref",
        "Agent" => "an agent",
        "BlockingQueue" => "a channel",
        "IObj" | "IMeta" => "a value that can have metadata",
        "Var" => "a var",
        "Sorted" => "a sorted map or set",
        "Reversible" => "a vector or a sorted collection",
        "ITransientCollection" => "a transient",
        "IEditableCollection" => "a vector, map or set",
        "Object" => "a value",
        "Throwable" => "an exception",
        "Class" => "a class",
        _ => return array_noun(class).unwrap_or_else(|| format!("a {simple}")),
    };
    noun.to_string()
}

/// "a long array" for the array class `[J`, as Clojure names it.
fn array_noun(class: &str) -> Option<String> {
    let element = match class.strip_prefix('[')? {
        "J" => "long",
        "D" => "double",
        "I" => "int",
        "F" => "float",
        "S" => "short",
        "B" => "byte",
        "C" => "char",
        "Z" => "boolean",
        _ => "object",
    };
    Some(format!("{} {element} array", if element == "int" || element == "object" { "an" } else { "a" }))
}

/// `val` for an error message: "nil", "the string \"a\"", "the vector
/// [1 2]", "a function". Long values are cut short.
pub(crate) fn described(val: *mut Value) -> String {
    if is_nil(val) {
        return "nil".to_string();
    }
    let noun = value_noun(val);
    let shown = matches!(
        unsafe { crate::value::tag_of(val) },
        ValueTag::Long
            | ValueTag::Double
            | ValueTag::Bool
            | ValueTag::String
            | ValueTag::Char
            | ValueTag::Keyword
            | ValueTag::Symbol
            | ValueTag::List
            | ValueTag::Vector
            | ValueTag::HashMap
            | ValueTag::Record
            | ValueTag::HashSet
            | ValueTag::SeqNode
            | ValueTag::VectorSeq
            | ValueTag::Range
            | ValueTag::ChunkedCons
            | ValueTag::NativeSeq
    );
    if !shown || unsafe { crate::protocols::type_info(val).is_some() } {
        let vowel = noun.chars().next().is_some_and(|c| "aeiou".contains(c.to_ascii_lowercase()));
        let article = if vowel { "an" } else { "a" };
        return format!("{article} {noun}");
    }
    let printed = unsafe { crate::string::print_value(val, crate::string::PrintMode::Readable) };
    const LIMIT: usize = 40;
    let printed = if printed.chars().count() > LIMIT {
        format!("{}…", printed.chars().take(LIMIT).collect::<String>())
    } else {
        printed
    };
    format!("the {noun} {printed}")
}

/// The kind of value `val` is, in Clorus's words: "long", "string",
/// "vector", "long array", a record's or type's own name.
pub(crate) fn value_noun(val: *mut Value) -> String {
    if is_nil(val) {
        return "nil".to_string();
    }
    {
        if let Some(info) = unsafe { crate::protocols::type_info(val) } {
            return info.name.rsplit(['.', '/']).next().unwrap_or(&info.name).to_string();
        }
        match unsafe { crate::value::tag_of(val) } {
            ValueTag::Char => "character".to_string(),
            ValueTag::Function | ValueTag::MultiArityFunction => "function".to_string(),
            ValueTag::List
            | ValueTag::SeqNode
            | ValueTag::VectorSeq
            | ValueTag::Range
            | ValueTag::ChunkedCons
            | ValueTag::NativeSeq => "seq".to_string(),
            ValueTag::LazySeq => "lazy seq".to_string(),
            ValueTag::Array => {
                let class = unsafe { crate::array::array_of(val) }.map(|a| a.class_name()).unwrap_or_default();
                array_noun(&class).map_or("array".to_string(), |n| n.split_once(' ').map_or(n.clone(), |(_, rest)| rest.to_string()))
            }
            ValueTag::Deferred => (unsafe { crate::protocols::simple_class_name(val) }).to_lowercase(),
            // A host object by its class: a Rust value by its type's path.
            ValueTag::Host => match unsafe { crate::host::host_of(val) } {
                Some(object) => object.class().to_string(),
                None => crate::value::tag_name(ValueTag::Host).to_string(),
            },
            tag => crate::value::tag_name(tag).to_string(),
        }
    }
}

/// The classes a `catch` can name: every exception class, and Object.
fn catchable() -> &'static [&'static Class] {
    static CATCHABLE: OnceLock<Vec<&'static Class>> = OnceLock::new();
    CATCHABLE.get_or_init(|| classes::CLASSES.iter().filter(|c| c.is_throwable() || c.name == "Object").collect())
}

/// The number the compiled code passes to `clorus_catches` for a `catch`
/// of `class` (a simple or qualified name, `java.lang.ArithmeticException`),
/// or None when no exception class has that name.
pub fn catch_class(class: &str) -> Option<u32> {
    let class = classes::find(class)?;
    catchable().iter().position(|c| std::ptr::eq(*c, class)).map(|i| i as u32)
}

/// The exception classes a `catch` can name, for suggestions.
pub fn catch_classes() -> impl Iterator<Item = &'static str> {
    catchable().iter().map(|c| c.name)
}

/// Whether a `catch` of the class `class` (from `catch_class`) catches
/// what was thrown with the payload `payload` (borrowed): 1 or 0. An
/// exception is caught by its class and every class it inherits from; a
/// value thrown as it is, by Throwable, Exception and RuntimeException.
///
/// # Safety
///
/// `payload` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_catches(payload: *mut Value, class: u32) -> i32 {
    let Some(catch) = catchable().get(class as usize) else { return 0 };
    let caught = match catch.name {
        "Throwable" | "Object" => true,
        name => match payload_class(payload) {
            Some(thrown) => crate::protocols::host_chain(thrown.name).contains(&name),
            None => matches!(name, "Exception" | "RuntimeException"),
        },
    };
    i32::from(caught)
}

/// Whether `value` is a raised exception, which a runtime function
/// returns in place of its result.
pub(crate) fn is_exception(value: *mut Value) -> bool {
    !value.is_null() && unsafe { crate::value::header_of(value).tag() } == crate::value::ValueTag::Exception
}

/// Is `payload` (borrowed) an exception as `catch` binds one?
pub fn is_exception_payload(payload: *mut Value) -> bool {
    payload_class(payload).is_some()
}

/// The kind of error `exception` (an exception value, borrowed) is, if it
/// has one (an ExceptionInfo has none).
///
/// # Safety
///
/// `exception` is a live value, borrowed: see the [calling convention](crate#calling-convention).
pub unsafe fn kind_of(exception: *mut Value) -> Option<Kind> {
    payload_class(unsafe { crate::value::clorus_exception_payload(exception) }).and_then(class_kind)
}

/// `(__clorus_exception? x)`: is `x` an exception?
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_exception_payload(x: *mut Value) -> *mut Value {
    Value::boolean(is_exception_payload(x))
}

/// `(ex-info message data cause)`: an ExceptionInfo, its data a map (nil
/// is the empty map, as in Clojure). Borrows its arguments.
///
/// # Safety
///
/// `message`, `data` and `cause` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_ex_info(message: *mut Value, data: *mut Value, cause: *mut Value) -> *mut Value {
    let info = classes::find("ExceptionInfo").expect("ExceptionInfo is in the class table");
    if is_nil(data) {
        let empty = crate::map::clorus_map_empty();
        let exception = construct(info, message, empty, cause);
        unsafe { clorus_release(empty) };
        return exception;
    }
    if !unsafe { crate::value::clorus_is_map(data) } {
        return cast(data, "clojure.lang.IPersistentMap");
    }
    construct(info, message, data, cause)
}

/// `(Class. message cause)`, an exception of the class named `class` (a
/// string) with `message` and `cause` (either nil). Borrows its arguments.
///
/// # Safety
///
/// `class`, `message` and `cause` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_new_exception(class: *mut Value, message: *mut Value, cause: *mut Value) -> *mut Value {
    let named = unsafe { (!is_nil(class) && crate::value::tag_of(class) == ValueTag::String).then(|| (*class).as_string()) };
    match named.and_then(classes::find).filter(|c| c.is_throwable()) {
        Some(class) => construct(class, message, Value::nil(), cause),
        None => raise(Kind::IllegalArgument, &format!("no exception class named {}", described(class))),
    }
}

fn construct(class: &'static Class, message: *mut Value, data: *mut Value, cause: *mut Value) -> *mut Value {
    for v in [message, data, cause] {
        unsafe { crate::value::clorus_retain(v) };
    }
    exception_of(class, message, data, cause)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_what_was_expected_in_clorus_words() {
        assert_eq!(expected_noun("java.lang.Number"), "a number");
        assert_eq!(expected_noun("clojure.lang.IFn"), "a function");
        assert_eq!(expected_noun("java.util.Map$Entry"), "a map entry");
        assert_eq!(expected_noun("[J"), "a long array");
        assert_eq!(expected_noun("[Ljava.lang.Object;"), "an object array");
    }

    #[test]
    fn describes_values() {
        let s = Value::string("a");
        assert_eq!(described(s), "the string \"a\"");
        unsafe { clorus_release(s) };
        assert_eq!(described(Value::nil()), "nil");
        let long = Value::long(5000);
        assert_eq!(described(long), "the long 5000");
        unsafe { clorus_release(long) };
    }

    #[test]
    fn a_compile_error_says_where_it_is_in_its_data() {
        let error = raise_compile("boom", "compile-syntax-check", "src/a.clrs", 3, 8, "error: boom\n --> src/a.clrs:3:8");
        let payload = unsafe { crate::value::clorus_exception_payload(error) };
        // The payload and its data are maps: read their entries.
        let entry = |map: *mut Value, key: &str| {
            let key = Value::keyword(key);
            let found = unsafe { (*((*map).as_ptr() as *const ClorusHashMap)).get_entry(key) };
            unsafe { clorus_release(key) };
            found.unwrap_or_else(|| panic!("{key:?} is there"))
        };
        let field = |key: &str| entry(payload, key);
        let data = field("data");
        let read = |key: &str| {
            let found = entry(data, key);
            unsafe { crate::printer::print_plain(found, crate::string::PrintMode::Readable) }
        };
        assert_eq!(read("clojure.error/phase"), ":compile-syntax-check");
        assert_eq!(read("clojure.error/source"), "\"src/a.clrs\"");
        assert_eq!(read("clojure.error/line"), "3");
        assert_eq!(read("clojure.error/column"), "8");
        unsafe { assert_eq!(crate::printer::print_plain(field("message"), crate::string::PrintMode::Readable), "\"boom\""); }
        unsafe { assert_eq!(crate::printer::print_plain(field("report"), crate::string::PrintMode::Readable), "\"error: boom\\n --> src/a.clrs:3:8\""); }
        let compile = catch_class("clojure.lang.Compiler$CompilerException").unwrap();
        unsafe { assert_eq!(clorus_catches(payload, compile), 1); }
        unsafe { clorus_release(error) };
    }

    #[test]
    fn catches_by_java_hierarchy() {
        let class = |name| catch_class(name).unwrap();
        let caught = |error: *mut Value, name| {
            let payload = unsafe { crate::value::clorus_exception_payload(error) };
            (unsafe { clorus_catches(payload, class(name)) }) == 1
        };
        let cast = raise(Kind::Cast, "x");
        assert!(caught(cast, "ClassCastException"));
        assert!(caught(cast, "java.lang.RuntimeException"));
        assert!(caught(cast, "Exception"));
        assert!(!caught(cast, "ArithmeticException"));
        let arity = raise(Kind::Arity, "x");
        assert!(caught(arity, "IllegalArgumentException"));
        let assertion = raise(Kind::Assertion, "x");
        assert!(!caught(assertion, "Exception"));
        assert!(caught(assertion, "Throwable"));
        assert!(caught(assertion, "Error"));
        assert!(catch_class("Foo").is_none());
        for error in [cast, arity, assertion] {
            unsafe { clorus_release(error) };
        }
    }
}
