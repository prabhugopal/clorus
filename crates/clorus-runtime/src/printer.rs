//! Printing, as Clojure's `pr` and `print` print: every value written the
//! way the reader reads it back (or, not readably, as `print` shows it),
//! following the print settings of the calling thread (`*print-length*`,
//! `*print-level*`, `*print-meta*`, `*print-readably*`,
//! `*print-namespace-maps*`, `*print-dup*`), and running the `print-method`
//! (`print-dup`) method a program defines for a value in place of the
//! runtime's own printing of it.
//!
//! `print-method` is a multimethod in clojure.core whose default method is
//! this printer. The printer keeps the dispatch values `print-method` has
//! methods for, as `defmethod` adds them (see
//! [`clorus_print_dispatch_values`]), and calls into the multimethod only
//! for a value whose type, a type it implements, or `:type` metadata is one
//! of them: printing anything else stays here.

use crate::value::{clorus_release, Value, ValueTag};
use crate::vector::PersistentVector;
use std::collections::BTreeSet;
use std::sync::{OnceLock, RwLock};

/// How text is written: readably (`pr`: strings quoted, characters as
/// reader literals) or for display (`print`: both raw).
pub(crate) use crate::string::PrintMode;

/// The print settings of a thread, and where printing is.
pub(crate) struct Printer {
    readably: bool,
    /// `*print-length*`: the most items of a collection printed.
    length: Option<usize>,
    /// `*print-level*`: how deep collections nest before printing as `#`.
    level: Option<usize>,
    /// `*print-meta*`: metadata printed before the value (when readably).
    meta: bool,
    /// `*print-namespace-maps*`: `#:ns{…}` for a map whose keys share a
    /// namespace.
    namespace_maps: bool,
    /// `*print-dup*`: `print-dup`'s methods, not `print-method`'s.
    dup: bool,
    /// The collection nesting of the value being printed.
    depth: usize,
    /// The first exception a `print-method` method threw: printing stops,
    /// and the print throws it.
    thrown: Option<*mut Value>,
    /// Whether `print-method`'s methods run (they don't when printing
    /// recovers from one that threw).
    methods: bool,
}

/// `val` as Clojure prints it on this thread. An exception a `print-method`
/// method threw is the error.
pub(crate) unsafe fn print(val: *mut Value, mode: PrintMode) -> Result<String, *mut Value> {
    let mut printer = Printer::current(mode);
    let text = printer.print(val);
    printer.result(text)
}

/// `val` printed by the runtime alone, no `print-method` method run: for
/// the runtime's own text when a method threw.
pub(crate) unsafe fn print_plain(val: *mut Value, mode: PrintMode) -> String {
    let mut printer = Printer::current(mode);
    printer.methods = false;
    printer.print(val)
}

/// `val` printed by the runtime itself, `print-method`'s default method:
/// its own printing, nested values printed as `print` prints them.
pub(crate) unsafe fn print_default(val: *mut Value, mode: PrintMode) -> Result<String, *mut Value> {
    let mut printer = Printer::current(mode);
    let text = printer.with_meta(val);
    printer.result(text)
}

impl Printer {
    /// This thread's print settings, for printing in `mode`.
    pub(crate) unsafe fn current(mode: PrintMode) -> Printer {
        let truthy = |name: Setting, default: bool| match setting(name) {
            Some(value) => {
                let on = crate::value::clorus_is_truthy(value) != 0;
                clorus_release(value);
                on
            }
            None => default,
        };
        let count = |name: Setting| {
            let value = setting(name)?;
            let n = (!value.is_null() && crate::value::tag_of(value) == ValueTag::Long).then(|| crate::value::long_of(value));
            clorus_release(value);
            n.map(|n| n.max(0) as usize)
        };
        Printer {
            readably: mode == PrintMode::Readable && truthy(Setting::Readably, true),
            length: count(Setting::Length),
            level: count(Setting::Level),
            meta: truthy(Setting::Meta, false),
            namespace_maps: truthy(Setting::NamespaceMaps, false),
            dup: truthy(Setting::Dup, false),
            depth: 0,
            thrown: None,
            methods: true,
        }
    }

    fn result(&mut self, text: String) -> Result<String, *mut Value> {
        match self.thrown.take() {
            Some(exception) => Err(exception),
            None => Ok(text),
        }
    }

    /// `val` printed: by its `print-method` method when it has one, else
    /// by the runtime, its metadata first when `*print-meta*` says so.
    /// An atom, ref, agent, delay, promise, future or volatile, as Clojure
    /// prints a reference (its `deref-as-map`):
    /// `#object[clojure.lang.Atom 0x1f {:status :ready, :val 1}]`. Pending
    /// when not yet realized (its value nil), failed when it threw or the
    /// agent failed.
    unsafe fn reference(&mut self, val: *mut Value) -> String {
        let pending = crate::deferred::deferred_of(val).is_some_and(|d| !d.is_realized());
        let (status, value) = if pending {
            ("pending", Value::nil())
        } else {
            let value = crate::atom::clorus_deref(val);
            if crate::error::is_exception(value) {
                let error = crate::value::clorus_exception_payload(value);
                crate::value::clorus_retain(error);
                crate::value::clorus_release(value);
                ("failed", error)
            } else if crate::agent::is_failed(val) {
                ("failed", value)
            } else {
                ("ready", value)
            }
        };
        let shown = self.print_map_entries(&[("status", Value::keyword(status)), ("val", value)]);
        format!(
            "#object[{} 0x{:x} {shown}]",
            crate::protocols::class_name(val),
            crate::hash::hasheq(val) as u32
        )
    }

    /// `{:k1 v1, :k2 v2}` printed, taking the values.
    unsafe fn print_map_entries(&mut self, entries: &[(&str, *mut Value)]) -> String {
        let map = crate::value::keyword_map(entries);
        let shown = self.print(map);
        crate::value::clorus_release(map);
        shown
    }

    pub(crate) unsafe fn print(&mut self, val: *mut Value) -> String {
        if self.thrown.is_some() {
            return String::new();
        }
        if let Some(method) = self.method_for(val) {
            return self.run_method(method, val);
        }
        self.with_meta(val)
    }

    /// The runtime's printing of `val`, after its metadata when printed.
    unsafe fn with_meta(&mut self, val: *mut Value) -> String {
        if !(self.meta && self.readably && !val.is_null() && crate::value::header_of(val).has_metadata()) {
            return self.plain(val);
        }
        let mut out = String::new();
        {
            let meta = crate::value::value_meta_get(val);
            if !meta.is_null() && crate::value::tag_of(meta) == ValueTag::HashMap && crate::collections::clorus_count(meta) > 0 {
                out.push('^');
                // A metadata map of a :tag alone prints as the tag (^String x).
                let tag = Value::keyword("tag");
                let only_tag = crate::collections::clorus_count(meta) == 1 && {
                    let t = crate::map::clorus_map_get(meta, tag);
                    let has = !t.is_null() && crate::value::tag_of(t) != ValueTag::Nil;
                    clorus_release(t);
                    has
                };
                if only_tag {
                    let t = crate::map::clorus_map_get(meta, tag);
                    out.push_str(&self.print(t));
                    clorus_release(t);
                } else {
                    out.push_str(&self.print(meta));
                }
                clorus_release(tag);
                out.push(' ');
            }
            clorus_release(meta);
        }
        out.push_str(&self.plain(val));
        out
    }

    /// The method `print-method` (`print-dup`) has for `val` other than
    /// its default, owned; None when it has none.
    unsafe fn method_for(&self, val: *mut Value) -> Option<*mut Value> {
        if !self.methods || !has_method_for(self.dup, val) {
            return None;
        }
        let find = crate::var::core_root("__clorus-print-method-of");
        if find.is_null() || crate::value::tag_of(find) == ValueTag::Nil {
            clorus_release(find);
            return None;
        }
        let dup = Value::boolean(self.dup);
        let method = crate::function::call(find, &[val, dup]);
        clorus_release(dup);
        clorus_release(find);
        match method {
            Ok(m) if !m.is_null() && crate::value::tag_of(m) != ValueTag::Nil => Some(m),
            Ok(m) => {
                clorus_release(m);
                None
            }
            Err(e) => {
                clorus_release(e);
                None
            }
        }
    }

    /// Run `method` (owned) on `val` with a string writer, as `pr` passes
    /// `*out*`: what it wrote. When printing for display, the method runs
    /// with `*print-readably*` false, as `print` binds it.
    unsafe fn run_method(&mut self, method: *mut Value, val: *mut Value) -> String {
        let writer = crate::writer::clorus_string_writer();
        let bound = !self.readably && push_not_readably();
        let result = crate::function::call(method, &[val, writer]);
        if bound {
            crate::var::clorus_pop_thread_bindings();
        }
        clorus_release(method);
        let text = crate::writer::writer_of(writer).and_then(|w| w.text()).unwrap_or_default();
        clorus_release(writer);
        match result {
            Ok(r) => clorus_release(r),
            Err(e) => {
                if self.thrown.is_none() {
                    self.thrown = Some(e);
                } else {
                    clorus_release(e);
                }
            }
        }
        text
    }

    /// The items of a collection printed between `open` and `close`,
    /// `*print-level*` and `*print-length*` applied: `#` past the level, and
    /// `...` for the items past the length. `next` gives the items in turn
    /// (owned), None when there are no more.
    unsafe fn items(
        &mut self,
        open: &str,
        close: &str,
        separator: &str,
        next: &mut dyn FnMut(&mut Self) -> Option<String>,
    ) -> String {
        if self.level.is_some_and(|level| self.depth >= level) {
            return "#".to_string();
        }
        self.depth += 1;
        let mut parts = Vec::new();
        loop {
            if self.length.is_some_and(|length| parts.len() >= length) {
                // More items than the length: say so, as Clojure does.
                if next(self).is_some() {
                    parts.push("...".to_string());
                }
                break;
            }
            match next(self) {
                Some(part) => parts.push(part),
                None => break,
            }
            if self.thrown.is_some() {
                break;
            }
        }
        self.depth -= 1;
        format!("{open}{}{close}", parts.join(separator))
    }

    /// A seq's items in turn, printed: lazy seqs realized one item at a
    /// time, no further than printing goes.
    unsafe fn sequential(&mut self, coll: *mut Value, open: &str, close: &str) -> String {
        let mut current = crate::collections::clorus_seq(coll);
        if crate::value::clorus_is_exception(current) {
            self.thrown = Some(current);
            return String::new();
        }
        let text = self.items(open, close, " ", &mut |printer| {
            if current.is_null() || crate::value::tag_of(current) == ValueTag::Nil {
                return None;
            }
            let first = crate::collections::clorus_first(current);
            let part = printer.print(first);
            clorus_release(first);
            let rest = crate::collections::clorus_rest(current);
            clorus_release(current);
            current = crate::collections::clorus_seq(rest);
            clorus_release(rest);
            if crate::value::clorus_is_exception(current) {
                printer.thrown.get_or_insert(current);
                current = Value::nil();
            }
            Some(part)
        });
        clorus_release(current);
        text
    }

    /// A map's entries, `key value` separated by `, `.
    unsafe fn map_entries(&mut self, entries: Vec<(*mut Value, *mut Value)>, open: &str, lifted: bool) -> String {
        let mut entries = entries.into_iter();
        self.items(open, "}", ", ", &mut |printer| {
            let (k, v) = entries.next()?;
            let key = if lifted { name_of(k) } else { printer.print(k) };
            Some(format!("{key} {}", printer.print(v)))
        })
    }

    /// The runtime's own printing of `val`. Every value kind is matched
    /// here, so a new kind must decide how it prints.
    unsafe fn plain(&mut self, val: *mut Value) -> String {
        use crate::string::{char_to_reader_literal, format_double, quote_string};
        if val.is_null() {
            return "nil".to_string();
        }
        match crate::value::header_of(val).tag() {
            ValueTag::Nil => "nil".to_string(),
            ValueTag::Bool => if (*val).as_bool() { "true" } else { "false" }.to_string(),
            ValueTag::Long => crate::value::long_of(val).to_string(),
            ValueTag::BigInt | ValueTag::Ratio => crate::bignum::printed(val),
            ValueTag::Decimal => crate::decimal::printed(val),
            ValueTag::Double => {
                // Printed forms use the reader's symbolic values.
                let d = (*val).as_double();
                if d.is_nan() {
                    "##NaN".to_string()
                } else if d.is_infinite() {
                    if d > 0.0 { "##Inf" } else { "##-Inf" }.to_string()
                } else {
                    format_double(d)
                }
            }
            ValueTag::String if self.readably => quote_string((*val).as_string()),
            ValueTag::String => (*val).as_string().to_string(),
            ValueTag::Char if self.readably => char_to_reader_literal((*val).as_char()),
            ValueTag::Char => (*val).as_char().to_string(),
            ValueTag::Keyword => format!(":{}", (*val).as_keyword()),
            ValueTag::Symbol => (*val).as_symbol().to_string(),
            ValueTag::Vector => {
                let vec_ptr = (*val).as_ptr() as *mut PersistentVector;
                let (count, mut i) = ((*vec_ptr).count(), 0);
                self.items("[", "]", " ", &mut |printer| {
                    (i < count).then(|| {
                        let item = PersistentVector::nth(vec_ptr, i);
                        i += 1;
                        let part = printer.print(item);
                        clorus_release(item);
                        part
                    })
                })
            }
            ValueTag::List
            | ValueTag::LazySeq
            | ValueTag::SeqNode
            | ValueTag::VectorSeq
            | ValueTag::Range
            | ValueTag::ChunkedCons
            | ValueTag::NativeSeq => {
                self.sequential(val, "(", ")")
            }
            // An exception, as `catch` binds it, prints as Clojure prints one,
            // #error {...}: what it says, not how Clorus keeps it.
            ValueTag::HashMap if crate::error::is_exception_payload(val) => {
                crate::string::print_exception(val, &mut |v| self.print(v))
            }
            ValueTag::HashMap => {
                // In the map's own order, which is `seq`'s, as Clojure prints.
                let map_ptr = (*val).as_ptr() as *mut crate::map::ClorusHashMap;
                let entries = (*map_ptr).entries_iter();
                match (*map_ptr).type_info() {
                    None => match self.namespace_maps.then(|| shared_namespace(&entries)).flatten() {
                        Some(ns) => self.map_entries(entries, &format!("#:{ns}{{"), true),
                        None => self.map_entries(entries, "{", false),
                    },
                    Some(t) if t.kind == crate::map::TypeKind::Record => {
                        let open = format!("#{}{{", t.name);
                        self.map_entries(entries, &open, false)
                    }
                    // A type implementing ISeq prints as a seq, as Clojure's
                    // print-method prints any ISeq.
                    Some(_) if crate::interfaces::type_of(val).iseq().is_some() => self.sequential(val, "(", ")"),
                    Some(_) => object(val),
                }
            }
            ValueTag::HashSet => {
                // In the set's own order, which is `seq`'s, as Clojure prints.
                let set_ptr = (*val).as_ptr() as *mut crate::set::ClorusHashSet;
                let mut values = (*set_ptr).values().into_iter();
                self.items("#{", "}", " ", &mut |printer| values.next().map(|v| printer.print(v)))
            }
            ValueTag::Exception => {
                let payload = (*val).as_exception_payload();
                if crate::error::is_exception_payload(payload) {
                    self.print(payload)
                } else {
                    format!("#error {{:thrown {}}}", self.print(payload))
                }
            }
            ValueTag::Function | ValueTag::MultiArityFunction => "#<function>".to_string(),
            ValueTag::Atom | ValueTag::Ref | ValueTag::Agent | ValueTag::Deferred => self.reference(val),
            ValueTag::Channel => "#<channel>".to_string(),
            ValueTag::Var => {
                let var_ptr = (*val).as_var();
                match var_ptr.as_ref() {
                    None => "#<var>".to_string(),
                    // A var with no name, as with-local-vars makes.
                    Some(var) if var.name.is_empty() => "#<Var: --unnamed-->".to_string(),
                    Some(var) => format!("#'{}", var.name),
                }
            }
            // As Java prints an object: its class and identity.
            ValueTag::Transient | ValueTag::Array | ValueTag::Reader | ValueTag::Chunk | ValueTag::ChunkBuffer => object(val),
            // As Clojure prints an object: its class, identity and toString.
            ValueTag::Host => format!(
                "#object[{} 0x{:x} {}]",
                crate::protocols::class_name(val),
                crate::hash::identity_hash((*val).as_ptr()) as u32,
                quote_string(&crate::host::host_of(val).and_then(|o| o.text()).unwrap_or_else(|| identity_string(val)))
            ),
            // As Clojure prints a writer: its class, identity and text.
            ValueTag::Writer => format!(
                "#object[{} 0x{:x} {}]",
                crate::protocols::class_name(val),
                crate::hash::hasheq(val) as u32,
                quote_string(&crate::writer::writer_of(val).and_then(|w| w.text()).unwrap_or_default())
            ),
            ValueTag::Namespace => {
                let name = crate::namespace::namespace_of(val).map_or("", |ns| ns.name.as_str());
                format!("#object[clojure.lang.Namespace 0x{:x} \"{name}\"]", crate::hash::hasheq(val) as u32)
            }
            ValueTag::Regex => {
                let pattern = (*val).as_ptr() as *const crate::regex::Pattern;
                format!("#\"{}\"", (*pattern).source)
            }
            ValueTag::Uuid | ValueTag::Inst => {
                let (tag, text) = crate::instant::literal(val).expect("a UUID or an instant");
                format!("#{tag} \"{text}\"")
            }
        }
    }
}

/// A value as Java prints an object it knows nothing more of:
/// `#object[class 0xid "class@id"]`.
pub(crate) unsafe fn object(val: *mut Value) -> String {
    let class = crate::protocols::class_name(val);
    let id = crate::hash::hasheq(val) as u32;
    format!("#object[{class} 0x{id:x} {}]", crate::string::quote_string(&identity_string(val)))
}

/// Java's `Object.toString`: the class and the identity hash, `user.P@1f`.
pub(crate) unsafe fn identity_string(val: *mut Value) -> String {
    format!("{}@{:x}", crate::protocols::class_name(val), crate::hash::hasheq(val) as u32)
}

/// The namespace every key of a map shares, when every key is a keyword or
/// a symbol with one (and there is a key): what `*print-namespace-maps*`
/// lifts out, `#:ns{…}`.
unsafe fn shared_namespace(entries: &[(*mut Value, *mut Value)]) -> Option<String> {
    let mut shared: Option<&str> = None;
    for (key, _) in entries {
        let name = match crate::value::tag_of(*key) {
            ValueTag::Keyword => (**key).as_keyword(),
            ValueTag::Symbol => (**key).as_symbol(),
            _ => return None,
        };
        let (ns, _) = name.split_once('/').filter(|(ns, local)| !ns.is_empty() && !local.is_empty())?;
        match shared {
            Some(seen) if seen != ns => return None,
            _ => shared = Some(ns),
        }
    }
    shared.map(str::to_string)
}

/// The namespace every key of the map `m` shares, as a string, or nil:
/// what clojure.core's private `lift-ns` lifts (which pprint calls), by the
/// printer's own rule. Borrows `m`.
///
/// # Safety
///
/// `m` is a live value (`m` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_shared_namespace(m: *mut Value) -> *mut Value {
    unsafe {
        if m.is_null() || crate::value::tag_of(m) != ValueTag::HashMap {
            return Value::nil();
        }
        let map_ptr = (*m).as_ptr() as *const crate::map::ClorusHashMap;
        let entries = (*map_ptr).entries_iter();
        shared_namespace(&entries).map_or_else(Value::nil, |ns| Value::string(&ns))
    }
}

/// A keyword or symbol key printed without its namespace, as a lifted
/// namespace map prints its keys.
unsafe fn name_of(key: *mut Value) -> String {
    match crate::value::tag_of(key) {
        ValueTag::Keyword => format!(":{}", (*key).as_keyword().split_once('/').map_or("", |(_, n)| n)),
        _ => (*key).as_symbol().split_once('/').map_or("", |(_, n)| n).to_string(),
    }
}

/// The print settings, the vars of clojure.core that hold them.
#[derive(Clone, Copy)]
enum Setting {
    Readably,
    Length,
    Level,
    Meta,
    NamespaceMaps,
    Dup,
}

const SETTING_VARS: [&str; 6] = [
    "clojure.core/*print-readably*",
    "clojure.core/*print-length*",
    "clojure.core/*print-level*",
    "clojure.core/*print-meta*",
    "clojure.core/*print-namespace-maps*",
    "clojure.core/*print-dup*",
];

/// The value the setting's var has on this thread, owned; None before
/// core defines it. Each var is found once.
unsafe fn setting(setting: Setting) -> Option<*mut Value> {
    static VARS: [OnceLock<usize>; 6] = [const { OnceLock::new() }; 6];
    let slot = &VARS[setting as usize];
    let var = match slot.get() {
        Some(var) => *var as *mut crate::var::Var,
        None => {
            let value = crate::namespace::find_var(SETTING_VARS[setting as usize])?;
            let var = crate::var::clorus_value_as_var(value);
            if var.is_null() {
                return None;
            }
            *slot.get_or_init(|| var as usize) as *mut crate::var::Var
        }
    };
    let value = crate::var::clorus_var_get(var);
    (!value.is_null()).then_some(value)
}

/// Bind `*print-readably*` false on this thread, as `print` does, for a
/// `print-method` method it runs; false when core has not defined it.
unsafe fn push_not_readably() -> bool {
    let Some(var) = crate::namespace::find_var("clojure.core/*print-readably*") else {
        return false;
    };
    let bindings = crate::map::clorus_map_empty();
    let no = Value::boolean(false);
    let map = crate::map::clorus_map_assoc(bindings, var, no);
    crate::value::release_all([bindings, no]);
    let pushed = crate::var::clorus_push_thread_bindings(map);
    clorus_release(map);
    let ok = !crate::value::clorus_is_exception(pushed);
    clorus_release(pushed);
    ok
}

/// The dispatch values `print-method` (index 0) and `print-dup` (index 1)
/// have methods for, besides their defaults, as names: a keyword as
/// `:ns/name`, a class as its symbol.
fn dispatch_values() -> &'static RwLock<[DispatchValues; 2]> {
    static VALUES: OnceLock<RwLock<[DispatchValues; 2]>> = OnceLock::new();
    VALUES.get_or_init(Default::default)
}

/// Whether `print-method` (index 0) or `print-dup` (1) has a method for a
/// class of the runtime's own values: `DispatchValues::builtin`, read
/// without the lock.
static BUILTIN_METHODS: [std::sync::atomic::AtomicBool; 2] =
    [std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(false)];

/// The dispatch values a multimethod has methods for, and whether any of
/// them names a class of the runtime's own values (`String`,
/// `IPersistentMap`) rather than a record's or type's (`user.P`) or a
/// keyword: only then can a number, a string or a collection have one.
#[derive(Default)]
struct DispatchValues {
    names: BTreeSet<String>,
    builtin: bool,
}

/// A dispatch value as the printer names it.
unsafe fn dispatch_name(value: *mut Value) -> Option<String> {
    match crate::value::tag_of(value) {
        ValueTag::Keyword => Some(format!(":{}", (*value).as_keyword())),
        ValueTag::Symbol => Some((*value).as_symbol().to_string()),
        ValueTag::String => Some((*value).as_string().to_string()),
        _ => None,
    }
}

/// Whether the multimethod may have a method for `val`: its `:type`
/// metadata, its class or a type it implements is a dispatch value with
/// a method.
unsafe fn has_method_for(dup: bool, val: *mut Value) -> bool {
    use std::sync::atomic::Ordering;
    if val.is_null() {
        return false;
    }
    // Without the lock: a value with no metadata and no type of its own
    // has a method only when one is for a class of the runtime's values.
    if !BUILTIN_METHODS[dup as usize].load(Ordering::Acquire)
        && !crate::value::header_of(val).has_metadata()
        && crate::protocols::type_info(val).is_none()
    {
        return false;
    }
    let values = dispatch_values().read().unwrap_or_else(|e| e.into_inner());
    let values = &values[dup as usize];
    if values.names.is_empty() || val.is_null() || crate::value::tag_of(val) == ValueTag::Nil {
        return false;
    }
    if crate::value::header_of(val).has_metadata() {
        let meta = crate::value::value_meta_get(val);
        if !meta.is_null() && crate::value::tag_of(meta) == ValueTag::HashMap {
            let key = Value::keyword("type");
            let t = crate::map::clorus_map_get(meta, key);
            let typed = dispatch_name(t).is_some_and(|name| values.names.contains(&name));
            crate::value::release_all([key, t]);
            if typed {
                clorus_release(meta);
                return true;
            }
        }
        clorus_release(meta);
    }
    if !values.builtin && crate::protocols::type_info(val).is_none() {
        return false;
    }
    crate::protocols::type_chain(val).iter().any(|name| values.names.contains(*name))
}

/// Record the dispatch values `print-method` (`dup` false) or `print-dup`
/// (`dup` true) has methods for, `values` a seq of them; clojure.core
/// calls it when their methods change. Borrows its arguments.
///
/// # Safety
///
/// `dup` and `values` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_print_dispatch_values(dup: *mut Value, values: *mut Value) -> *mut Value {
    unsafe {
        let index = (crate::value::clorus_is_truthy(dup) != 0) as usize;
        let mut names = BTreeSet::new();
        let count = crate::collections::clorus_count(values);
        let items = crate::collections::clorus_seq(values);
        let mut current = items;
        for _ in 0..count {
            let first = crate::collections::clorus_first(current);
            if let Some(name) = dispatch_name(first) {
                names.insert(name);
            }
            clorus_release(first);
            let rest = crate::collections::clorus_rest(current);
            clorus_release(current);
            current = crate::collections::clorus_seq(rest);
            clorus_release(rest);
        }
        clorus_release(current);
        // A record's or type's class is qualified (user.P); a keyword is
        // :k. Anything else names one of the runtime's own classes.
        let builtin = names.iter().any(|name| !name.starts_with(':') && !name.contains('.'));
        dispatch_values().write().unwrap_or_else(|e| e.into_inner())[index] = DispatchValues { names, builtin };
        BUILTIN_METHODS[index].store(builtin, std::sync::atomic::Ordering::Release);
        Value::nil()
    }
}

/// `(print-method x w)`'s default: `x` as the runtime prints it, readably
/// unless `*print-readably*` is false, written to `w`. Borrows its
/// arguments.
///
/// # Safety
///
/// `x` and `writer` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_print_default(x: *mut Value, writer: *mut Value) -> *mut Value {
    unsafe {
        match print_default(x, PrintMode::Readable) {
            Ok(text) => write_to(writer, &text),
            Err(exception) => exception,
        }
    }
}

/// Write `text` to the writer `w`: a runtime writer directly, anything
/// else by its `write` method. Nil, or the exception writing threw.
pub(crate) unsafe fn write_to(writer: *mut Value, text: &str) -> *mut Value {
    if let Some(w) = crate::writer::writer_of(writer) {
        w.write(text);
        return Value::nil();
    }
    let name = Value::string("write");
    let text = Value::string(text);
    let args = crate::collections::clorus_vector_of(&text as *const _ as *mut *mut Value, 1);
    let result = crate::method::clorus_method_call(writer, name, args);
    crate::value::release_all([name, text, args]);
    result
}
