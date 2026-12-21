//! The host classes Clorus values are instances of, as Clojure names them:
//! one table of each class's package and direct parents (its superclass
//! and the interfaces it implements), which everything about classes
//! reads.
//!
//! - The compiler: an unqualified symbol naming a `java.lang` class is
//!   that class, as `java.lang` is imported into every namespace, and
//!   `(IllegalArgumentException. "m")` constructs an exception.
//! - The runtime: the types a value is an instance of (`instance?`,
//!   protocol dispatch), `supers` and `bases`, `isa?` on classes, and
//!   which exceptions a `catch` catches.
//!
//! Classes are named by their simple names (`Long`, `PersistentVector`),
//! as Clorus's `class` gives them.

/// A class or interface.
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

/// Every class Clorus knows, in no particular order.
pub static CLASSES: &[Class] = &[
    class(LANG, "Object", &[]),
    class(LANG, "Number", &[]),
    class(LANG, "Long", &["Number", "Comparable"]),
    class(LANG, "Integer", &["Number", "Comparable"]),
    class(LANG, "Double", &["Number", "Comparable"]),
    class(CLJ, "BigInt", &["Number"]),
    class(CLJ, "Ratio", &["Number", "Comparable"]),
    class(LANG, "Boolean", &["Comparable"]),
    class(LANG, "String", &["CharSequence", "Comparable"]),
    class(LANG, "Character", &["Comparable"]),
    interface(LANG, "Comparable", &[]),
    interface(LANG, "CharSequence", &[]),
    interface(LANG, "Iterable", &[]),
    class(CLJ, "Keyword", &["Named", "IFn", "Comparable"]),
    class(CLJ, "Symbol", &["Named", "IFn", "Comparable"]),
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
    interface(CLJ, "IExceptionInfo", &[]),
    interface(UTIL, "Collection", &[]),
    interface(UTIL, "Map", &[]),
    interface(UTIL, "Set", &["Collection"]),
    class(CLJ, "PersistentVector", &["IPersistentVector", "IFn", "Collection"]),
    class("clojure.core", "Vec", &["IPersistentVector", "IFn", "Collection", "Comparable"]),
    class(CLJ, "PersistentList", &["IPersistentList", "ISeq", "Counted", "Collection"]),
    class(CLJ, "LazySeq", &["ISeq", "Sequential", "Collection"]),
    class(CLJ, "Cons", &["ISeq", "Sequential", "Collection"]),
    class(CLJ, "PersistentVector$ChunkedSeq", &["ISeq", "Sequential", "Counted", "Collection"]),
    class(CLJ, "PersistentArrayMap", &["IPersistentMap", "IFn", "Map"]),
    class(CLJ, "PersistentHashMap", &["IPersistentMap", "IFn", "Map"]),
    class(CLJ, "PersistentTreeMap", &["IPersistentMap", "Reversible", "Sorted", "IFn", "Map"]),
    class(CLJ, "PersistentHashSet", &["IPersistentSet", "IFn", "Set"]),
    class(CLJ, "PersistentTreeSet", &["IPersistentSet", "Reversible", "Sorted", "IFn", "Set"]),
    class(CLJ, "Fn", &["IFn"]),
    class(CLJ, "Atom", &["IDeref"]),
    class(CLJ, "Ref", &["IDeref"]),
    class(CLJ, "Agent", &["IDeref"]),
    class(CLJ, "Var", &["IDeref", "IFn"]),
    class(CLJ, "Var$Unbound", &["IFn"]),
    class(CLJ, "Namespace", &[]),
    class(CLJ, "LineNumberingPushbackReader", &["PushbackReader"]),
    class(IO, "PushbackReader", &["Reader"]),
    class(IO, "BufferedReader", &["Reader"]),
    class(IO, "Reader", &[]),
    class(IO, "BufferedWriter", &["Writer"]),
    class(IO, "StringWriter", &["Writer"]),
    class(IO, "PrintWriter", &["Writer"]),
    class(IO, "Writer", &[]),
    class(IO, "File", &["Comparable"]),
    class("java.util.regex", "Pattern", &[]),
    class("java.util.regex", "Matcher", &[]),
    class(UTIL, "UUID", &["Comparable"]),
    class(UTIL, "Date", &["Comparable"]),
    class("clorus.lang", "Channel", &[]),
    class("clorus.lang", "OpaquePointer", &[]),
    class("clorus.lang", "Socket", &[]),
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
    exception(LANG, "AssertionError", &["Error"], "assertion"),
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
