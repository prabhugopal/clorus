/// Var (variable) support for dynamic bindings
/// Vars are first-class objects that hold a root value and metadata
use crate::value::{Value, ValueTag};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

thread_local! {
    /// Thread-local dynamic binding stack.
    /// Key is Var pointer address, value is stack of bound values (top = last).
    static DYNAMIC_BINDINGS: RefCell<HashMap<usize, Vec<*mut Value>>> = RefCell::new(HashMap::new());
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
                .inspect(|(_, value)| crate::value::clorus_retain(*value))
                .collect()
        }))
    }

    /// Run `f` with these bindings in effect on this thread.
    pub(crate) fn run<R>(mut self, f: impl FnOnce() -> R) -> R {
        let bound = std::mem::take(&mut self.0);
        for (var, value) in &bound {
            clorus_var_push_binding(*var as *mut Var, *value);
            crate::value::clorus_release(*value);
        }
        let result = f();
        for (var, _) in bound.iter().rev() {
            clorus_var_pop_binding(*var as *mut Var);
        }
        result
    }
}

impl Drop for Bindings {
    fn drop(&mut self) {
        for (_, value) in self.0.drain(..) {
            crate::value::clorus_release(value);
        }
    }
}

/// Var structure
/// Holds a root binding and optional metadata
pub struct Var {
    /// Symbol name (e.g., "*out*")
    pub name: String,

    /// Root value (default binding)
    pub root: Arc<Mutex<*mut Value>>,

    /// Metadata map (e.g., {:dynamic true, :doc "..."})
    pub metadata: Arc<Mutex<HashMap<String, *mut Value>>>,

    /// How many thread bindings of this var are in effect on any thread. A
    /// read looks for this thread's binding only while there are some, as
    /// Clojure's Var checks `threadBound` first.
    bindings: AtomicUsize,

    /// Held while `alter-var-root` computes the new root, so that
    /// concurrent alterations apply one after the other, as Clojure's do.
    altering: Mutex<()>,

    /// The flag compiled code tests before calling this var's function
    /// directly: null while direct calls may bypass the var, set once its
    /// root is replaced or it is dynamic, from then on calls go through
    /// the var and see its current value, as Clojure's do.
    direct: AtomicPtr<*mut Value>,

    /// Where it is defined, as `def` records it: `:line`, `:column` and
    /// `:file` of its metadata, kept as they are and made entries only when
    /// the metadata is asked for.
    place: Mutex<Option<Place>>,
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
    pub fn new(name: String, root: *mut Value) -> Self {
        if !root.is_null() {
            crate::value::clorus_retain(root);
        }
        Var {
            name,
            root: Arc::new(Mutex::new(root)),
            metadata: Arc::new(Mutex::new(HashMap::new())),
            bindings: AtomicUsize::new(0),
            altering: Mutex::new(()),
            direct: AtomicPtr::new(std::ptr::null_mut()),
            place: Mutex::new(None),
        }
    }

    /// Set the root value (alter-var-root)
    pub fn set_root(&self, new_value: *mut Value) {
        let mut root = self.root.lock().unwrap();
        if !new_value.is_null() {
            crate::value::clorus_retain(new_value);
        }
        if !(*root).is_null() {
            crate::value::clorus_release(*root);
            self.call_through_var();
        }
        *root = new_value;
    }

    /// From now on, calls compiled against this var go through it.
    fn call_through_var(&self) {
        let flag = self.direct.load(Ordering::Acquire);
        if !flag.is_null() {
            // Any non-null value; compiled code only tests for null.
            unsafe { (*(flag as *const AtomicPtr<Value>)).store(flag as *mut Value, Ordering::Release) };
        }
    }

    /// The root value, retained under the lock that replacing it takes,
    /// so it cannot be freed between reading and retaining it; null when
    /// unbound.
    pub fn root_owned(&self) -> *mut Value {
        let root = self.root.lock().unwrap_or_else(|e| e.into_inner());
        if !(*root).is_null() {
            crate::value::clorus_retain(*root);
        }
        *root
    }

    /// Check if this var is dynamic (has :dynamic metadata)
    pub fn is_dynamic(&self) -> bool {
        let meta = self.metadata.lock().unwrap();
        meta.contains_key("dynamic")
    }

    /// Get metadata value for a key
    pub fn get_meta(&self, key: &str) -> Option<*mut Value> {
        let meta = self.metadata.lock().unwrap();
        meta.get(key).copied()
    }

    /// Set metadata value for a key
    pub fn set_meta(&self, key: String, value: *mut Value) {
        let mut meta = self.metadata.lock().unwrap();
        if !value.is_null() {
            crate::value::clorus_retain(value);
        }
        if let Some(old) = meta.insert(key, value) {
            if !old.is_null() {
                crate::value::clorus_release(old);
            }
        }
    }

    /// Replace all metadata with entries from `meta_map`.
    /// `meta_map` must be a Clorus HashMap value.
    pub fn replace_meta_from_map(&self, meta_map: *mut Value) {
        unsafe {
            // Metadata contract: only map or nil is valid.
            // Invalid metadata values keep existing metadata unchanged.
            let is_nil = meta_map.is_null() || (*meta_map).tag() == ValueTag::Nil;
            let is_map = !meta_map.is_null() && (*meta_map).tag() == ValueTag::HashMap;
            if !is_nil && !is_map {
                return;
            }

            // Clear old metadata and release old values.
            let mut meta = self.metadata.lock().unwrap();
            for v in meta.values() {
                if !(*v).is_null() {
                    crate::value::clorus_release(*v);
                }
            }
            meta.clear();

            if is_nil {
                return;
            }

            let map_ptr = (*meta_map).as_ptr() as *mut crate::map::ClorusHashMap;
            for (k, v) in (*map_ptr).entries_iter() {
                let key_str = if k.is_null() {
                    None
                } else {
                    match (*k).tag() {
                        ValueTag::Keyword => Some((*k).as_keyword().to_string()),
                        ValueTag::String => Some((*k).as_string().to_string()),
                        _ => None,
                    }
                };

                if let Some(key) = key_str {
                    if !v.is_null() {
                        crate::value::clorus_retain(v);
                    }
                    meta.insert(key, v);
                }
            }
        }
    }
}

impl Drop for Var {
    fn drop(&mut self) {

        if let Ok(root) = self.root.lock() {
            if !(*root).is_null() {
                crate::value::clorus_release(*root);
            }
        }

        if let Ok(meta) = self.metadata.lock() {
            for v in meta.values() {
                if !(*v).is_null() {
                    crate::value::clorus_release(*v);
                }
            }
        }
    }
}

/// FFI functions for Var operations

/// Create a new Var
/// Args: name (String*), root_value (Value*)
/// Returns: Var* (as opaque pointer)
#[no_mangle]
pub extern "C" fn clorus_var_new(name_ptr: *mut Value, root_value: *mut Value) -> *mut Var {
    unsafe {
        if name_ptr.is_null() {
            return std::ptr::null_mut();
        }

        // Extract name from Value
        let name = if (*name_ptr).tag() == ValueTag::String {
            (*name_ptr).as_string().to_string()
        } else {
            "unnamed".to_string()
        };

        let var = Var::new(name, root_value);
        Box::into_raw(Box::new(var))
    }
}

/// `def`: the var `name` (namespace-qualified, a C string) in the global
/// `slot`, with root `value` and metadata `meta` (a map, or nil for none).
/// A var already in the slot is the same var, its root and metadata
/// replaced, as Clojure's def does on redefinition. Borrows `value` and
/// `meta`; returns the var (owned), what `def` evaluates to.
///
/// `line`, `column` and `file` (null, or a C string) are where it is
/// defined, for its metadata; a line of 0 is no place.
#[no_mangle]
pub extern "C" fn clorus_define_var(
    slot: *mut *mut Value,
    name: *const std::os::raw::c_char,
    value: *mut Value,
    meta: *mut Value,
    line: i64,
    column: i64,
    file: *const std::os::raw::c_char,
) -> *mut Value {
    unsafe {
        let existing = *slot;
        let var_value = if !existing.is_null() && (*existing).tag() == ValueTag::Var {
            existing
        } else {
            let name = std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned();
            let var_value = Value::from_var(Box::into_raw(Box::new(Var::new(name, std::ptr::null_mut()))));
            if !existing.is_null() {
                crate::value::clorus_release(existing);
            }
            *slot = var_value;
            var_value
        };
        let var = &*(*var_value).as_var();
        var.set_root(value);
        var.replace_meta_from_map(meta);
        let place = (line > 0 && !file.is_null()).then(|| Place {
            line,
            column,
            file: interned_file(&std::ffi::CStr::from_ptr(file).to_string_lossy()),
        });
        *var.place.lock().unwrap_or_else(|e| e.into_inner()) = place;
        // Interned in its namespace, for resolve, ns-publics and the rest.
        crate::namespace::intern(&var.name, var_value);
        crate::value::clorus_retain(var_value);
        var_value
    }
}

/// The var's value: this thread's binding of it, else its root; owned,
/// null when unbound.
#[no_mangle]
pub extern "C" fn clorus_var_get(var_ptr: *mut Var) -> *mut Value {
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
                crate::value::clorus_retain(v);
            }
            return v;
        }
    }
    var.root_owned()
}

/// Set Var's root value (alter-var-root)
/// Args: var (Var*), new_value (Value*)
/// Returns: new_value (Value*)
#[no_mangle]
pub extern "C" fn clorus_var_set(var_ptr: *mut Var, new_value: *mut Value) -> *mut Value {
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
                    crate::value::clorus_retain(new_value);
                }
                if !(*slot).is_null() {
                    crate::value::clorus_release(*slot);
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
#[no_mangle]
pub extern "C" fn clorus_var_push_binding(var_ptr: *mut Var, new_value: *mut Value) {
    if var_ptr.is_null() {
        return;
    }

    let value_to_bind = if new_value.is_null() {
        Value::nil()
    } else {
        new_value
    };

    if !value_to_bind.is_null() {
        crate::value::clorus_retain(value_to_bind);
    }

    let key = var_ptr as usize;
    DYNAMIC_BINDINGS.with(|map_cell| {
        let mut map = map_cell.borrow_mut();
        map.entry(key).or_default().push(value_to_bind);
    });
    unsafe { (*var_ptr).bindings.fetch_add(1, Ordering::AcqRel) };
}

/// Pop a thread-local dynamic binding for this var.
#[no_mangle]
pub extern "C" fn clorus_var_pop_binding(var_ptr: *mut Var) {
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
        crate::value::clorus_release(popped);
    }
}

/// Check if Var is dynamic
/// Args: var (Var*)
/// Returns: bool (1 = dynamic, 0 = not dynamic)
#[no_mangle]
pub extern "C" fn clorus_var_is_dynamic(var_ptr: *mut Var) -> bool {
    unsafe {
        if var_ptr.is_null() {
            return false;
        }
        let var = &*var_ptr;
        var.is_dynamic()
    }
}

/// Set metadata on a Var
/// Args: var (Var*), key (String*), value (Value*)
/// Returns: void
#[no_mangle]
pub extern "C" fn clorus_var_set_meta(
    var_ptr: *mut Var,
    key_ptr: *mut Value,
    value: *mut Value,
) {
    unsafe {
        if var_ptr.is_null() || key_ptr.is_null() {
            return;
        }

        let var = &*var_ptr;

        // Extract key from Value
        let key = if (*key_ptr).tag() == ValueTag::String {
            (*key_ptr).as_string().to_string()
        } else {
            return; // Invalid key
        };

        var.set_meta(key, value);
    }
}

/// Get all metadata from a Var as a Clorus map.
/// Keys are returned as keywords (e.g. "doc" -> :doc).
#[no_mangle]
pub extern "C" fn clorus_var_meta(var_ptr: *mut Var) -> *mut Value {
    unsafe {
        if var_ptr.is_null() {
            return Value::nil();
        }

        let var = &*var_ptr;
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
        let mut entries = vec![("name", Value::symbol(name))];
        if let Some(namespace) = namespace {
            entries.push(("ns", Value::symbol(namespace)));
        }
        if let Some(place) = var.place.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            entries.push(("line", Value::long(place.line)));
            entries.push(("column", Value::long(place.column)));
            entries.push(("file", Value::string(&place.file)));
        }
        for (key, value) in entries {
            let key = Value::keyword(key);
            out = map_assoc_fn(out, key, value);
            crate::value::clorus_release(key);
            crate::value::clorus_release(value);
        }

        if let Ok(meta) = var.metadata.lock() {
            for (k, v) in meta.iter() {
                let key_val = Value::keyword(k);
                out = map_assoc_fn(out, key_val, *v);
                crate::value::clorus_release(key_val);
            }
        }

        out
    }
}

/// Generic metadata lookup.
/// Currently only Var metadata is supported.
#[no_mangle]
pub extern "C" fn clorus_meta(value_ptr: *mut Value) -> *mut Value {
    unsafe {
        if value_ptr.is_null() {
            return Value::nil();
        }

        if (*value_ptr).tag() == ValueTag::Var {
            let var_ptr = (*value_ptr).as_var();
            return clorus_var_meta(var_ptr);
        }
        crate::value::clorus_value_meta(value_ptr)
    }
}

/// Attach metadata to a value.
/// Currently metadata is applied only for Var values.
#[no_mangle]
pub extern "C" fn clorus_with_meta(value_ptr: *mut Value, meta_map: *mut Value) -> *mut Value {
    unsafe {
        if value_ptr.is_null() {
            return std::ptr::null_mut();
        }

        let valid_meta = meta_map.is_null()
            || (*meta_map).tag() == ValueTag::Nil
            || (*meta_map).tag() == ValueTag::HashMap;
        if !valid_meta {
            return crate::value::metadata_type_error("with-meta", meta_map);
        }

        if (*value_ptr).tag() == ValueTag::Var {
            let var_ptr = (*value_ptr).as_var();
            if !var_ptr.is_null() {
                (&*var_ptr).replace_meta_from_map(meta_map);
            }
            crate::value::clorus_retain(value_ptr);
            return value_ptr;
        }

        crate::value::clorus_value_with_meta(value_ptr, meta_map)
    }
}

/// Get Var's name as a String Value
/// Args: var (Var*)
/// Returns: String Value*
#[no_mangle]
pub extern "C" fn clorus_var_name(var_ptr: *mut Var) -> *mut Value {
    unsafe {
        if var_ptr.is_null() {
            return std::ptr::null_mut();
        }
        let var = &*var_ptr;

        // Create a new String Value from the name
        Value::string(&var.name)
    }
}

/// Free a Var
/// Args: var (Var*)
/// Returns: void
#[no_mangle]
pub extern "C" fn clorus_var_free(var_ptr: *mut Var) {
    unsafe {
        if !var_ptr.is_null() {
            let _ = Box::from_raw(var_ptr);
        }
    }
}

/// Wrap a Var* in a Value*
/// Args: var (Var*)
/// Returns: Value*
#[no_mangle]
pub extern "C" fn clorus_value_from_var(var_ptr: *mut Var) -> *mut Value {
    Value::from_var(var_ptr)
}

/// Extract Var* from a Value*
/// Args: value (Value*)
/// Returns: Var*
#[no_mangle]
pub extern "C" fn clorus_value_as_var(value_ptr: *mut Value) -> *mut Var {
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
#[no_mangle]
pub extern "C" fn clorus_deref_var_value(value_ptr: *mut Value) -> *mut Value {
    unsafe {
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

        let out = if (*value_ptr).tag() == ValueTag::Var {
            clorus_var_get((*value_ptr).as_var())
        } else {
            crate::value::clorus_retain(value_ptr);
            value_ptr
        };
        out
    }
}

/// The Var a var value is, borrowed.
unsafe fn var_of<'a>(val: *mut Value) -> Option<&'a Var> {
    if val.is_null() || (*val).tag() != ValueTag::Var {
        return None;
    }
    let var = clorus_value_as_var(val);
    (!var.is_null()).then(|| &*var)
}

/// `(.getRawRoot v)`: the var's root value, whatever this thread binds it
/// to. Borrows `v`; the result is owned.
#[no_mangle]
pub extern "C" fn clorus_var_root(v: *mut Value) -> *mut Value {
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
#[no_mangle]
pub extern "C" fn clorus_var_bind_root(v: *mut Value, x: *mut Value) -> *mut Value {
    unsafe {
        match var_of(v) {
            Some(var) => {
                var.set_root(x);
                Value::nil()
            }
            None => crate::protocols::cast_error(v, "clojure.lang.Var"),
        }
    }
}

/// `(alter-var-root v f)`, `f` already given its other arguments: the
/// root becomes `(f root)`, one alteration at a time. Returns the new root
/// (owned), or `f`'s exception. Borrows its arguments.
#[no_mangle]
pub extern "C" fn clorus_alter_var_root(v: *mut Value, f: *mut Value) -> *mut Value {
    unsafe {
        let Some(var) = var_of(v) else {
            return crate::protocols::cast_error(v, "clojure.lang.Var");
        };
        let _one_at_a_time = var.altering.lock().unwrap_or_else(|e| e.into_inner());
        let root = var.root_owned();
        let root = if root.is_null() { Value::nil() } else { root };
        let args = [root];
        let new_root = crate::function::clorus_function_call(f, args.as_ptr(), 1);
        crate::value::clorus_release(root);
        if !new_root.is_null() && (*new_root).tag() == ValueTag::Exception {
            return new_root;
        }
        var.set_root(new_root);
        new_root
    }
}

/// Registers `flag`, a global of compiled code, as the test its direct
/// calls of the var `v` make (see `Var::direct`); set at once if `v` is
/// dynamic, whose calls always go through it. Borrows `v`.
#[no_mangle]
pub extern "C" fn clorus_var_track_direct(v: *mut Value, flag: *mut *mut Value) {
    unsafe {
        if let Some(var) = var_of(v) {
            var.direct.store(flag, Ordering::Release);
            if var.is_dynamic() {
                var.call_through_var();
            }
        }
    }
}
