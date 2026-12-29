/// Var (variable) support for dynamic bindings
/// Vars are first-class objects that hold a root value and metadata
use crate::value::{Value, ValueTag};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

thread_local! {
    /// Thread-local dynamic binding stack.
    /// Key is Var pointer address, value is stack of bound values (top = last).
    static DYNAMIC_BINDINGS: RefCell<HashMap<usize, Vec<*mut Value>>> = RefCell::new(HashMap::new());

    /// The frames `push-thread-bindings` pushed, innermost last: the vars
    /// each bound, for `pop-thread-bindings` to unbind together.
    static FRAMES: RefCell<Vec<Vec<usize>>> = const { RefCell::new(Vec::new()) };
}

#[inline]
fn var_error_logging_enabled() -> bool {
    std::env::var("CLORUS_LOG_CALL_ERRORS")
        .ok()
        .map(|v| v != "0")
        .unwrap_or(false)
}

/// A thread's dynamic bindings, taken where work is handed to another
/// thread and in effect there while it runs, as Clojure's
/// `binding-conveyor-fn` conveys them to futures and agent actions: each
/// bound var's innermost value, retained.
pub(crate) struct Bindings(Vec<(usize, *mut Value)>);

// The values are retained and only read; vars live as long as the program.
unsafe impl Send for Bindings {}

impl Bindings {
    /// This thread's bindings.
    pub(crate) fn capture() -> Bindings {
        Bindings(DYNAMIC_BINDINGS.with(|map_cell| {
            map_cell
                .borrow()
                .iter()
                .filter_map(|(var, stack)| stack.last().map(|value| (*var, *value)))
                .inspect(|(_, value)| unsafe { crate::value::clorus_retain(*value) })
                .collect()
        }))
    }

    /// Run `f` with these bindings in effect on this thread.
    pub(crate) fn run<R>(mut self, f: impl FnOnce() -> R) -> R {
        let bound = std::mem::take(&mut self.0);
        for (var, value) in &bound {
            unsafe { clorus_var_push_binding(*var as *mut Var, *value) };
            unsafe { crate::value::clorus_release(*value) };
        }
        let result = f();
        for (var, _) in bound.iter().rev() {
            unsafe { clorus_var_pop_binding(*var as *mut Var) };
        }
        result
    }
}

impl Drop for Bindings {
    fn drop(&mut self) {
        for (_, value) in self.0.drain(..) {
            unsafe { crate::value::clorus_release(value) };
        }
    }
}

/// Var structure
/// Holds a root binding and optional metadata
pub struct Var {
    /// Symbol name (e.g., "*out*")
    pub name: String,

    /// Root value (default binding)
    pub(crate) root: crate::lock::ValueSlot,

    /// Metadata map (e.g., {:dynamic true, :doc "..."})
    pub metadata: Mutex<HashMap<String, *mut Value>>,

    /// How many thread bindings of this var are in effect on any thread. A
    /// read looks for this thread's binding only while there are some, as
    /// Clojure's Var checks `threadBound` first.
    bindings: AtomicUsize,

    /// Held while `alter-var-root` computes the new root, so that
    /// concurrent alterations apply one after the other, as Clojure's do.
    altering: Mutex<()>,

    /// Its validator and watches, which see changes of its root.
    pub(crate) reference: crate::reference::Reference,

    /// The flag compiled code tests before calling this var's function
    /// directly: null while direct calls may bypass the var, set once its
    /// root is replaced or it is dynamic, from then on calls go through
    /// the var and see its current value, as Clojure's do.
    direct: AtomicPtr<*mut Value>,

    /// Where it is defined, as `def` records it: `:line`, `:column` and
    /// `:file` of its metadata, kept as they are and made entries only when
    /// the metadata is asked for.
    place: Mutex<Option<Place>>,

    /// Its parameter lists, as `defn` and `defmacro` record them: the text
    /// of the list `:arglists` is, read only when the metadata is asked
    /// for, so defining a function builds no data for it.
    arglists: Mutex<Option<Box<str>>>,

    /// The Var value that is this var (`Value::from_var` records it), so a
    /// var met by its address, as the binding stacks key it, is the same
    /// value `#'x` is.
    this: AtomicPtr<Value>,

    /// Made dynamic without metadata saying so, as `with-local-vars`'
    /// vars are (Clojure's `setDynamic`).
    dynamic: AtomicBool,
}

/// Where a var is defined.
#[derive(Clone)]
struct Place {
    line: i64,
    column: i64,
    file: Arc<str>,
}

/// `file`, shared: the vars of one file share its name.
fn interned_file(file: &str) -> Arc<str> {
    static FILES: std::sync::OnceLock<Mutex<HashMap<String, Arc<str>>>> = std::sync::OnceLock::new();
    let mut files = FILES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    files.entry(file.to_string()).or_insert_with(|| Arc::from(file)).clone()
}

impl Var {
    /// Create a new Var with a root value
    pub(crate) fn new(name: String, root: *mut Value) -> Self {
        if !root.is_null() {
            unsafe { crate::value::clorus_retain(root) };
        }
        Var {
            name,
            root: crate::lock::ValueSlot::new(root),
            metadata: Mutex::new(HashMap::new()),
            bindings: AtomicUsize::new(0),
            altering: Mutex::new(()),
            reference: Default::default(),
            direct: AtomicPtr::new(std::ptr::null_mut()),
            place: Mutex::new(None),
            arglists: Mutex::new(None),
            this: AtomicPtr::new(std::ptr::null_mut()),
            dynamic: AtomicBool::new(false),
        }
    }

    /// Set the root value (alter-var-root)
    pub(crate) fn set_root(&self, new_value: *mut Value) {
        if !new_value.is_null() {
            unsafe { crate::value::clorus_retain(new_value) };
        }
        // Swap under the lock; free the old root after, outside it.
        let old = self.root.replace(new_value);
        if !old.is_null() {
            self.call_through_var();
            unsafe { crate::value::clorus_release(old) };
        }
    }

    /// Makes `new_value` (borrowed) the root, as `def`, `.bindRoot` and
    /// `alter-var-root` do: once the validator accepts it, then telling the
    /// watches. `this` is the var's value. The validator's or a watch's
    /// exception is the error.
    pub(crate) unsafe fn change_root(&self, this: *mut Value, new_value: *mut Value) -> Result<(), *mut Value> {
        (unsafe { self.reference.validate(new_value) })?;
        if !self.reference.has_watches() {
            self.set_root(new_value);
            return Ok(());
        }
        let old = self.root_owned();
        self.set_root(new_value);
        let told = unsafe { self.reference.notify(this, old, new_value) };
        if !old.is_null() {
            unsafe { crate::value::clorus_release(old) };
        }
        told
    }

    /// From now on, calls compiled against this var go through it.
    fn call_through_var(&self) {
        let flag = self.direct.load(Ordering::Acquire);
        if !flag.is_null() {
            // Any non-null value; compiled code only tests for null.
            unsafe { (*(flag as *const AtomicPtr<Value>)).store(flag as *mut Value, Ordering::Release) };
        }
    }

    /// The root value, retained (see `ValueSlot`); null when unbound.
    pub fn root_owned(&self) -> *mut Value {
        self.root.get_owned()
    }

    /// Check if this var is dynamic (has :dynamic metadata)
    pub fn is_dynamic(&self) -> bool {
        if self.dynamic.load(Ordering::Acquire) {
            return true;
        }
        let meta = self.metadata.lock().unwrap();
        meta.get("dynamic").is_some_and(|v| unsafe { crate::value::clorus_is_truthy(*v) } != 0)
    }

    /// Record `value` as the Var value that is this var.
    pub(crate) fn set_value(&self, value: *mut Value) {
        self.this.store(value, Ordering::Release);
    }

    /// The Var value that is this var, borrowed.
    fn value(&self) -> *mut Value {
        self.this.load(Ordering::Acquire)
    }

    /// Whether this thread binds it.
    fn thread_bound(var: *mut Var) -> bool {
        let any = unsafe { (*var).bindings.load(Ordering::Acquire) > 0 };
        any && DYNAMIC_BINDINGS.with(|map| map.borrow().get(&(var as usize)).is_some_and(|stack| !stack.is_empty()))
    }

    /// Get metadata value for a key
    pub fn get_meta(&self, key: &str) -> Option<*mut Value> {
        let meta = self.metadata.lock().unwrap();
        meta.get(key).copied()
    }

    /// Set metadata value for a key
    pub(crate) fn set_meta(&self, key: String, value: *mut Value) {
        let mut meta = self.metadata.lock().unwrap();
        if !value.is_null() {
            unsafe { crate::value::clorus_retain(value) };
        }
        if let Some(old) = meta.insert(key, value) {
            if !old.is_null() {
                unsafe { crate::value::clorus_release(old) };
            }
        }
    }

    /// `(reset-meta! var m)`: `m` is all its metadata from now on, where it
    /// is defined and its parameter lists included (`alter-meta!` passes
    /// them on in the map it makes from the metadata).
    pub(crate) fn reset_meta(&self, meta_map: *mut Value) {
        self.replace_meta_from_map(meta_map);
        *self.place.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.arglists.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Replace all metadata with entries from `meta_map`.
    /// `meta_map` must be a Clorus HashMap value.
    pub(crate) fn replace_meta_from_map(&self, meta_map: *mut Value) {
        // Metadata contract: only map or nil is valid.
        // Invalid metadata values keep existing metadata unchanged.
        let is_nil = meta_map.is_null() || unsafe { crate::value::tag_of(meta_map) } == ValueTag::Nil;
        let is_map = !meta_map.is_null() && unsafe { crate::value::tag_of(meta_map) } == ValueTag::HashMap;
        if !is_nil && !is_map {
            return;
        }

        // Clear old metadata and release old values.
        let mut meta = self.metadata.lock().unwrap();
        for v in meta.values() {
            if !(*v).is_null() {
                unsafe { crate::value::clorus_release(*v) };
            }
        }
        meta.clear();

        if is_nil {
            return;
        }

        let map_ptr = unsafe { (*meta_map).as_ptr() } as *mut crate::map::ClorusHashMap;
        for (k, v) in unsafe { (*map_ptr).entries_iter() } {
            let key_str = if k.is_null() {
                None
            } else {
                match unsafe { crate::value::tag_of(k) } {
                    ValueTag::Keyword => Some(unsafe { (*k).as_keyword() }.to_string()),
                    ValueTag::String => Some(unsafe { (*k).as_string() }.to_string()),
                    _ => None,
                }
            };

            if let Some(key) = key_str {
                if !v.is_null() {
                    unsafe { crate::value::clorus_retain(v) };
                }
                meta.insert(key, v);
            }
        }
    }
}

impl Drop for Var {
    fn drop(&mut self) {

        let root = self.root.get_mut();
        if !root.is_null() {
            unsafe { crate::value::clorus_release(root) };
        }

        if let Ok(meta) = self.metadata.lock() {
            for v in meta.values() {
                if !(*v).is_null() {
                    unsafe { crate::value::clorus_release(*v) };
                }
            }
        }
    }
}

// FFI functions for Var operations

/// Create a new Var
/// Args: name (String*), root_value (Value*)
/// Returns: Var* (as opaque pointer)
///
/// # Safety
///
/// `name_ptr` and `root_value` are live values (`name_ptr` may be null), borrowed: see the
/// [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_var_new(name_ptr: *mut Value, root_value: *mut Value) -> *mut Var {
    if name_ptr.is_null() {
        return std::ptr::null_mut();
    }

    // Extract name from Value
    let name = if unsafe { crate::value::tag_of(name_ptr) } == ValueTag::String {
        (unsafe { (*name_ptr).as_string() }).to_string()
    } else {
        "unnamed".to_string()
    };

    let var = Var::new(name, root_value);
    Box::into_raw(Box::new(var))
}

/// `def`: the var `name` (namespace-qualified, a C string) in the global
/// `slot`, with root `value` and metadata `meta` (a map, or nil for none).
/// A var already in the slot is the same var, its root and metadata
/// replaced, as Clojure's def does on redefinition. Borrows `value` and
/// `meta`; returns the var (owned), what `def` evaluates to.
///
/// `line`, `column` and `file` (null, or a C string) are where it is
/// defined, for its metadata; a line of 0 is no place. `arglists` (null,
/// or a C string) is the text of its parameter lists, its `:arglists`.
///
/// # Safety
///
/// `value` and `meta` are live values (`value` and `meta` may be null), borrowed: see the
/// [calling convention](crate#calling-convention). `slot` points to the var's global slot,
/// which lives as long as the program and holds null or the var this export put there.
/// `name` is a NUL-terminated string; `file` and `arglists` are null or one.
#[no_mangle]
pub unsafe extern "C" fn clorus_define_var(
    slot: *mut *mut Value,
    name: *const std::os::raw::c_char,
    value: *mut Value,
    meta: *mut Value,
    line: i64,
    column: i64,
    file: *const std::os::raw::c_char,
    arglists: *const std::os::raw::c_char,
) -> *mut Value {
    let existing = unsafe { *slot };
    let var_value = if !existing.is_null() && unsafe { crate::value::tag_of(existing) } == ValueTag::Var {
        existing
    } else {
        let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned();
        let var_value = Value::from_var(Box::into_raw(Box::new(Var::new(name, std::ptr::null_mut()))));
        if !existing.is_null() {
            unsafe { crate::value::clorus_release(existing) };
        }
        unsafe { *slot = var_value };
        var_value
    };
    let var = unsafe { &*(*var_value).as_var() };
    // A top-level function that captures nothing lives as long as its
    // code, which is never freed: so is it, and reading the var that
    // holds it takes no lock.
    if unsafe { crate::function::captures_nothing(value) } {
        unsafe { crate::value::make_permanent(value) };
    }
    // `(def name)` (no value) leaves the root as it is.
    if !value.is_null() {
        if let Err(exception) = unsafe { var.change_root(var_value, value) } {
            return exception;
        }
    }
    var.replace_meta_from_map(meta);
    let place = (line > 0 && !file.is_null()).then(|| Place {
        line,
        column,
        file: interned_file(&unsafe { std::ffi::CStr::from_ptr(file) }.to_string_lossy()),
    });
    *var.place.lock().unwrap_or_else(|e| e.into_inner()) = place;
    let arglists = (!arglists.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(arglists) }.to_string_lossy().into());
    *var.arglists.lock().unwrap_or_else(|e| e.into_inner()) = arglists;
    // Interned in its namespace, for resolve, ns-publics and the rest.
    crate::namespace::intern(&var.name, var_value);
    unsafe { crate::value::clorus_retain(var_value) };
    var_value
}

/// The var's value: this thread's binding of it, else its root; owned,
/// null when unbound.
///
/// # Safety
///
/// `var_ptr` points to a live var: one that a var value still holds.
#[no_mangle]
pub unsafe extern "C" fn clorus_var_get(var_ptr: *mut Var) -> *mut Value {
    if var_ptr.is_null() {
        return std::ptr::null_mut();
    }

    let var = unsafe { &*var_ptr };
    if var.bindings.load(Ordering::Acquire) > 0 {
        let key = var_ptr as usize;
        let thread_bound = DYNAMIC_BINDINGS.with(|map_cell| {
            let map = map_cell.borrow();
            map.get(&key).and_then(|stack| stack.last().copied())
        });
        if let Some(v) = thread_bound {
            if !v.is_null() {
                unsafe { crate::value::clorus_retain(v) };
            }
            return v;
        }
    }
    var.root_owned()
}

/// `f` of the root of the var `var` holds (a var value, borrowed), or of
/// null when `var` is not a var: borrowed for the call when the root is
/// never freed (a record's prototype), else retained around it. Not its
/// thread binding: for what compiled code refers to as Clojure's refers to
/// a class.
///
/// # Safety
///
/// `var` is a live value: see the [calling convention](crate#calling-convention).
pub(crate) unsafe fn with_root<T>(var: *mut Value, f: impl FnOnce(*mut Value) -> T) -> T {
    if var.is_null() || unsafe { crate::value::tag_of(var) } != ValueTag::Var {
        return f(std::ptr::null_mut());
    }
    let var = unsafe { &*(*var).as_var() };
    let root = var.root.peek();
    if crate::value::never_freed(root) {
        return f(root);
    }
    let root = var.root_owned();
    let result = f(root);
    unsafe { crate::value::clorus_release(root) };
    result
}

/// Set Var's root value (alter-var-root)
/// Args: var (Var*), new_value (Value*)
/// Returns: new_value (Value*)
///
/// # Safety
///
/// `new_value` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention). `var_ptr` points to a live var: one that a var
/// value still holds.
#[no_mangle]
pub unsafe extern "C" fn clorus_var_set(var_ptr: *mut Var, new_value: *mut Value) -> *mut Value {
    if var_ptr.is_null() {
        return std::ptr::null_mut();
    }

    let key = var_ptr as usize;
    let mut updated_thread_binding = false;
    let bound = unsafe { (*var_ptr).bindings.load(Ordering::Acquire) > 0 };
    DYNAMIC_BINDINGS.with(|map_cell| {
        if !bound {
            return;
        }
        let mut map = map_cell.borrow_mut();
        if let Some(stack) = map.get_mut(&key) {
            if let Some(slot) = stack.last_mut() {
                if !new_value.is_null() {
                    unsafe { crate::value::clorus_retain(new_value) };
                }
                if !(*slot).is_null() {
                    unsafe { crate::value::clorus_release(*slot) };
                }
                *slot = new_value;
                updated_thread_binding = true;
            }
        }
    });

    if !updated_thread_binding {
        unsafe {
            let var = &*var_ptr;
            var.set_root(new_value);
        }
    }

    new_value
}

/// Push a thread-local dynamic binding for this var.
///
/// # Safety
///
/// `new_value` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention). `var_ptr` points to a live var: one that a var
/// value still holds.
#[no_mangle]
pub unsafe extern "C" fn clorus_var_push_binding(var_ptr: *mut Var, new_value: *mut Value) {
    if var_ptr.is_null() {
        return;
    }

    let value_to_bind = if new_value.is_null() {
        Value::nil()
    } else {
        new_value
    };

    if !value_to_bind.is_null() {
        unsafe { crate::value::clorus_retain(value_to_bind) };
    }

    let key = var_ptr as usize;
    DYNAMIC_BINDINGS.with(|map_cell| {
        let mut map = map_cell.borrow_mut();
        map.entry(key).or_default().push(value_to_bind);
    });
    unsafe { (*var_ptr).bindings.fetch_add(1, Ordering::AcqRel) };
}

/// Pop a thread-local dynamic binding for this var.
///
/// # Safety
///
/// `var_ptr` points to a live var: one that a var value still holds.
#[no_mangle]
pub unsafe extern "C" fn clorus_var_pop_binding(var_ptr: *mut Var) {
    if var_ptr.is_null() {
        return;
    }

    let key = var_ptr as usize;
    let mut popped: *mut Value = std::ptr::null_mut();
    DYNAMIC_BINDINGS.with(|map_cell| {
        let mut map = map_cell.borrow_mut();
        let mut should_remove = false;
        if let Some(stack) = map.get_mut(&key) {
            popped = stack.pop().unwrap_or(std::ptr::null_mut());
            should_remove = stack.is_empty();
        }
        if should_remove {
            map.remove(&key);
        }
    });

    if !popped.is_null() {
        unsafe { (*var_ptr).bindings.fetch_sub(1, Ordering::AcqRel) };
        unsafe { crate::value::clorus_release(popped) };
    }
}

/// Set metadata on a Var
/// Args: var (Var*), key (String*), value (Value*)
/// Returns: void
///
/// # Safety
///
/// `key_ptr` and `value` are live values (`key_ptr` may be null), borrowed: see the
/// [calling convention](crate#calling-convention). `var_ptr` points to a live var: one that
/// a var value still holds.
#[no_mangle]
pub unsafe extern "C" fn clorus_var_set_meta(
    var_ptr: *mut Var,
    key_ptr: *mut Value,
    value: *mut Value,
) {
    if var_ptr.is_null() || key_ptr.is_null() {
        return;
    }

    let var = unsafe { &*var_ptr };

    // Extract key from Value
    let key = if unsafe { crate::value::tag_of(key_ptr) } == ValueTag::String {
        (unsafe { (*key_ptr).as_string() }).to_string()
    } else {
        return; // Invalid key
    };

    var.set_meta(key, value);
}

/// Get all metadata from a Var as a Clorus map.
/// Keys are returned as keywords (e.g. "doc" -> :doc).
///
/// # Safety
///
/// `var_ptr` points to a live var: one that a var value still holds.
#[no_mangle]
pub unsafe extern "C" fn clorus_var_meta(var_ptr: *mut Var) -> *mut Value {
    if var_ptr.is_null() {
        return Value::nil();
    }

    let var = unsafe { &*var_ptr };
    let map_empty_fn = crate::map::clorus_map_empty;
    let map_assoc_fn = crate::map::clorus_map_assoc;

    let mut out = map_empty_fn();

    // Every var carries :name in its metadata unconditionally, exactly
    // like real Clojure (`(:name (meta #'x))` always works, whether or
    // not `x` was ever declared with explicit metadata) -- the var's
    // own `name` field is authoritative, so this can't drift out of
    // sync the way a separately-tracked :name meta entry could.
    // A var is named namespace/name: :name is the symbol `name`, :ns
    // the namespace's name (Clojure's is the namespace itself).
    let (namespace, name) = match var.name.rsplit_once('/') {
        Some((namespace, name)) if !namespace.is_empty() && !name.is_empty() => (Some(namespace), name),
        _ => (None, var.name.as_str()),
    };
    // A var with no name (with-local-vars') has no :name.
    let mut entries = if name.is_empty() { vec![] } else { vec![("name", Value::symbol(name))] };
    if let Some(namespace) = namespace {
        entries.push(("ns", Value::symbol(namespace)));
    }
    if let Some(place) = var.place.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        entries.push(("line", Value::long(place.line)));
        entries.push(("column", Value::long(place.column)));
        entries.push(("file", Value::string(&place.file)));
    }
    if let Some(text) = var.arglists.lock().unwrap_or_else(|e| e.into_inner()).as_deref() {
        let source = Value::string(text);
        let nil = Value::nil();
        let arglists = unsafe { crate::read::clorus_read_string(nil, source) };
        unsafe { crate::value::clorus_release(source) };
        unsafe { crate::value::clorus_release(nil) };
        entries.push(("arglists", arglists));
    }
    for (key, value) in entries {
        let key = Value::keyword(key);
        out = unsafe { map_assoc_fn(out, key, value) };
        unsafe { crate::value::clorus_release(key) };
        unsafe { crate::value::clorus_release(value) };
    }

    if let Ok(meta) = var.metadata.lock() {
        for (k, v) in meta.iter() {
            let key_val = Value::keyword(k);
            out = unsafe { map_assoc_fn(out, key_val, *v) };
            unsafe { crate::value::clorus_release(key_val) };
        }
    }

    out
}

/// `(meta x)`: the metadata of a var, a namespace or any value that has
/// some, owned; nil for none.
///
/// # Safety
///
/// `value_ptr` is a live value (`value_ptr` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_meta(value_ptr: *mut Value) -> *mut Value {
    if value_ptr.is_null() {
        return Value::nil();
    }

    if unsafe { crate::value::tag_of(value_ptr) } == ValueTag::Var {
        let var_ptr = unsafe { (*value_ptr).as_var() };
        return unsafe { clorus_var_meta(var_ptr) };
    }
    if let Some(namespace) = unsafe { crate::namespace::namespace_of(value_ptr) } {
        return namespace.meta();
    }
    unsafe { crate::value::clorus_value_meta(value_ptr) }
}

/// `(reset-meta! reference m)`: sets the metadata of an atom, ref, agent,
/// var or namespace in place, as Clojure's IReference. Returns `m`; borrows both.
///
/// # Safety
///
/// `reference` and `meta_map` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_reset_meta(reference: *mut Value, meta_map: *mut Value) -> *mut Value {
    let valid_meta = meta_map.is_null()
        || unsafe { crate::value::tag_of(meta_map) } == ValueTag::Nil
        || unsafe { crate::value::tag_of(meta_map) } == ValueTag::HashMap;
    if !valid_meta {
        return crate::value::metadata_type_error("reset-meta!", meta_map);
    }
    match (!reference.is_null()).then(|| unsafe { crate::value::tag_of(reference) }) {
        Some(ValueTag::Var) => {
            let var_ptr = unsafe { (*reference).as_var() };
            if !var_ptr.is_null() {
                (unsafe { &*var_ptr }).reset_meta(meta_map);
            }
        }
        Some(ValueTag::Atom | ValueTag::Ref | ValueTag::Agent) => {
            crate::value::value_meta_set(reference, meta_map)
        }
        Some(ValueTag::Namespace) => {
            if let Some(namespace) = unsafe { crate::namespace::namespace_of(reference) } {
                namespace.reset_meta(meta_map);
            }
        }
        _ => return crate::error::cast(reference, "clojure.lang.IReference"),
    }
    if meta_map.is_null() {
        return Value::nil();
    }
    unsafe { crate::value::clorus_retain(meta_map) };
    meta_map
}

/// Attach metadata to a value.
/// Currently metadata is applied only for Var values.
///
/// # Safety
///
/// `value_ptr` and `meta_map` are live values (`value_ptr` may be null), borrowed: see the
/// [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_with_meta(value_ptr: *mut Value, meta_map: *mut Value) -> *mut Value {
    if value_ptr.is_null() {
        return std::ptr::null_mut();
    }

    let valid_meta = meta_map.is_null()
        || unsafe { crate::value::tag_of(meta_map) } == ValueTag::Nil
        || unsafe { crate::value::tag_of(meta_map) } == ValueTag::HashMap;
    if !valid_meta {
        return crate::value::metadata_type_error("with-meta", meta_map);
    }

    if unsafe { crate::value::tag_of(value_ptr) } == ValueTag::Var {
        let var_ptr = unsafe { (*value_ptr).as_var() };
        if !var_ptr.is_null() {
            (unsafe { &*var_ptr }).replace_meta_from_map(meta_map);
        }
        unsafe { crate::value::clorus_retain(value_ptr) };
        return value_ptr;
    }

    unsafe { crate::value::clorus_value_with_meta(value_ptr, meta_map) }
}

/// Free the var a var value held, as that value is freed.
///
/// # Safety
///
/// `var_ptr` is null or a var no value holds any longer; it is freed here.
pub(crate) unsafe fn free_var(var_ptr: *mut Var) {
    if !var_ptr.is_null() {
        drop(unsafe { Box::from_raw(var_ptr) });
    }
}

/// Wrap a Var* in a Value*
/// Args: var (Var*)
/// Returns: Value*
///
/// # Safety
///
/// `var_ptr` points to a live var: one that a var value still holds.
#[no_mangle]
pub unsafe extern "C" fn clorus_value_from_var(var_ptr: *mut Var) -> *mut Value {
    Value::from_var(var_ptr)
}

/// Extract Var* from a Value*
/// Args: value (Value*)
/// Returns: Var*
///
/// # Safety
///
/// `value_ptr` is a live value (`value_ptr` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_value_as_var(value_ptr: *mut Value) -> *mut Var {
    unsafe {
        if value_ptr.is_null() {
            return std::ptr::null_mut();
        }
        (*value_ptr).as_var()
    }
}

/// Auto-deref helper for symbol reads.
/// If `value_ptr` is a Var, returns its root value; otherwise returns `value_ptr`.
/// The returned value is retained for caller ownership.
///
/// # Safety
///
/// `value_ptr` is a live value (`value_ptr` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_deref_var_value(value_ptr: *mut Value) -> *mut Value {
    if value_ptr.is_null() {
        return std::ptr::null_mut();
    }

    // Defensive guard against invalid pointers crossing FFI/JIT boundaries.
    // We frequently observe tiny sentinel-like addresses (e.g. 0x8/0x10) when a
    // bad caller passes non-Value data into this helper; dereferencing those
    // pointers causes process crashes.
    let addr = value_ptr as usize;
    if addr < 4096 || (addr & (std::mem::align_of::<Value>() - 1)) != 0 {
        if var_error_logging_enabled() {
            eprintln!(
                "Attempted to deref invalid value pointer in clorus_deref_var_value: 0x{addr:x}"
            );
        }
        return std::ptr::null_mut();
    }

    
    if unsafe { crate::value::tag_of(value_ptr) } == ValueTag::Var {
        let value = unsafe { clorus_var_get((*value_ptr).as_var()) };
        if value.is_null() {
            unsafe { unbound(value_ptr) }
        } else {
            value
        }
    } else {
        unsafe { crate::value::clorus_retain(value_ptr) };
        value_ptr
    }
}

/// What an unbound var's value reads as, as Clojure's `Var$Unbound`:
/// an object naming the var, which throws when called.
struct Unbound {
    var: String,
}

impl crate::host::HostObject for Unbound {
    fn class(&self) -> &'static str {
        "Var$Unbound"
    }

    unsafe fn method(&self, _this: *mut Value, _name: &str, _args: &[*mut Value]) -> Option<*mut Value> {
        None
    }

    unsafe fn invoke(&self, _args: &[*mut Value]) -> Option<*mut Value> {
        Some(crate::error::raise(
            crate::error::Kind::IllegalState,
            &format!("Attempting to call unbound fn: #'{}", self.var),
        ))
    }

    fn text(&self) -> Option<String> {
        Some(format!("Unbound: #'{}", self.var))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The value an unbound var `var` (a var value) reads as.
unsafe fn unbound(var: *mut Value) -> *mut Value {
    crate::host::host_value(Unbound { var: unsafe { (*(*var).as_var()).name.clone() } })
}

/// The Var a var value is, borrowed.
unsafe fn var_of<'a>(val: *mut Value) -> Option<&'a Var> {
    if val.is_null() || unsafe { crate::value::tag_of(val) } != ValueTag::Var {
        return None;
    }
    let var = unsafe { clorus_value_as_var(val) };
    (!var.is_null()).then(|| unsafe { &*var })
}

/// `(.getRawRoot v)`: the var's root value, whatever this thread binds it
/// to. Borrows `v`; the result is owned.
///
/// # Safety
///
/// `v` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_var_root(v: *mut Value) -> *mut Value {
    unsafe {
        match var_of(v) {
            Some(var) => {
                let root = var.root_owned();
                if root.is_null() { Value::nil() } else { root }
            }
            None => crate::protocols::cast_error(v, "clojure.lang.Var"),
        }
    }
}

/// `(.bindRoot v x)`: make `x` the var's root. Borrows both; returns nil.
///
/// # Safety
///
/// `v` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_var_bind_root(v: *mut Value, x: *mut Value) -> *mut Value {
    unsafe {
        match var_of(v) {
            Some(var) => match var.change_root(v, x) {
                Ok(()) => Value::nil(),
                Err(exception) => exception,
            },
            None => crate::protocols::cast_error(v, "clojure.lang.Var"),
        }
    }
}

/// `(alter-var-root v f)`, `f` already given its other arguments: the
/// root becomes `(f root)`, one alteration at a time. Returns the new root
/// (owned), or `f`'s exception. Borrows its arguments.
///
/// # Safety
///
/// `v` and `f` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_alter_var_root(v: *mut Value, f: *mut Value) -> *mut Value {
    let Some(var) = (unsafe { var_of(v) }) else {
        return crate::protocols::cast_error(v, "clojure.lang.Var");
    };
    let _one_at_a_time = var.altering.lock().unwrap_or_else(|e| e.into_inner());
    let root = var.root_owned();
    let root = if root.is_null() { Value::nil() } else { root };
    let args = [root];
    let new_root = unsafe { crate::function::clorus_function_call(f, args.as_ptr(), 1) };
    unsafe { crate::value::clorus_release(root) };
    if !new_root.is_null() && unsafe { crate::value::tag_of(new_root) } == ValueTag::Exception {
        return new_root;
    }
    if let Err(exception) = unsafe { var.change_root(v, new_root) } {
        unsafe { crate::value::clorus_release(new_root) };
        return exception;
    }
    new_root
}

/// Registers `flag`, a global of compiled code, as the test its direct
/// calls of the var `v` make (see `Var::direct`); set at once if `v` is
/// dynamic, whose calls always go through it. Borrows `v`.
///
/// # Safety
///
/// `v` is a live value, borrowed: see the [calling convention](crate#calling-convention).
/// `flag` points to a global of compiled code, which lives as long as the program.
#[no_mangle]
pub unsafe extern "C" fn clorus_var_track_direct(v: *mut Value, flag: *mut *mut Value) {
    unsafe {
        if let Some(var) = var_of(v) {
            var.direct.store(flag, Ordering::Release);
            if var.is_dynamic() {
                var.call_through_var();
            }
        }
    }
}


// ========================================
// Thread bindings and vars, for clojure.core
// ========================================

/// The var `v` is (a Var value, borrowed), or the cast error to raise.
unsafe fn var_arg(v: *mut Value) -> Result<*mut Var, *mut Value> {
    match unsafe { var_of(v) } {
        Some(var) => Ok(var as *const Var as *mut Var),
        None => Err(crate::protocols::cast_error(v, "clojure.lang.Var")),
    }
}

/// A var's name without its namespace, as Clojure's errors give it.
fn short_name(var: &Var) -> &str {
    var.name.rsplit_once('/').map_or(var.name.as_str(), |(_, name)| name)
}

/// `(push-thread-bindings bindings)`: bind each var of the map `bindings`
/// to the value it maps to, on this thread, as one frame. Each must be
/// dynamic. Borrows `bindings`; returns nil.
///
/// # Safety
///
/// `bindings` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_push_thread_bindings(bindings: *mut Value) -> *mut Value {
    let mut pairs = Vec::new();
    if !bindings.is_null() && unsafe { crate::value::tag_of(bindings) } == ValueTag::HashMap {
        let map = unsafe { (*bindings).as_ptr() } as *mut crate::map::ClorusHashMap;
        for (key, value) in unsafe { (*map).entries_iter() } {
            let var = match unsafe { var_arg(key) } {
                Ok(var) => var,
                Err(error) => return error,
            };
            if !unsafe { (*var).is_dynamic() } {
                return crate::error::raise(
                    crate::error::Kind::IllegalState,
                    &unsafe { format!("Can't dynamically bind non-dynamic var: {}", (*var).name) },
                );
            }
            pairs.push((var, value));
        }
    } else if !bindings.is_null() && unsafe { crate::value::tag_of(bindings) } != ValueTag::Nil {
        return crate::protocols::cast_error(bindings, "java.util.Map");
    }
    let frame = pairs
        .into_iter()
        .map(|(var, value)| {
            unsafe { clorus_var_push_binding(var, value) };
            var as usize
        })
        .collect();
    FRAMES.with(|frames| frames.borrow_mut().push(frame));
    Value::nil()
}

/// `(pop-thread-bindings)`: undo the innermost `push-thread-bindings` on
/// this thread. Returns nil.
#[no_mangle]
pub extern "C" fn clorus_pop_thread_bindings() -> *mut Value {
    match FRAMES.with(|frames| frames.borrow_mut().pop()) {
        Some(frame) => {
            for var in frame.into_iter().rev() {
                unsafe { clorus_var_pop_binding(var as *mut Var) };
            }
            Value::nil()
        }
        None => crate::error::raise(crate::error::Kind::IllegalState, "Pop without matching push"),
    }
}

/// `(get-thread-bindings)`: a map of each var this thread binds to the
/// value it binds it to.
#[no_mangle]
pub extern "C" fn clorus_get_thread_bindings() -> *mut Value {
    let bound: Vec<(usize, *mut Value)> = DYNAMIC_BINDINGS.with(|map| {
        map.borrow().iter().filter_map(|(var, stack)| stack.last().map(|value| (*var, *value))).collect()
    });
    let mut map = crate::map::clorus_map_empty();
    for (var, value) in bound {
        let key = unsafe { (*(var as *mut Var)).value() };
        if key.is_null() {
            continue;
        }
        let next = unsafe { crate::map::clorus_map_assoc(map, key, value) };
        unsafe { crate::value::clorus_release(map) };
        map = next;
    }
    map
}

/// `(bound? v)`: whether the var has a root or this thread binds it.
///
/// # Safety
///
/// `v` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_var_bound(v: *mut Value) -> *mut Value {
    unsafe {
        match var_arg(v) {
            Ok(var) => {
                let has_root = !(*var).root.peek().is_null();
                Value::boolean(has_root || Var::thread_bound(var))
            }
            Err(error) => error,
        }
    }
}

/// `(thread-bound? v)`: whether this thread binds the var.
///
/// # Safety
///
/// `v` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_var_thread_bound(v: *mut Value) -> *mut Value {
    unsafe {
        match var_arg(v) {
            Ok(var) => Value::boolean(Var::thread_bound(var)),
            Err(error) => error,
        }
    }
}

/// `(var-set v x)`: make `x` this thread's binding of the var, which this
/// thread must bind. Borrows both; returns `x` (owned).
///
/// # Safety
///
/// `v` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_var_set_bound(v: *mut Value, x: *mut Value) -> *mut Value {
    let var = match unsafe { var_arg(v) } {
        Ok(var) => var,
        Err(error) => return error,
    };
    if !Var::thread_bound(var) {
        return crate::error::raise(
            crate::error::Kind::IllegalState,
            &unsafe { format!("Can't change/establish root binding of: {} with set", short_name(&*var)) },
        );
    }
    unsafe { clorus_var_set(var, x) };
    unsafe { crate::value::clorus_retain(x) };
    x
}

/// A new var with no name and no root, dynamic: what `with-local-vars`
/// binds.
#[no_mangle]
pub extern "C" fn clorus_local_var() -> *mut Value {
    let var = Var::new(String::new(), std::ptr::null_mut());
    var.dynamic.store(true, Ordering::Release);
    Value::from_var(Box::into_raw(Box::new(var)))
}

/// `(intern ns name)` and `(intern ns name value)`: the var `name` in the
/// namespace `ns` (a namespace, or a symbol naming one that exists), made
/// if there is none; with `has_value` true its root becomes `value`.
/// Borrows the arguments; returns the var (owned).
///
/// # Safety
///
/// `ns`, `name`, `has_value` and `value` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_intern(ns: *mut Value, name: *mut Value, has_value: *mut Value, value: *mut Value) -> *mut Value {
    // core passes the namespace `the-ns` finds.
    let Some(namespace) = (unsafe { crate::namespace::namespace_of(ns) }) else {
        return crate::protocols::cast_error(ns, "clojure.lang.Namespace");
    };
    if name.is_null() || unsafe { crate::value::tag_of(name) } != ValueTag::Symbol {
        return crate::protocols::cast_error(name, "clojure.lang.Symbol");
    }
    let qualified = unsafe { format!("{}/{}", namespace.name, (*name).as_symbol()) };
    let var_value = match crate::namespace::find_var(&qualified) {
        Some(existing) => existing,
        None => {
            let created = Value::from_var(Box::into_raw(Box::new(Var::new(qualified.clone(), std::ptr::null_mut()))));
            crate::namespace::intern(&qualified, created);
            unsafe { crate::value::clorus_release(created) };
            created
        }
    };
    if unsafe { crate::value::clorus_is_truthy(has_value) } != 0 {
        unsafe { (*(*var_value).as_var()).set_root(value) };
    }
    unsafe { crate::value::clorus_retain(var_value) };
    var_value
}

/// Make `value` (borrowed) the root of the `clojure.core` var `name`, when
/// core defines it.
pub fn set_core_root(name: &str, value: *mut Value) {
    if let Some(var) = crate::namespace::find_var(&format!("clojure.core/{name}")) {
        unsafe { (*(*var).as_var()).set_root(value) };
    }
}

/// The value of the `clojure.core` var `name` in this thread (its binding,
/// else its root), owned; nil when there is none.
pub fn core_value(name: &str) -> *mut Value {
    match crate::namespace::find_var(&format!("clojure.core/{name}")) {
        Some(var) => {
            let value = unsafe { clorus_var_get((*var).as_var()) };
            if value.is_null() { Value::nil() } else { value }
        }
        None => Value::nil(),
    }
}

/// The root of the `clojure.core` var `name`, owned; nil when there is none.
pub fn core_root(name: &str) -> *mut Value {
    match crate::namespace::find_var(&format!("clojure.core/{name}")) {
        Some(var) => {
            let root = unsafe { (*(*var).as_var()).root_owned() };
            if root.is_null() { Value::nil() } else { root }
        }
        None => Value::nil(),
    }
}

/// What the REPL keeps of what a form evaluated to (borrowed), as
/// Clojure's: a value becomes `*1`, the last `*1` becomes `*2` and the
/// last `*2` `*3`; an exception becomes `*e`.
///
/// # Safety
///
/// `result` is a live value, borrowed: see the [calling convention](crate#calling-convention).
pub unsafe fn repl_result(result: *mut Value) {
    if unsafe { crate::value::clorus_is_exception(result) } {
        set_core_root("*e", unsafe { (*result).as_exception_payload() });
        return;
    }
    for (to, from) in [("*3", "*2"), ("*2", "*1")] {
        let value = core_root(from);
        set_core_root(to, value);
        unsafe { crate::value::clorus_release(value) };
    }
    let value = if result.is_null() { Value::nil() } else { result };
    set_core_root("*1", value);
}
