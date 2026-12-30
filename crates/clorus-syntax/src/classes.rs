//! The host classes Clorus values are instances of, as Clojure names them:
//! one table of each class's package and direct parents (its superclass
//! and the interfaces it implements), which everything about classes
//! reads.
//!
//! - The compiler: a class name resolves in its namespace as Clojure's
//!   do, by the namespace's imports (`java.lang` is imported into every
//!   namespace; see `resolve`), and `(IllegalArgumentException. "m")`
//!   constructs an exception.
//! - The runtime: the types a value is an instance of (`instance?`,
//!   protocol dispatch), `supers` and `bases`, `isa?` on classes, and
//!   which exceptions a `catch` catches.
//!
//! Classes are named by their simple names (`Long`, `PersistentVector`),
//! as Clorus's `class` gives them.

use std::collections::{BTreeMap, HashMap};

/// A class or interface.
#[derive(Debug, PartialEq)]
pub struct Class {
    pub name: &'static str,
    pub package: &'static str,
    pub interface: bool,
    /// Its superclass (if not Object) and the interfaces it implements,
    /// most specific first.
    pub parents: &'static [&'static str],
    /// The error kind (as `ex-kind` names it) an exception of this class
    /// is, for exception classes the runtime raises or code constructs.
    pub kind: Option<&'static str>,
}

const fn class(package: &'static str, name: &'static str, parents: &'static [&'static str]) -> Class {
    Class { name, package, interface: false, parents, kind: None }
}

const fn interface(package: &'static str, name: &'static str, parents: &'static [&'static str]) -> Class {
    Class { name, package, interface: true, parents, kind: None }
}

const fn exception(package: &'static str, name: &'static str, parent: &'static [&'static str], kind: &'static str) -> Class {
    Class { name, package, interface: false, parents: parent, kind: Some(kind) }
}

const LANG: &str = "java.lang";
const CLJ: &str = "clojure.lang";
const UTIL: &str = "java.util";
const IO: &str = "java.io";
const MATH: &str = "java.math";

/// Every class Clorus knows, in no particular order.
pub static CLASSES: &[Class] = &[
    class(LANG, "Object", &[]),
    class(LANG, "Number", &[]),
    class(LANG, "Long", &["Number", "Comparable"]),
    class(LANG, "Integer", &["Number", "Comparable"]),
    class(LANG, "Short", &["Number", "Comparable"]),
    class(LANG, "Byte", &["Number", "Comparable"]),
    class(LANG, "Double", &["Number", "Comparable"]),
    class(CLJ, "BigInt", &["Number"]),
    class(CLJ, "Ratio", &["Number", "Comparable"]),
    class(MATH, "BigDecimal", &["Number", "Comparable"]),
    class(MATH, "MathContext", &[]),
    class(MATH, "RoundingMode", &["Comparable"]),
    class(LANG, "Boolean", &["Comparable"]),
    class(LANG, "String", &["CharSequence", "Comparable"]),
    class(LANG, "Character", &["Comparable"]),
    interface(LANG, "Comparable", &[]),
    interface(LANG, "CharSequence", &[]),
    class(LANG, "StringBuilder", &["CharSequence"]),
    interface(LANG, "AutoCloseable", &[]),
    interface(IO, "Closeable", &["AutoCloseable"]),
    interface(LANG, "Iterable", &[]),
    class(CLJ, "Keyword", &["Named", "IFn", "Comparable"]),
    class(CLJ, "Symbol", &["Named", "IFn", "Comparable", "IObj"]),
    interface(CLJ, "Named", &[]),
    interface(CLJ, "IFn", &[]),
    interface(CLJ, "Seqable", &[]),
    interface(CLJ, "IPersistentCollection", &["Seqable"]),
    interface(CLJ, "ILookup", &[]),
    interface(CLJ, "Associative", &["IPersistentCollection", "ILookup"]),
    interface(CLJ, "Counted", &[]),
    interface(CLJ, "Indexed", &["Counted"]),
    interface(CLJ, "Reversible", &[]),
    interface(CLJ, "Sequential", &[]),
    interface(CLJ, "Sorted", &[]),
    interface(CLJ, "ISeq", &["IPersistentCollection"]),
    interface(CLJ, "IPersistentVector", &["Associative", "Sequential", "Reversible", "Indexed"]),
    interface(CLJ, "IPersistentList", &["Sequential"]),
    interface(CLJ, "IPersistentMap", &["Associative", "Counted"]),
    interface(CLJ, "IPersistentSet", &["IPersistentCollection", "Counted"]),
    interface(CLJ, "IRecord", &[]),
    interface(CLJ, "IDeref", &[]),
    interface(CLJ, "IMeta", &[]),
    interface(CLJ, "IObj", &["IMeta"]),
    interface(CLJ, "IReference", &["IMeta"]),
    interface(CLJ, "IRef", &["IDeref"]),
    interface(CLJ, "IExceptionInfo", &[]),
    interface(CLJ, "IReduceInit", &[]),
    interface(CLJ, "IEditableCollection", &[]),
    interface(CLJ, "IReduce", &["IReduceInit"]),
    interface(CLJ, "IChunkedSeq", &["ISeq", "Sequential"]),
    interface(CLJ, "IPending", &[]),
    interface(CLJ, "IChunk", &["Indexed"]),
    interface(UTIL, "Collection", &[]),
    interface(UTIL, "Map", &[]),
    interface(UTIL, "Map$Entry", &[]),
    interface(CLJ, "IMapEntry", &["Map$Entry"]),
    interface(UTIL, "Set", &["Collection"]),
    interface(UTIL, "List", &["Collection"]),
    class(CLJ, "PersistentVector", &["IPersistentVector", "IFn", "List", "IReduce", "IEditableCollection", "IObj"]),
    class(CLJ, "MapEntry", &["IPersistentVector", "IMapEntry", "IFn", "List"]),
    class("clojure.core", "Vec", &["IPersistentVector", "IFn", "List", "Comparable", "IObj"]),
    class(CLJ, "PersistentList", &["IPersistentList", "ISeq", "Counted", "List", "IReduce", "IObj"]),
    class(CLJ, "PersistentList$EmptyList", &["IPersistentList", "ISeq", "Counted", "List", "IObj"]),
    class(CLJ, "LazySeq", &["ISeq", "Sequential", "List", "IObj"]),
    class(CLJ, "Cons", &["ISeq", "Sequential", "List", "IObj"]),
    class(CLJ, "PersistentVector$ChunkedSeq", &["ISeq", "Sequential", "Counted", "List", "IReduce", "IChunkedSeq", "IObj"]),
    class(CLJ, "LongRange", &["ISeq", "Sequential", "Counted", "List", "IReduce", "IChunkedSeq", "IObj"]),
    class(CLJ, "Repeat", &["ISeq", "Sequential", "List", "IReduce", "IObj"]),
    class(CLJ, "Iterate", &["ISeq", "Sequential", "List", "IReduce", "IPending", "IObj"]),
    class(CLJ, "Cycle", &["ISeq", "Sequential", "List", "IReduce", "IPending", "IObj"]),
    class(CLJ, "ArrayChunk", &["IChunk", "Counted", "IReduce"]),
    class(CLJ, "ChunkBuffer", &["Counted"]),
    class(CLJ, "ChunkedCons", &["IChunkedSeq", "ISeq", "Sequential", "List", "IObj"]),
    class(CLJ, "PersistentArrayMap", &["IPersistentMap", "IFn", "Map", "IEditableCollection", "IObj"]),
    class(CLJ, "PersistentHashMap", &["IPersistentMap", "IFn", "Map", "IEditableCollection", "IObj"]),
    class(CLJ, "PersistentTreeMap", &["IPersistentMap", "Reversible", "Sorted", "IFn", "Map", "IObj"]),
    class(CLJ, "PersistentHashSet", &["IPersistentSet", "IFn", "Set", "IEditableCollection", "IObj"]),
    class(CLJ, "PersistentTreeSet", &["IPersistentSet", "Reversible", "Sorted", "IFn", "Set", "IObj"]),
    class(CLJ, "Fn", &["IFn", "IObj"]),
    class(CLJ, "Atom", &["IRef", "IReference"]),
    class(CLJ, "Ref", &["IRef", "IReference"]),
    class(CLJ, "Agent", &["IRef", "IReference"]),
    class(CLJ, "Var", &["IRef", "IReference", "IFn"]),
    class(CLJ, "Var$Unbound", &["IFn"]),
    class(CLJ, "Namespace", &["IReference"]),
    class(CLJ, "LineNumberingPushbackReader", &["PushbackReader"]),
    class(IO, "PushbackReader", &["Reader"]),
    class(IO, "BufferedReader", &["Reader"]),
    class(IO, "StringReader", &["Reader"]),
    class(IO, "Reader", &["Closeable"]),
    class(IO, "BufferedWriter", &["Writer"]),
    class(IO, "StringWriter", &["Writer"]),
    class(IO, "PrintWriter", &["Writer"]),
    class(IO, "Writer", &["Closeable"]),
    class(IO, "File", &["Comparable"]),
    class("java.util.regex", "Pattern", &[]),
    class("java.util.regex", "Matcher", &[]),
    class(UTIL, "UUID", &["Comparable"]),
    class(UTIL, "Date", &["Comparable"]),
    class("clorus.lang", "Channel", &[]),
    class("clorus.lang", "Buffer", &["Counted", "Indexed", "Seqable", "ILookup"]),
    class("java.net", "ServerSocket", &["Closeable"]),
    class("java.net", "Socket", &["Closeable"]),
    // Exceptions, each with the error kind it is.
    exception(LANG, "Throwable", &[], "throwable"),
    exception(LANG, "Exception", &["Throwable"], "exception"),
    exception(LANG, "Error", &["Throwable"], "error"),
    exception(LANG, "RuntimeException", &["Exception"], "runtime"),
    Class { name: "ExceptionInfo", package: CLJ, interface: false, parents: &["RuntimeException", "IExceptionInfo"], kind: None },
    exception(LANG, "ClassCastException", &["RuntimeException"], "cast"),
    exception(LANG, "NullPointerException", &["RuntimeException"], "nil"),
    exception(LANG, "ArithmeticException", &["RuntimeException"], "arithmetic"),
    exception(LANG, "IndexOutOfBoundsException", &["RuntimeException"], "index"),
    exception(LANG, "ArrayIndexOutOfBoundsException", &["IndexOutOfBoundsException"], "index"),
    exception(LANG, "StringIndexOutOfBoundsException", &["IndexOutOfBoundsException"], "index"),
    exception(LANG, "IllegalArgumentException", &["RuntimeException"], "illegal-argument"),
    exception(LANG, "NumberFormatException", &["IllegalArgumentException"], "illegal-argument"),
    exception(CLJ, "ArityException", &["IllegalArgumentException"], "arity"),
    exception(LANG, "IllegalStateException", &["RuntimeException"], "illegal-state"),
    exception(LANG, "UnsupportedOperationException", &["RuntimeException"], "unsupported"),
    exception(IO, "IOException", &["Exception"], "io"),
    exception(IO, "FileNotFoundException", &["IOException"], "io"),
    exception("java.net", "SocketException", &["IOException"], "io"),
    exception("java.net", "BindException", &["SocketException"], "io"),
    exception("java.net", "ConnectException", &["SocketException"], "io"),
    exception(LANG, "AssertionError", &["Error"], "assertion"),
    class(LANG, "VirtualMachineError", &["Error"]),
    exception(LANG, "StackOverflowError", &["VirtualMachineError"], "stack-overflow"),
    exception(LANG, "IllegalAccessError", &["Error"], "illegal-access"),
    exception("clojure.lang.LispReader", "ReaderException", &["RuntimeException"], "read"),
    exception("clojure.lang.Compiler", "CompilerException", &["RuntimeException"], "compile"),
    exception("java.util.concurrent", "ExecutionException", &["Exception"], "execution"),
];

/// The class named `name`: a simple name (`Long`), or a qualified one
/// (`java.lang.Long`, `clojure.lang.LispReader$ReaderException`).
pub fn find(name: &str) -> Option<&'static Class> {
    // The name after the package (`PersistentVector$ChunkedSeq`), else
    // after the enclosing class (`LispReader$ReaderException`).
    let after_package = name.rsplit('.').next().unwrap_or(name);
    let after_outer = after_package.rsplit('$').next().unwrap_or(after_package);
    let (simple, class) = [after_package, after_outer]
        .into_iter()
        .find_map(|simple| CLASSES.iter().find(|c| c.name == simple).map(|c| (simple, c)))?;
    match name.strip_suffix(simple)? {
        "" => Some(class),
        prefix => (prefix.trim_end_matches(['.', '$']) == class.package).then_some(class),
    }
}

/// The class an unqualified symbol names in every namespace, as Clojure
/// imports `java.lang`: `String`, `Exception`.
pub fn imported(symbol: &str) -> Option<&'static Class> {
    CLASSES.iter().find(|c| c.package == LANG && c.name == symbol)
}

/// What a class name names: a host class from the table, or a record or
/// type a namespace defines, by its qualified name (`my.app.Point`).
#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    Host(&'static Class),
    Type(String),
}

/// Each namespace's imports, as Clojure's: the simple name an import makes
/// name a class in the namespace, and the class's qualified name. Code is
/// compiled, and runs, with one namespace current, as Clojure's `*ns*`;
/// unqualified class names are resolved against its imports.
static IMPORTS: std::sync::LazyLock<std::sync::RwLock<HashMap<String, BTreeMap<String, String>>>> =
    std::sync::LazyLock::new(Default::default);

thread_local! {
    static CURRENT: std::cell::RefCell<String> = std::cell::RefCell::new("user".to_string());
}

/// Make `namespace` the one class names are resolved in, as `*ns*`.
pub fn set_namespace(namespace: &str) {
    CURRENT.with(|current| {
        if *current.borrow() != namespace {
            *current.borrow_mut() = namespace.to_string();
        }
    });
}

/// The namespace class names are resolved in.
pub fn namespace() -> String {
    CURRENT.with(|current| current.borrow().clone())
}

/// Import the class `qualified` (`java.io.File`, `my.app.Point`) into
/// `namespace`: its simple name names it there from now on. A host class
/// must be one the table has; a record or type is the caller's to check.
/// Returns the simple name.
pub fn import(namespace: &str, qualified: &str) -> Result<String, String> {
    let Some((package, simple)) = qualified.rsplit_once('.').filter(|(p, s)| !p.is_empty() && !s.is_empty()) else {
        return Err(format!("import names a class by its package and name: {qualified}"));
    };
    let host = is_host_package(package);
    if host && find(qualified).is_none() {
        return Err(format!("No such class: {qualified}"));
    }
    // A record's or type's class is named with its namespace's dashes as
    // underscores (`my_app.Point`), as Clojure names it.
    let qualified = if host { qualified.to_string() } else { format!("{}.{simple}", package.replace('-', "_")) };
    IMPORTS
        .write()
        .unwrap()
        .entry(namespace.to_string())
        .or_default()
        .insert(simple.to_string(), qualified);
    Ok(simple.to_string())
}

/// Each namespace's Rust imports (`(:rust [geo::Shape])`): the name an
/// import goes by there, and the Rust path it names. Not classes: a Rust
/// trait a `reify` names is one of these (see `protocols`).
static RUST_IMPORTS: std::sync::LazyLock<std::sync::RwLock<HashMap<String, BTreeMap<String, String>>>> =
    std::sync::LazyLock::new(Default::default);

/// Make `name` name the Rust path `path` in `namespace`, as its `ns`
/// form's `(:rust ...)` import does.
pub fn import_rust(namespace: &str, name: &str, path: &str) {
    RUST_IMPORTS.write().unwrap().entry(namespace.to_string()).or_default().insert(name.to_string(), path.to_string());
}

/// The Rust path `symbol` names in the current namespace, when a Rust
/// import makes it name one.
pub fn rust_path(symbol: &str) -> Option<String> {
    RUST_IMPORTS.read().unwrap().get(&namespace())?.get(symbol).cloned()
}

/// What `namespace` imports: simple name, qualified name.
pub fn imports(namespace: &str) -> Vec<(String, String)> {
    IMPORTS
        .read()
        .unwrap()
        .get(namespace)
        .map(|imports| imports.iter().map(|(s, q)| (s.clone(), q.clone())).collect())
        .unwrap_or_default()
}

/// Whether a package is a host one (Java's or Clojure's), whose classes
/// are the table's, as opposed to a namespace's records and types.
pub fn is_host_package(package: &str) -> bool {
    ["java.", "javax.", "clojure.lang"].iter().any(|host| package.starts_with(host))
}

/// The class `symbol` names in `namespace`, as Clojure resolves a class
/// name: a qualified name names its class (`java.io.File`, a record's
/// `my.app.Point`), and an unqualified one the class the namespace imports
/// by that name, `java.lang` being imported into every namespace. None for
/// a symbol naming no class there, including a table class it does not
/// import (see `unimported`).
pub fn resolve_in(namespace: &str, symbol: &str) -> Option<Resolved> {
    if symbol.contains('/') || symbol.is_empty() || symbol.starts_with('.') || symbol.ends_with('.') {
        return None;
    }
    let qualified = if symbol.contains('.') {
        symbol.to_string()
    } else if let Some(class) = imported(symbol) {
        return Some(Resolved::Host(class));
    } else {
        IMPORTS.read().unwrap().get(namespace)?.get(symbol)?.clone()
    };
    match find(&qualified) {
        Some(class) => Some(Resolved::Host(class)),
        None => {
            let (package, _) = qualified.rsplit_once('.')?;
            (!is_host_package(package)).then_some(Resolved::Type(qualified))
        }
    }
}

/// `resolve_in` the current namespace.
pub fn resolve(symbol: &str) -> Option<Resolved> {
    resolve_in(&namespace(), symbol)
}

/// The table class an unqualified `symbol` would name if it were imported
/// (`File` for java.io.File), for errors saying how to import it.
pub fn unimported(symbol: &str) -> Option<&'static Class> {
    (!symbol.contains(['.', '/'])).then(|| find(symbol)).flatten()
}

impl Class {
    /// Whether this is an exception class: Throwable or a subclass of it.
    pub fn is_throwable(&self) -> bool {
        self.ancestors().contains(&"Throwable") || self.name == "Throwable"
    }

    /// Its direct parents as Clojure's `bases` gives them: its superclass
    /// (Object for a class that names none) and its interfaces.
    pub fn bases(&self) -> Vec<&'static str> {
        let mut bases = Vec::new();
        let names_superclass = self.parents.iter().any(|p| find(p).is_some_and(|c| !c.interface));
        if !self.interface && !names_superclass && self.name != "Object" {
            bases.push("Object");
        }
        bases.extend(self.parents.iter().copied());
        bases
    }

    /// Every class and interface it inherits from, most specific first
    /// (each parent before its own parents), Object last for a class.
    pub fn ancestors(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        expand(self.parents, &mut out);
        if !self.interface && self.name != "Object" {
            out.push("Object");
        }
        out
    }
}

/// `parents` and what each inherits, depth first, each once, Object
/// left out (it is last when it belongs at all). A name the table does
/// not know is an interface with no parents.
pub fn expand(parents: &[&'static str], out: &mut Vec<&'static str>) {
    for &parent in parents {
        if parent == "Object" || out.contains(&parent) {
            continue;
        }
        out.push(parent);
        if let Some(class) = find(parent) {
            expand(class.parents, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_parent_is_a_known_class() {
        for class in CLASSES {
            for parent in class.parents {
                assert!(find(parent).is_some(), "{}'s parent {parent} is not in the table", class.name);
            }
        }
    }

    #[test]
    fn finds_by_simple_and_qualified_names() {
        assert_eq!(find("Long").map(|c| c.name), Some("Long"));
        assert_eq!(find("java.lang.Long").map(|c| c.name), Some("Long"));
        assert_eq!(find("clojure.lang.ExceptionInfo").map(|c| c.name), Some("ExceptionInfo"));
        assert_eq!(find("clojure.lang.LispReader$ReaderException").map(|c| c.name), Some("ReaderException"));
        assert!(find("java.util.Long").is_none());
        assert!(find("Nope").is_none());
    }

    #[test]
    fn ancestors_and_bases_as_java_has_them() {
        let long = find("Long").unwrap();
        assert_eq!(long.ancestors(), ["Number", "Comparable", "Object"]);
        assert_eq!(long.bases(), ["Number", "Comparable"]);
        assert_eq!(find("Keyword").unwrap().bases(), ["Object", "Named", "IFn", "Comparable"]);
        assert_eq!(find("Indexed").unwrap().ancestors(), ["Counted"]);
        let arity = find("ArityException").unwrap();
        assert_eq!(arity.ancestors(), ["IllegalArgumentException", "RuntimeException", "Exception", "Throwable", "Object"]);
        assert!(arity.is_throwable());
        assert!(!long.is_throwable());
    }

    #[test]
    fn imports_java_lang_only() {
        assert!(imported("Exception").is_some());
        assert!(imported("String").is_some());
        assert!(imported("ExceptionInfo").is_none());
        assert!(imported("PersistentVector").is_none());
    }
}
