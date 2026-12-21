//! Errors as Clorus raises them (see docs/design/ERRORS.md): each has a
//! kind and a message in Clorus's words, never Java's.
//!
//! The kind is what Clojure code tests: `(ex-kind e)` returns it, and a
//! `catch` of the Java class Clojure throws for an error catches its kind,
//! with Java's hierarchy (`catch_class`, `clorus_catches`), so portable code
//! catches what it does on the JVM. Which kind an error has follows the
//! class Clojure throws for it: `(inc nil)` is `:nil`, as Clojure's is a
//! NullPointerException; `(count 5)` is `:unsupported`.

use crate::value::{clorus_release, error_data, Value, ValueTag};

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
}

impl Kind {
    pub const ALL: [Kind; 15] = [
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
        }
    }

    pub fn named(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// Whether Java's `Exception` covers it: all but the two Errors.
    fn is_exception(self) -> bool {
        !matches!(self, Kind::Assertion | Kind::IllegalAccess)
    }

    /// Whether Java's `RuntimeException` covers it: all exceptions but
    /// I/O and a failed future's.
    fn is_runtime(self) -> bool {
        self.is_exception() && !matches!(self, Kind::Io | Kind::Execution)
    }
}

/// An error of kind `kind` saying `message`.
pub fn raise(kind: Kind, message: &str) -> *mut Value {
    raise_with(kind, message, Value::nil())
}

/// An error of kind `kind` saying `message`, with `data` (taken), for
/// errors whose data says more than their message.
pub fn raise_with(kind: Kind, message: &str, data: *mut Value) -> *mut Value {
    let payload = error_data(&[
        ("type", Value::keyword("clorus/exception")),
        ("kind", Value::keyword(kind.name())),
        ("message", Value::string(message)),
        ("data", data),
        ("cause", Value::nil()),
    ]);
    let exception = Value::exception(payload);
    clorus_release(payload);
    exception
}

/// An error of kind `kind` caused by `exception` (taken), which says
/// what it says: as Clojure's loader wraps what a loaded form throws, so
/// `ex-cause` is what was thrown.
pub fn wrapping(kind: Kind, exception: *mut Value) -> *mut Value {
    let cause = crate::value::clorus_exception_payload(exception);
    let message = {
        let is_map = !is_nil(cause) && unsafe { (*cause).tag() } == ValueTag::HashMap;
        let text = is_map.then(|| {
            let key = Value::keyword("message");
            let message = crate::map::clorus_map_get(cause, key);
            clorus_release(key);
            let text = (!is_nil(message) && unsafe { (*message).tag() } == ValueTag::String)
                .then(|| unsafe { (*message).as_string().to_string() });
            clorus_release(message);
            text
        });
        text.flatten().unwrap_or_else(|| format!("threw {}", described(cause)))
    };
    if !cause.is_null() {
        unsafe { (*cause).header().retain() };
    }
    clorus_release(exception);
    let payload = error_data(&[
        ("type", Value::keyword("clorus/exception")),
        ("kind", Value::keyword(kind.name())),
        ("message", Value::string(&message)),
        ("data", Value::nil()),
        ("cause", cause),
    ]);
    let wrapped = Value::exception(payload);
    clorus_release(payload);
    wrapped
}

/// `(__clorus_error kind message)`: an error of the kind named by the
/// keyword `kind`, for errors raised in Clorus code. Borrows both.
#[no_mangle]
pub extern "C" fn clorus_error(kind: *mut Value, message: *mut Value) -> *mut Value {
    unsafe {
        let named = (!kind.is_null() && (*kind).tag() == ValueTag::Keyword)
            .then(|| crate::string::value_to_print_string(kind))
            .and_then(|name| Kind::named(name.trim_start_matches(':')));
        let Some(kind) = named else {
            return raise(Kind::IllegalArgument, "__clorus_error: unknown error kind");
        };
        let text = if !message.is_null() && (*message).tag() == ValueTag::String {
            (*message).as_string().to_string()
        } else {
            crate::string::value_to_print_string(message)
        };
        raise(kind, &text)
    }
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
    val.is_null() || unsafe { (*val).tag() } == ValueTag::Nil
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
pub fn described(val: *mut Value) -> String {
    if is_nil(val) {
        return "nil".to_string();
    }
    let noun = value_noun(val);
    let shown = matches!(
        unsafe { (*val).tag() },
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
            | ValueTag::HashSet
            | ValueTag::SeqNode
            | ValueTag::VectorSeq
    );
    if !shown || unsafe { crate::protocols::type_info(val).is_some() } {
        let article = if noun.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" };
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
pub fn value_noun(val: *mut Value) -> String {
    if is_nil(val) {
        return "nil".to_string();
    }
    unsafe {
        if let Some(info) = crate::protocols::type_info(val) {
            return info.name.rsplit(['.', '/']).next().unwrap_or(&info.name).to_string();
        }
        match (*val).tag() {
            ValueTag::Char => "character".to_string(),
            ValueTag::Function | ValueTag::MultiArityFunction => "function".to_string(),
            ValueTag::List | ValueTag::SeqNode | ValueTag::VectorSeq => "seq".to_string(),
            ValueTag::LazySeq => "lazy seq".to_string(),
            ValueTag::Array => {
                let class = crate::array::array_of(val).map(|a| a.class_name()).unwrap_or_default();
                array_noun(&class).map_or("array".to_string(), |n| n.split_once(' ').map_or(n.clone(), |(_, rest)| rest.to_string()))
            }
            ValueTag::Deferred => crate::protocols::simple_class_name(val).to_lowercase(),
            tag => crate::value::tag_name(tag).to_string(),
        }
    }
}

/// What a `catch` of a class catches.
#[derive(Clone, Copy)]
enum Catches {
    /// Anything thrown (`Throwable`, `Object`).
    Everything,
    /// Every error that is an Exception, and values thrown as they are.
    Exceptions,
    /// Every RuntimeException, and values thrown as they are.
    Runtime,
    /// What `ex-info` made.
    ExInfo,
    /// The errors of these kinds.
    Kinds(&'static [Kind]),
}

/// The exception classes a `catch` can name, by their simple names (a
/// qualified name, `java.lang.ArithmeticException`, is looked up by its
/// last part), and what each catches, as Java's hierarchy has it.
const CLASSES: &[(&str, Catches)] = &[
    ("Throwable", Catches::Everything),
    ("Object", Catches::Everything),
    ("Exception", Catches::Exceptions),
    ("RuntimeException", Catches::Runtime),
    ("ExceptionInfo", Catches::ExInfo),
    ("IExceptionInfo", Catches::ExInfo),
    ("ClassCastException", Catches::Kinds(&[Kind::Cast])),
    ("NullPointerException", Catches::Kinds(&[Kind::Nil])),
    ("ArithmeticException", Catches::Kinds(&[Kind::Arithmetic])),
    ("IndexOutOfBoundsException", Catches::Kinds(&[Kind::Index])),
    ("ArrayIndexOutOfBoundsException", Catches::Kinds(&[Kind::Index])),
    ("StringIndexOutOfBoundsException", Catches::Kinds(&[Kind::Index])),
    ("IllegalArgumentException", Catches::Kinds(&[Kind::IllegalArgument, Kind::Arity])),
    ("NumberFormatException", Catches::Kinds(&[Kind::IllegalArgument])),
    ("ArityException", Catches::Kinds(&[Kind::Arity])),
    ("IllegalStateException", Catches::Kinds(&[Kind::IllegalState])),
    ("UnsupportedOperationException", Catches::Kinds(&[Kind::Unsupported])),
    ("IOException", Catches::Kinds(&[Kind::Io])),
    ("FileNotFoundException", Catches::Kinds(&[Kind::Io])),
    ("Error", Catches::Kinds(&[Kind::Assertion, Kind::IllegalAccess])),
    ("AssertionError", Catches::Kinds(&[Kind::Assertion])),
    ("IllegalAccessError", Catches::Kinds(&[Kind::IllegalAccess])),
    ("ReaderException", Catches::Kinds(&[Kind::Read])),
    ("CompilerException", Catches::Kinds(&[Kind::Compile])),
    ("ExecutionException", Catches::Kinds(&[Kind::Execution])),
];

/// The number the compiled code passes to `clorus_catches` for a `catch`
/// of `class`, or None when no exception class has that name.
pub fn catch_class(class: &str) -> Option<u32> {
    // `clojure.lang.LispReader$ReaderException` is `ReaderException`.
    let simple = class.rsplit(['.', '/', '$']).next().unwrap_or(class);
    CLASSES.iter().position(|(name, _)| *name == simple).map(|i| i as u32)
}

/// The exception classes a `catch` can name, for suggestions.
pub fn catch_classes() -> impl Iterator<Item = &'static str> {
    CLASSES.iter().map(|(name, _)| *name)
}

/// Whether a `catch` of the class `class` (from `catch_class`) catches
/// what was thrown with the payload `payload` (borrowed): 1 or 0.
#[no_mangle]
pub extern "C" fn clorus_catches(payload: *mut Value, class: u32) -> i32 {
    let Some((_, catches)) = CLASSES.get(class as usize) else { return 0 };
    if matches!(catches, Catches::Everything) {
        return 1;
    }
    let thrown = thrown_kind(payload);
    let caught = match (*catches, thrown) {
        (Catches::Everything, _) => true,
        (Catches::Exceptions, Thrown::Error(kind)) => kind.is_exception(),
        (Catches::Runtime, Thrown::Error(kind)) => kind.is_runtime(),
        (Catches::Exceptions | Catches::Runtime, _) => true,
        (Catches::ExInfo, Thrown::ExInfo) => true,
        (Catches::Kinds(kinds), Thrown::Error(kind)) => kinds.contains(&kind),
        _ => false,
    };
    i32::from(caught)
}

/// What was thrown, as `catch` sees it.
enum Thrown {
    /// An error the runtime (or `__clorus_error`) raised.
    Error(Kind),
    /// What `ex-info` made.
    ExInfo,
    /// Any other value, thrown as it is.
    Value,
}

/// Is `payload` (borrowed) an exception as `catch` binds one: a map made
/// by `ex-info`, or an error the runtime raised?
/// Whether `value` is a raised exception, which a runtime function
/// returns in place of its result.
pub(crate) fn is_exception(value: *mut Value) -> bool {
    !value.is_null() && unsafe { (*value).header().tag() } == crate::value::ValueTag::Exception
}

pub fn is_exception_payload(payload: *mut Value) -> bool {
    !matches!(thrown_kind(payload), Thrown::Value)
}

/// The kind of error `exception` (an exception value, borrowed) is, if
/// it is one the runtime raised.
pub fn kind_of(exception: *mut Value) -> Option<Kind> {
    match thrown_kind(crate::value::clorus_exception_payload(exception)) {
        Thrown::Error(kind) => Some(kind),
        _ => None,
    }
}

fn thrown_kind(payload: *mut Value) -> Thrown {
    if is_nil(payload) || unsafe { (*payload).tag() } != ValueTag::HashMap {
        return Thrown::Value;
    }
    // The two keys, interned once: a catch runs on every throw it sees.
    static KEYS: std::sync::OnceLock<[usize; 2]> = std::sync::OnceLock::new();
    let [type_key, kind_key] = *KEYS.get_or_init(|| [Value::keyword("type") as usize, Value::keyword("kind") as usize]);
    let field = |key: usize, read: &mut dyn FnMut(Option<&str>) -> Thrown| {
        let value = crate::map::clorus_map_get(payload, key as *mut Value);
        let name = unsafe { (!value.is_null() && (*value).tag() == ValueTag::Keyword).then(|| (*value).as_keyword()) };
        let thrown = read(name);
        clorus_release(value);
        thrown
    };
    field(type_key, &mut |type_name| match type_name {
        Some("clorus/exception") => field(kind_key, &mut |kind| match kind {
            Some(kind) => Kind::named(kind).map_or(Thrown::Value, Thrown::Error),
            None => Thrown::ExInfo,
        }),
        _ => Thrown::Value,
    })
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
        clorus_release(s);
        assert_eq!(described(Value::nil()), "nil");
        let long = Value::long(5000);
        assert_eq!(described(long), "the long 5000");
        clorus_release(long);
    }

    #[test]
    fn catches_by_java_hierarchy() {
        let class = |name| catch_class(name).unwrap();
        let caught = |error: *mut Value, name| {
            let payload = crate::value::clorus_exception_payload(error);
            clorus_catches(payload, class(name)) == 1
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
            clorus_release(error);
        }
    }
}
