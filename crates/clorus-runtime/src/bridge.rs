//! The runtime's side of the Rust bridge (see `clorus-interop`): the table
//! of functions a bridge library converts values through, and the host
//! object a Rust handle is.
//!
//! The table is the only way a bridge library reaches the runtime. It is
//! versioned ([`clorus_interop::ABI_VERSION`]), so a library built for
//! another runtime is refused when it loads rather than misreading values.
//! A handle is a host object ([`crate::host`]), so printing, `=`, `hash`,
//! `compare` and `class` treat it as they treat any object with a class:
//! its Rust type's `Display`, `PartialEq`, `Hash` and `PartialOrd`, where
//! the type has them.

use crate::host::HostObject;
use crate::value::{clorus_release, clorus_retain, tag_of, Value, ValueTag};
use crate::interfaces::{Counted, ILookup, Raises, Seqable, ValueType};
use clorus_interop::{clojure, Api, EntryFn, HandleClass, ItemFn, Kind, MethodFn, RawValue, WriteFn, ABI_VERSION};
use std::collections::HashMap;
use std::any::Any;
use std::cmp::Ordering;
use std::ffi::c_void;

fn raw(val: *mut Value) -> RawValue {
    RawValue(val as *mut c_void)
}

fn val(raw: RawValue) -> *mut Value {
    raw.0 as *mut Value
}

unsafe fn text<'a>(ptr: *const u8, len: usize) -> &'a str {
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr, len)) }
}

unsafe fn taken(items: *const RawValue, len: usize) -> Vec<*mut Value> {
    if len == 0 {
        return Vec::new();
    }
    (unsafe { std::slice::from_raw_parts(items, len) }).iter().map(|r| val(*r)).collect()
}

unsafe extern "C" fn nil() -> RawValue {
    raw(Value::nil())
}

unsafe extern "C" fn retain(v: RawValue) {
    unsafe { clorus_retain(val(v)) }
}

unsafe extern "C" fn release(v: RawValue) {
    unsafe { clorus_release(val(v)) }
}

unsafe extern "C" fn kind(v: RawValue) -> u32 {
    let v = val(v);
    if v.is_null() {
        return Kind::Nil as u32;
    }
    let kind = match unsafe { tag_of(v) } {
        ValueTag::Nil => Kind::Nil,
        ValueTag::Bool => Kind::Bool,
        ValueTag::Long => Kind::Long,
        ValueTag::Double => Kind::Double,
        ValueTag::String => Kind::String,
        ValueTag::Char => Kind::Char,
        ValueTag::Keyword => Kind::Keyword,
        ValueTag::Symbol => Kind::Symbol,
        ValueTag::Vector => Kind::Vector,
        ValueTag::HashMap | ValueTag::Record => Kind::Map,
        ValueTag::HashSet => Kind::Set,
        ValueTag::Exception => Kind::Exception,
        ValueTag::BigInt | ValueTag::Ratio | ValueTag::Decimal => Kind::OtherNumber,
        ValueTag::Host if unsafe { foreign_of(v) }.is_some() => Kind::Handle,
        ValueTag::Array => Kind::Array,
        tag if tag.is_seq() => Kind::Seq,
        _ => Kind::Other,
    };
    kind as u32
}

unsafe extern "C" fn truthy(v: RawValue) -> bool {
    (unsafe { crate::value::clorus_is_truthy(val(v)) }) != 0
}

unsafe extern "C" fn boolean(b: bool) -> RawValue {
    raw(Value::boolean(b))
}

unsafe extern "C" fn long(n: i64) -> RawValue {
    raw(Value::long(n))
}

unsafe extern "C" fn long_of(v: RawValue, out: *mut i64) -> bool {
    let v = val(v);
    if v.is_null() || unsafe { tag_of(v) } != ValueTag::Long {
        return false;
    }
    unsafe { *out = crate::value::long_of(v) };
    true
}

unsafe extern "C" fn integer(digits: *const u8, len: usize) -> RawValue {
    let digits = unsafe { text(digits, len) };
    match digits.parse::<num_bigint::BigInt>() {
        Ok(n) => raw(crate::bignum::reduced(n)),
        Err(_) => raw(crate::error::raise(crate::error::Kind::IllegalArgument, &format!("not an integer: {digits}"))),
    }
}

unsafe extern "C" fn integer_text_of(v: RawValue) -> RawValue {
    let v = val(v);
    if v.is_null() {
        return raw(Value::nil());
    }
    match unsafe { tag_of(v) } {
        ValueTag::Long => raw(Value::string(&unsafe { crate::value::long_of(v) }.to_string())),
        ValueTag::BigInt => raw(Value::string(&unsafe { crate::bignum::as_bigint(v) }.to_string())),
        _ => raw(Value::nil()),
    }
}

unsafe extern "C" fn double(d: f64) -> RawValue {
    raw(Value::double(d))
}

unsafe extern "C" fn double_of(v: RawValue, out: *mut f64) -> bool {
    use num_traits::ToPrimitive;
    let v = val(v);
    if v.is_null() {
        return false;
    }
    let d = match unsafe { tag_of(v) } {
        ValueTag::Long => (unsafe { crate::value::long_of(v) }) as f64,
        ValueTag::Double => unsafe { (*v).as_double() },
        ValueTag::BigInt => (unsafe { crate::bignum::as_bigint(v) }).to_f64().unwrap_or(f64::NAN),
        ValueTag::Ratio => (unsafe { crate::bignum::as_ratio(v) }).to_f64().unwrap_or(f64::NAN),
        ValueTag::Decimal => (unsafe { crate::decimal::as_decimal(v) }).to_f64(),
        _ => return false,
    };
    unsafe { *out = d };
    true
}

unsafe extern "C" fn character(c: u32) -> RawValue {
    raw(Value::char(char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER)))
}

unsafe extern "C" fn char_of(v: RawValue, out: *mut u32) -> bool {
    let v = val(v);
    if v.is_null() || unsafe { tag_of(v) } != ValueTag::Char {
        return false;
    }
    unsafe { *out = (*v).as_char() as u32 };
    true
}

unsafe extern "C" fn string(ptr: *const u8, len: usize) -> RawValue {
    raw(Value::string(unsafe { text(ptr, len) }))
}

unsafe extern "C" fn string_of(v: RawValue, len: *mut usize) -> *const u8 {
    let v = val(v);
    if v.is_null() || unsafe { tag_of(v) } != ValueTag::String {
        return std::ptr::null();
    }
    let s = unsafe { (*v).as_string() };
    unsafe { *len = s.len() };
    s.as_ptr()
}

unsafe extern "C" fn keyword(ptr: *const u8, len: usize) -> RawValue {
    raw(Value::keyword(unsafe { text(ptr, len) }))
}

unsafe extern "C" fn symbol(ptr: *const u8, len: usize) -> RawValue {
    raw(Value::symbol(unsafe { text(ptr, len) }))
}

unsafe extern "C" fn name_of(v: RawValue, len: *mut usize) -> *const u8 {
    let v = val(v);
    if v.is_null() || !unsafe { matches!(tag_of(v), ValueTag::Keyword | ValueTag::Symbol) } {
        return std::ptr::null();
    }
    let s = unsafe { (*v).as_string() };
    unsafe { *len = s.len() };
    s.as_ptr()
}

unsafe extern "C" fn vector(items: *const RawValue, len: usize) -> RawValue {
    let mut vector = crate::vector::clorus_vector_empty();
    for item in unsafe { taken(items, len) } {
        let next = unsafe { crate::vector::clorus_vector_conj(vector, item) };
        unsafe { clorus_release(vector) };
        unsafe { clorus_release(item) };
        vector = next;
    }
    raw(vector)
}

unsafe extern "C" fn list(items: *const RawValue, len: usize) -> RawValue {
    let items = unsafe { taken(items, len) };
    let mut list = crate::list::clorus_list_empty();
    for &item in items.iter().rev() {
        let next = unsafe { crate::list::clorus_list_cons(list, item) };
        unsafe { clorus_release(list) };
        list = next;
    }
    crate::value::release_all(items);
    raw(list)
}

unsafe extern "C" fn set(items: *const RawValue, len: usize) -> RawValue {
    let mut set = crate::set::clorus_set_empty();
    for item in unsafe { taken(items, len) } {
        let next = unsafe { crate::set::clorus_set_conj(set, item) };
        unsafe { clorus_release(set) };
        unsafe { clorus_release(item) };
        if unsafe { crate::value::tag_of(next) } == ValueTag::Exception {
            return raw(next);
        }
        set = next;
    }
    raw(set)
}

unsafe extern "C" fn map(keys: *const RawValue, vals: *const RawValue, len: usize) -> RawValue {
    let mut map = crate::map::clorus_map_empty();
    for (key, value) in unsafe { taken(keys, len) }.into_iter().zip(unsafe { taken(vals, len) }) {
        let next = unsafe { crate::map::clorus_map_assoc(map, key, value) };
        unsafe { clorus_release(map) };
        unsafe { clorus_release(key) };
        unsafe { clorus_release(value) };
        if unsafe { crate::value::tag_of(next) } == ValueTag::Exception {
            return raw(next);
        }
        map = next;
    }
    raw(map)
}

unsafe extern "C" fn each_item(coll: RawValue, context: *mut c_void, f: ItemFn) -> RawValue {
    let items = match unsafe { crate::interfaces::items(val(coll)) } {
        Ok(items) => items,
        Err(e) => return raw(e),
    };
    let mut going = true;
    for item in &items {
        if going {
            going = unsafe { f(context, raw(*item)) };
        }
    }
    crate::value::release_all(items);
    RawValue(std::ptr::null_mut())
}

unsafe extern "C" fn each_entry(m: RawValue, context: *mut c_void, f: EntryFn) -> RawValue {
    let m = val(m);
    // A record in its own layout, as its map form.
    if unsafe { crate::record::is_record(m) } {
        return match unsafe { crate::record::map_form(m) } {
            Ok(form) => {
                let result = unsafe { each_entry(raw(form), context, f) };
                unsafe { crate::value::clorus_release(form) };
                result
            }
            Err(e) => raw(e),
        };
    }
    if m.is_null() || unsafe { tag_of(m) } != ValueTag::HashMap {
        return raw(crate::error::raise(crate::error::Kind::Cast, &format!("expected a map, got {}", crate::error::described(m))));
    }
    let map = unsafe { &*((*m).as_ptr() as *const crate::map::ClorusHashMap) };
    for (key, value) in map.entries_iter() {
        if !unsafe { f(context, raw(key), raw(value)) } {
            break;
        }
    }
    RawValue(std::ptr::null_mut())
}

unsafe extern "C" fn exception(kind: u32, message: *const u8, len: usize, data: RawValue) -> RawValue {
    use crate::error::Kind as E;
    use clorus_interop::ErrorKind;
    let kind = match kind {
        k if k == ErrorKind::Cast as u32 => E::Cast,
        k if k == ErrorKind::IllegalArgument as u32 => E::IllegalArgument,
        k if k == ErrorKind::Nil as u32 => E::Nil,
        k if k == ErrorKind::IllegalState as u32 => E::IllegalState,
        _ => E::Runtime,
    };
    raw(crate::error::raise_with(kind, unsafe { text(message, len) }, val(data)))
}

unsafe extern "C" fn report(v: RawValue) -> RawValue {
    raw(Value::string(&unsafe { crate::trace::report(val(v)) }))
}

unsafe extern "C" fn describe(v: RawValue) -> RawValue {
    raw(Value::string(&crate::error::described(val(v))))
}

unsafe extern "C" fn handle(object: *mut c_void, class: *const HandleClass) -> RawValue {
    if class.is_null() || unsafe { (*class).abi_version } != ABI_VERSION {
        return raw(crate::error::raise(crate::error::Kind::IllegalState, "a Rust handle of another bridge version"));
    }
    let class = unsafe { &*class };
    raw(crate::host::host_value(Foreign {
        object,
        class,
        interfaces: std::sync::atomic::AtomicU8::new(interfaces_of(class)),
        seen: std::sync::atomic::AtomicU64::new(GENERATION.load(std::sync::atomic::Ordering::Acquire)),
        items: std::sync::Mutex::new(std::ptr::null_mut()),
    }))
}

/// Which of Clojure's interfaces values of `class`'s type have: those of
/// Clojure's functions the bridges loaded register for it.
fn interfaces_of(class: &HandleClass) -> u8 {
    let methods = methods().read().unwrap_or_else(|e| e.into_inner());
    let has = |name: &str, arity: usize| methods.contains_key(&(class.type_key, name, arity));
    let mut interfaces = 0;
    if has(clojure::NEXT, 0) || has(clojure::ITEMS, 0) {
        interfaces |= SEQABLE;
    }
    if has(clojure::COUNT, 0) {
        interfaces |= COUNTED;
    }
    if has(clojure::GET, 1) {
        interfaces |= LOOKUP;
    }
    interfaces
}

/// What a step of an iterator returns at its end: a value of its own,
/// made once and never freed, that is never an item.
unsafe extern "C" fn end() -> RawValue {
    raw(end_value())
}

fn end_value() -> *mut Value {
    static END: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *END.get_or_init(|| {
        let end = Value::string("<end of a Rust iterator's items>");
        unsafe { crate::value::make_permanent(end) };
        end as usize
    }) as *mut Value
}

unsafe extern "C" fn handle_of(v: RawValue, type_key: u64) -> *mut c_void {
    match unsafe { foreign_of(val(v)) } {
        Some(foreign) if foreign.class.type_key == type_key => foreign.object,
        _ => std::ptr::null_mut(),
    }
}

/// The table every bridge library is given.
static API: Api = Api {
    abi_version: ABI_VERSION,
    size: std::mem::size_of::<Api>() as u32,
    nil,
    retain,
    release,
    kind,
    truthy,
    boolean,
    long,
    long_of,
    integer,
    integer_text_of,
    double,
    double_of,
    character,
    char_of,
    string,
    string_of,
    keyword,
    symbol,
    name_of,
    vector,
    list,
    set,
    map,
    each_item,
    each_entry,
    exception,
    describe,
    handle,
    handle_of,
    add_method,
    end,
    callable,
    call,
    own_methods,
    invoke,
    future_pending,
    future_complete,
    function_new,
    future_on_cancel,
    ready,
    datafy,
    generation: &GENERATION,
    newest,
    report,
    run_detached,
    array_data,
    buffer_info,
    buffer_borrow,
    buffer_release,
};

unsafe extern "C" fn array_data(v: RawValue, element: u32, len: *mut usize) -> *mut c_void {
    match unsafe { crate::array::array_of(val(v)) }.and_then(|array| array.data_of(element)) {
        Some((data, n)) => {
            unsafe { *len = n };
            data as *mut c_void
        }
        None => std::ptr::null_mut(),
    }
}

unsafe extern "C" fn buffer_info(v: RawValue, info: *mut clorus_interop::BufferInfo) -> bool {
    let Some(buffer) = (unsafe { crate::buffer::buffer_of(val(v)) }) else { return false };
    unsafe {
        *info = clorus_interop::BufferInfo {
            id: buffer as *const crate::buffer::Buffer as usize,
            data: buffer.data() as *mut c_void,
            len: buffer.len(),
            element: buffer.kind() as u32,
        };
    }
    true
}

unsafe extern "C" fn buffer_borrow(v: RawValue, exclusive: bool, wait: bool, error: *mut RawValue) -> u32 {
    use clorus_interop::BufferBorrow;
    let Some(buffer) = (unsafe { crate::buffer::buffer_of(val(v)) }) else { return BufferBorrow::Busy as u32 };
    match buffer.borrow(exclusive, wait) {
        Ok(()) => BufferBorrow::Borrowed as u32,
        Err(crate::buffer::Conflict::Busy) => BufferBorrow::Busy as u32,
        Err(conflict) => {
            let raised = crate::error::raise(crate::error::Kind::IllegalState, &buffer.conflict_message(conflict));
            unsafe { *error = raw(raised) };
            BufferBorrow::Conflict as u32
        }
    }
}

unsafe extern "C" fn buffer_release(v: RawValue, exclusive: bool) {
    if let Some(buffer) = unsafe { crate::buffer::buffer_of(val(v)) } {
        buffer.release(exclusive);
    }
}

unsafe extern "C" fn run_detached(job: unsafe extern "C" fn(*mut c_void), data: *mut c_void) {
    struct Job(unsafe extern "C" fn(*mut c_void), *mut c_void);
    // SAFETY: the bridge's job, made to run on any thread.
    unsafe impl Send for Job {}
    let job = Job(job, data);
    crate::thread_pool::run_detached(move || {
        let job = job;
        unsafe { (job.0)(job.1) }
    });
}

/// How many bridge libraries this process has loaded (see `Api::generation`).
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Finds an adapter by name in the newest bridge library loaded.
pub type Lookup = Box<dyn Fn(&str) -> *const std::ffi::c_void + Send + Sync>;

fn newest_lookup() -> &'static std::sync::RwLock<Option<Lookup>> {
    static NEWEST: std::sync::OnceLock<std::sync::RwLock<Option<Lookup>>> = std::sync::OnceLock::new();
    NEWEST.get_or_init(Default::default)
}

/// A bridge library was loaded, `lookup` finding its adapters: it is the
/// newest, and those loaded before forward their calls to it. Called once
/// the library's init has accepted the runtime, recording the generation
/// it is of (the next), so a library refused is never reached.
pub fn loaded_bridge(lookup: Lookup) {
    *newest_lookup().write().unwrap_or_else(|e| e.into_inner()) = Some(lookup);
    clorus_bridge_linked();
}

/// The bridge an executable links was initialized: its generation begins
/// (see `loaded_bridge`; no other library is there to forward to it).
#[no_mangle]
pub extern "C" fn clorus_bridge_linked() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

unsafe extern "C" fn newest(symbol: *const u8, len: usize) -> *const std::ffi::c_void {
    let symbol = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(symbol, len)) };
    match newest_lookup().read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(lookup) => lookup(symbol),
        None => std::ptr::null(),
    }
}

unsafe extern "C" fn callable(f: RawValue) -> bool {
    crate::function::is_ifn(val(f))
}

unsafe extern "C" fn call(f: RawValue, args: *const RawValue, n: usize) -> RawValue {
    raw(unsafe { crate::function::clorus_function_call(val(f), args as *const *mut Value, n as i32) })
}

unsafe extern "C" fn own_methods(value: RawValue, protocol: *const u8, len: usize) -> RawValue {
    let protocol = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(protocol, len)) };
    match unsafe { crate::protocols::own_method_names(val(value), protocol) } {
        Some(names) => {
            let items: Vec<RawValue> = names.iter().map(|name| raw(Value::string(name))).collect();
            unsafe { vector(items.as_ptr(), items.len()) }
        }
        None => raw(Value::nil()),
    }
}

unsafe extern "C" fn function_new(frame: clorus_interop::FrameFn, arity: i32) -> RawValue {
    raw(unsafe { crate::function::clorus_function_new_call_frame(frame as *const u8, arity, std::ptr::null(), 0) })
}

unsafe extern "C" fn ready(value: RawValue) -> RawValue {
    raw(unsafe { crate::deferred::ready(val(value)) })
}

unsafe extern "C" fn datafy(value: RawValue) -> RawValue {
    raw(unsafe { clorus_rust_datafy(val(value)) })
}

/// `(__clorus_rust_datafy x)`: a Rust value as Clorus data, by its type's
/// `clojure.datafy/datafy` (a `Serialize` type's), or `x` itself when it is
/// no Rust value or its type has none, as clojure.core.protocols' default
/// `datafy` is identity. Borrows `x`; the result is owned.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_rust_datafy(x: *mut Value) -> *mut Value {
    unsafe {
        match foreign_of(x).and_then(|foreign| foreign.function(clojure::DATAFY, 0)) {
            Some(f) => Foreign::call(f, x, &[]).unwrap_or_else(|exception| exception),
            None => {
                clorus_retain(x);
                x
            }
        }
    }
}

unsafe extern "C" fn future_on_cancel(future: RawValue, hook: clorus_interop::CancelHook) {
    unsafe { crate::deferred::on_cancel(val(future), hook) };
}

unsafe extern "C" fn future_pending() -> RawValue {
    raw(crate::deferred::pending_future())
}

unsafe extern "C" fn future_complete(future: RawValue, value: RawValue) {
    unsafe { crate::deferred::complete_future(val(future), val(value)) };
}

unsafe extern "C" fn invoke(key: *const u8, len: usize, args: *const RawValue, n: usize) -> RawValue {
    let key = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(key, len)) };
    let args: &[*mut Value] = if n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(args as *const *mut Value, n) } };
    raw(unsafe { crate::protocols::invoke_keyed(key, args) })
}

/// The methods bridge libraries registered: by the type's key, the name the
/// program writes, and how many arguments.
type MethodKey = (u64, &'static str, usize);

fn methods() -> &'static std::sync::RwLock<HashMap<MethodKey, MethodFn>> {
    static METHODS: std::sync::OnceLock<std::sync::RwLock<HashMap<MethodKey, MethodFn>>> = std::sync::OnceLock::new();
    METHODS.get_or_init(Default::default)
}

unsafe extern "C" fn add_method(type_key: u64, name: *const u8, len: usize, arity: usize, f: MethodFn) {
    let name = unsafe { text(name, len) };
    if name.contains(crate::method::CHAIN_MARK) {
        crate::method::CHAINS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    methods().write().unwrap_or_else(|e| e.into_inner()).insert((type_key, name, arity), f);
}

/// The table, for the loader to hand a bridge library (its
/// `clorus_bridge_init`).
#[no_mangle]
pub extern "C" fn clorus_bridge_api() -> *const Api {
    &API
}

/// A Rust value a bridge library made, and the class saying how to drop,
/// print, compare and hash it.
struct Foreign {
    object: *mut c_void,
    class: &'static HandleClass,
    /// Which of Clojure's interfaces its type has (`SEQABLE`, ...): what
    /// the bridges registered of Clojure's functions on it, as of the
    /// bridge generation `seen` (a later one may register more).
    interfaces: std::sync::atomic::AtomicU8,
    seen: std::sync::atomic::AtomicU64,
    /// For an iterator that cannot be copied, the seq it was moved into the
    /// first time `seq` was called on it (null before; `end_value()` for
    /// none), so every `seq` of it is the same.
    items: std::sync::Mutex<*mut Value>,
}

const SEQABLE: u8 = 1;
const COUNTED: u8 = 2;
const LOOKUP: u8 = 4;

// What a handle holds is a `clorus_interop::Slot`, which guards its value
// across threads itself.
unsafe impl Send for Foreign {}
unsafe impl Sync for Foreign {}

impl Drop for Foreign {
    fn drop(&mut self) {
        let items = *self.items.get_mut().unwrap_or_else(|e| e.into_inner());
        if !items.is_null() {
            unsafe { clorus_release(items) };
        }
        unsafe { (self.class.drop)(self.object) }
    }
}

unsafe extern "C" fn collect_text(context: *mut c_void, text: *const u8, len: usize) {
    let out = unsafe { &mut *(context as *mut String) };
    out.push_str(unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(text, len)) });
}

impl Foreign {
    /// The function registered for its type by `name`, taking `arity`
    /// arguments beside the value.
    fn function(&self, name: &str, arity: usize) -> Option<MethodFn> {
        methods().read().unwrap_or_else(|e| e.into_inner()).get(&(self.class.type_key, name, arity)).copied()
    }

    /// Call `f` on `this` (borrowed) with `args` (borrowed): its result
    /// owned, or what it raised.
    unsafe fn call(f: MethodFn, this: *mut Value, args: &[*mut Value]) -> Raises<*mut Value> {
        let args: Vec<RawValue> = args.iter().map(|a| raw(*a)).collect();
        let result = val(unsafe { f(raw(this), args.as_ptr()) });
        if crate::error::is_exception(result) {
            Err(result)
        } else {
            Ok(result)
        }
    }

    fn name(&self) -> &'static str {
        unsafe { text(self.class.name, self.class.name_len) }
    }

    fn written(&self, write: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, WriteFn)>) -> Option<String> {
        let write = write?;
        let mut out = String::new();
        unsafe { write(self.object, &mut out as *mut String as *mut c_void, collect_text) };
        Some(out)
    }

    fn other<'a>(&self, other: &'a dyn HostObject) -> Option<&'a Foreign> {
        other.as_any().downcast_ref::<Foreign>().filter(|o| o.class.type_key == self.class.type_key)
    }
}

impl HostObject for Foreign {
    fn class(&self) -> &'static str {
        self.name()
    }

    unsafe fn method(&self, this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
        let f = *methods().read().unwrap_or_else(|e| e.into_inner()).get(&(self.class.type_key, name, args.len()))?;
        let args: Vec<RawValue> = args.iter().map(|a| raw(*a)).collect();
        Some(val(unsafe { f(raw(this), args.as_ptr()) }))
    }

    fn equals(&self, other: &dyn HostObject) -> bool {
        match (self.class.eq, self.other(other)) {
            (Some(eq), Some(other)) => unsafe { eq(self.object, other.object) },
            _ => false,
        }
    }

    fn hash(&self) -> Option<i32> {
        let hash = self.class.hash?;
        let h = unsafe { hash(self.object) };
        Some((h ^ (h >> 32)) as i32)
    }

    /// Its `Display`, as `str` gives it; else its `Debug`; else the
    /// object's own (`uuid::Uuid@1f`).
    fn text(&self) -> Option<String> {
        self.written(self.class.display).or_else(|| self.written(self.class.debug))
    }

    fn compare(&self, other: &dyn HostObject) -> Option<Ordering> {
        let compare = self.class.compare?;
        let other = self.other(other)?;
        match unsafe { compare(self.object, other.object) } {
            -1 => Some(Ordering::Less),
            0 => Some(Ordering::Equal),
            1 => Some(Ordering::Greater),
            _ => None,
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

unsafe fn foreign_of<'a>(v: *mut Value) -> Option<&'a Foreign> {
    (unsafe { crate::host::host_of(v) }).and_then(|object| object.as_any().downcast_ref::<Foreign>())
}

// --- Clojure's functions on Rust values ---------------------------------------

/// The interfaces of a Rust value, as its type has what each needs: one
/// kind per combination, so `seqable?` and `counted?` say what they say of
/// any value.
struct ForeignType<const INTERFACES: u8>;

static FOREIGN_TYPES: [&dyn ValueType; 8] = [
    &ForeignType::<0>,
    &ForeignType::<1>,
    &ForeignType::<2>,
    &ForeignType::<3>,
    &ForeignType::<4>,
    &ForeignType::<5>,
    &ForeignType::<6>,
    &ForeignType::<7>,
];

/// The interfaces of `val`, when it is a Rust value.
pub(crate) unsafe fn value_type(val: *mut Value) -> Option<&'static dyn ValueType> {
    (unsafe { foreign_of(val) }).map(|foreign| FOREIGN_TYPES[foreign.interfaces() as usize])
}

impl Foreign {
    /// Its interfaces, as the bridges loaded now register them.
    fn interfaces(&self) -> u8 {
        use std::sync::atomic::Ordering;
        let now = GENERATION.load(Ordering::Acquire);
        if self.seen.load(Ordering::Acquire) != now {
            self.interfaces.store(interfaces_of(self.class), Ordering::Release);
            self.seen.store(now, Ordering::Release);
        }
        self.interfaces.load(Ordering::Acquire)
    }
}

impl<const INTERFACES: u8> ValueType for ForeignType<INTERFACES> {
    fn seqable(&self) -> Option<&dyn Seqable> {
        (INTERFACES & SEQABLE != 0).then_some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        (INTERFACES & COUNTED != 0).then_some(self)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        (INTERFACES & LOOKUP != 0).then_some(self)
    }
}

unsafe fn foreign<'a>(this: *mut Value) -> &'a Foreign {
    (unsafe { foreign_of(this) }).expect("a Rust value")
}

impl<const INTERFACES: u8> Seqable for ForeignType<INTERFACES> {
    /// A collection's items, of a copy of it (its iterator's); an
    /// iterator's, of a copy of it, or, when it cannot be copied, of itself,
    /// moved into the seq the first time: every `seq` of a value is the
    /// same items, as Clojure's are.
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        let foreign = unsafe { foreign(this) };
        let copy = foreign.function(clojure::ITEMS, 0);
        let Some(step) = foreign.function(clojure::NEXT, 0) else {
            let iterator = unsafe { Foreign::call(copy.expect("a seqable Rust value"), this, &[]) }?;
            let seq = unsafe { crate::interfaces::seq(iterator) };
            unsafe { clorus_release(iterator) };
            return seq;
        };
        if let Some(copy) = copy {
            let iterator = unsafe { Foreign::call(copy, this, &[]) }?;
            let seq = unsafe { items(iterator, step) };
            unsafe { clorus_release(iterator) };
            return seq;
        }
        let mut kept = foreign.items.lock().unwrap_or_else(|e| e.into_inner());
        if kept.is_null() {
            let Some(take) = foreign.function(clojure::MOVE_ITEMS, 0) else {
                return unsafe { items(this, step) };
            };
            let iterator = unsafe { Foreign::call(take, this, &[]) }?;
            let seq = unsafe { items(iterator, step) };
            unsafe { clorus_release(iterator) };
            let seq = seq?;
            *kept = if unsafe { crate::interfaces::is_nil(seq) } { end_value() } else { seq };
        }
        Ok(if *kept == end_value() { Value::nil() } else { unsafe { crate::interfaces::retained(*kept) } })
    }
}

impl<const INTERFACES: u8> Counted for ForeignType<INTERFACES> {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        let n = unsafe { Foreign::call(foreign(this).function(clojure::COUNT, 0).expect("a counted Rust value"), this, &[]) }?;
        let count = if unsafe { tag_of(n) } == ValueTag::Long { Ok(unsafe { crate::value::long_of(n) }) } else { Err(()) };
        unsafe { clorus_release(n) };
        count.map_err(|_| crate::error::raise(crate::error::Kind::IllegalState, "a Rust len that is no integer"))
    }
}

impl<const INTERFACES: u8> ILookup for ForeignType<INTERFACES> {
    /// Its `get`: None when that gives nothing (`None`), or when the key is
    /// no value its `get` takes (`-1` for a `Vec`'s index), as Clojure's
    /// `get` finds nothing at a key no collection could hold.
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        use crate::error::Kind as E;
        let f = unsafe { foreign(this) }.function(clojure::GET, 1).expect("a Rust value with get");
        let value = match unsafe { Foreign::call(f, this, &[key]) } {
            Err(e) if unsafe { matches!(crate::error::kind_of(e), Some(E::Cast | E::IllegalArgument | E::Nil)) } => {
                unsafe { clorus_release(e) };
                return Ok(None);
            }
            other => other?,
        };
        if unsafe { crate::interfaces::is_nil(value) } {
            unsafe { clorus_release(value) };
            return Ok(None);
        }
        Ok(Some(value))
    }
}

/// The seq of the items of the Rust iterator `handle` (borrowed), whose
/// next item `step` takes: nil when it has none. Each item is taken once,
/// when first reached, and kept, as Clojure's `iterator-seq` keeps them.
unsafe fn items(handle: *mut Value, step: MethodFn) -> Raises<*mut Value> {
    let item = unsafe { Foreign::call(step, handle, &[]) }?;
    if item == end_value() {
        return Ok(Value::nil());
    }
    Ok(unsafe { crate::native_seq::rust_items(handle, step, item) })
}

/// The seq after an item of the iterator `handle`: its next item onward,
/// or the empty list.
pub(crate) unsafe fn items_after(handle: *mut Value, step: MethodFn) -> Raises<*mut Value> {
    let rest = unsafe { items(handle, step) }?;
    Ok(if unsafe { crate::interfaces::is_nil(rest) } { crate::list::clorus_list_empty() } else { rest })
}

/// `(op a b)` (or `(op a)` when `b` is None) when `a` is a Rust value whose
/// type has the operator: its result owned, or what it raised. None when
/// it has not, for the operator to say so of a value that is no number.
pub(crate) unsafe fn operate(name: &str, a: *mut Value, b: Option<*mut Value>) -> Option<Raises<*mut Value>> {
    let foreign = unsafe { foreign_of(a) }?;
    let args: Vec<*mut Value> = b.into_iter().collect();
    let f = foreign.function(name, args.len())?;
    Some(unsafe { Foreign::call(f, a, &args) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clorus_interop::{handle, slot_of, FromClorus, HandleClass, IntoClorus, Owned, Slot};
    use std::collections::HashMap;

    fn installed() {
        assert!(unsafe { clorus_interop::install(clorus_bridge_api()) });
    }

    fn back<T: for<'a> FromClorus<'a>>(value: &Owned) -> T {
        T::from_clorus(value.borrow()).expect("converts back")
    }

    fn printed(value: &Owned) -> String {
        unsafe { crate::printer::print_plain(val(value.borrow().raw()), crate::printer::PrintMode::Readable) }
    }

    /// `(str x)`.
    fn str_of(x: *mut Value) -> String {
        unsafe { crate::string::str_of(x).expect("str") }
    }

    #[test]
    fn a_serialize_rust_value_datafies_to_clorus_data() {
        use clorus_interop::data::datafy;
        #[derive(serde::Serialize)]
        #[serde(rename_all = "kebab-case")]
        struct Point {
            x_pos: i32,
            tags: Vec<&'static str>,
            shape: Shape,
            corner: (u8, f64),
            none: Option<i64>,
        }
        #[derive(serde::Serialize)]
        #[serde(rename_all = "kebab-case")]
        enum Shape {
            Dot,
            Line(u32),
            Pair(i8, i8),
            Rect { w: u32 },
        }
        installed();
        let point = Point { x_pos: 1, tags: vec!["a"], shape: Shape::Dot, corner: (2, 0.5), none: None };
        // A struct is a map of keywords, a unit variant a keyword.
        assert_eq!(printed(&datafy(&point).unwrap().0), r#"{:x-pos 1, :tags ["a"], :shape :dot, :corner [2 0.5], :none nil}"#);
        // Any other variant, a map of its keyword to its content.
        let shapes = vec![Shape::Line(3), Shape::Pair(-1, 1), Shape::Rect { w: 4 }];
        assert_eq!(printed(&datafy(&shapes).unwrap().0), "[{:line 3} {:pair [-1 1]} {:rect {:w 4}}]");
        // A map's keys as they serialize; an integer past a long, a BigInt.
        let sizes: std::collections::BTreeMap<String, u64> = [("a".to_string(), u64::MAX)].into_iter().collect();
        assert_eq!(printed(&datafy(&sizes).unwrap().0), r#"{"a" 18446744073709551615N}"#);
        assert_eq!(printed(&datafy("text").unwrap().0), r#""text""#);
    }

    #[test]
    fn a_function_passed_to_rust_is_called_back_as_clojure_calls_it() {
        use clorus_interop::{arg_at, Arg, Function, Keyword};
        installed();
        let function = |value: &Owned| -> Function {
            let arg = unsafe { Arg::new(value.borrow().raw(), 1, "test") };
            arg_at::<Function>(&arg).expect("callable")
        };
        // A keyword is called as Clojure calls it: looking itself up.
        let a = function(&Keyword("a".into()).into_clorus().unwrap());
        let map: HashMap<Keyword, i64> = [(Keyword("a".into()), -3)].into_iter().collect();
        let map = map.into_clorus().unwrap();
        let empty: HashMap<Keyword, i64> = HashMap::new();
        let empty = empty.into_clorus().unwrap();
        assert_eq!(a.call_back::<i64>(std::slice::from_ref(&map)), -3);
        // A predicate's value by truthiness, a comparator's by sign.
        assert!(a.call_back::<bool>(std::slice::from_ref(&map)));
        assert!(!a.call_back::<bool>(std::slice::from_ref(&empty)));
        assert_eq!(a.call_back::<std::cmp::Ordering>(std::slice::from_ref(&map)), std::cmp::Ordering::Less);
        assert_eq!(a.call_back::<Option<i64>>(std::slice::from_ref(&empty)), None);
        // What it raises unwinds to the call that called into Rust, which
        // raises it, unchanged.
        let raised = clorus_interop::call(|| {
            let three: Vec<Owned> = vec![map.clone(), map.clone(), map.clone()];
            let _: i64 = a.call_back(&three);
            unreachable!("raised")
        });
        assert!(unsafe { crate::value::clorus_is_exception(val(raised)) });
        unsafe { crate::value::clorus_release(val(raised)) };
        // A value it cannot be, named as the argument it was passed as.
        let raised = clorus_interop::call(|| a.call_back::<String>(std::slice::from_ref(&map)).into_clorus());
        let message = str_of(val(raised));
        assert!(message.contains("test: argument 1, a function, returned a value Rust cannot take"), "{message}");
        unsafe { crate::value::clorus_release(val(raised)) };
        // Not a function.
        let five = 5i64.into_clorus().unwrap();
        let arg = unsafe { Arg::new(five.borrow().raw(), 2, "test") };
        assert!(arg_at::<Function>(&arg).is_err());
    }

    #[test]
    fn numbers_text_and_collections_round_trip() {
        installed();
        assert_eq!(back::<i64>(&42i64.into_clorus().unwrap()), 42);
        assert_eq!(back::<u8>(&200u8.into_clorus().unwrap()), 200);
        assert_eq!(back::<f64>(&7i64.into_clorus().unwrap()), 7.0, "a long is a number a double parameter takes");
        let big = u64::MAX.into_clorus().unwrap();
        assert_eq!(printed(&big), "18446744073709551615N");
        assert_eq!(back::<u64>(&big), u64::MAX);
        assert_eq!(back::<String>(&"héllo".into_clorus().unwrap()), "héllo");
        let v = vec![1i64, 2, 3].into_clorus().unwrap();
        assert_eq!(printed(&v), "[1 2 3]");
        assert_eq!(back::<Vec<i64>>(&v), vec![1, 2, 3]);
        let m: HashMap<String, i64> = [("a".to_string(), 1)].into_iter().collect();
        let m = m.into_clorus().unwrap();
        assert_eq!(printed(&m), "{\"a\" 1}");
        assert_eq!(back::<HashMap<String, i64>>(&m)["a"], 1);
        assert_eq!(printed(&(1i64, "x").into_clorus().unwrap()), "[1 \"x\"]");
        assert_eq!(printed(&None::<i64>.into_clorus().unwrap()), "nil");
        assert_eq!(back::<Option<i64>>(&().into_clorus().unwrap()), None);
    }

    #[test]
    fn a_wrong_value_is_a_clorus_error_naming_what_was_wanted() {
        installed();
        let s = "x".into_clorus().unwrap();
        let error = i64::from_clorus(s.borrow()).unwrap_err();
        let exception = unsafe { Owned::from_raw(error.into_exception()) };
        assert_eq!(unsafe { tag_of(val(exception.borrow().raw())) }, ValueTag::Exception);
        let big = 300i64.into_clorus().unwrap();
        assert!(matches!(u8::from_clorus(big.borrow()), Err(clorus_interop::Error::New { kind: clorus_interop::ErrorKind::IllegalArgument, .. })));
    }

    #[test]
    fn an_err_and_a_panic_are_exceptions_not_unwinding() {
        installed();
        let err = clorus_interop::call(|| Err::<i64, String>("no such file".into()).into_clorus());
        assert_eq!(unsafe { tag_of(val(err)) }, ValueTag::Exception);
        unsafe { clorus_release(val(err)) };
        let panic = clorus_interop::call(|| -> Result<Owned, clorus_interop::Error> { panic!("boom") });
        assert_eq!(unsafe { tag_of(val(panic)) }, ValueTag::Exception);
        unsafe { clorus_release(val(panic)) };
    }

    /// `@f`: its value, or the exception it rethrows; and whether it was
    /// done before.
    fn deref_future(f: RawValue) -> (bool, Result<i64, String>) {
        let d = unsafe { crate::deferred::deferred_of(val(f)) }.expect("an async value is a future");
        let done = d.is_realized();
        let result = match unsafe { crate::deferred::deref(d, Some(std::time::Duration::from_secs(10))) } {
            Ok(Some(v)) => {
                let n = unsafe { crate::value::long_of(v) };
                unsafe { clorus_release(v) };
                Ok(n)
            }
            Ok(None) => Err("timed out".to_string()),
            // Rethrown as Clojure's future rethrows: an execution error,
            // caused by the Rust one.
            Err(e) => {
                let printed = unsafe { crate::printer::print_plain(e, crate::printer::PrintMode::Readable) };
                unsafe { clorus_release(e) };
                Err(printed)
            }
        };
        unsafe { clorus_release(val(f)) };
        (done, result)
    }

    #[test]
    fn an_async_value_is_a_clorus_future_that_deref_waits_for() {
        installed();
        // Spawned: the call returns at once, the future done later.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let f = clorus_interop::call(move || {
            clorus_interop::returned!(async move {
                let _ = rx.recv();
                21i64 * 2
            })
        });
        assert!(!unsafe { crate::deferred::deferred_of(val(f)).unwrap().is_realized() });
        tx.send(()).unwrap();
        assert_eq!(deref_future(f), (false, Ok(42)));
        // An Err, and a panic, are rethrown by deref.
        let err = clorus_interop::call(|| clorus_interop::returned!(async { Err::<i64, String>("bad input".into()) }));
        assert!(deref_future(err).1.unwrap_err().contains("bad input"));
        let panicked = clorus_interop::call(|| {
            clorus_interop::returned!(async {
                if std::hint::black_box(true) {
                    panic!("async boom");
                }
                1i64
            })
        });
        assert!(deref_future(panicked).1.unwrap_err().contains("async boom"));
        // A future that is not Send runs to its end where it is called. (An
        // async fn's, as a call returns one: an async block's auto traits are
        // not known in the function that writes it.)
        async fn not_send() -> i64 {
            let shared = std::rc::Rc::new(5i64);
            std::future::ready(()).await;
            *shared
        }
        let local = clorus_interop::call(|| clorus_interop::returned!(not_send()));
        assert_eq!(deref_future(local), (true, Ok(5)));
    }

    #[test]
    fn cancelling_an_async_value_drops_its_rust_future() {
        installed();
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        // Records that it was dropped: what Rust does to cancel a future.
        struct Guard(Arc<AtomicBool>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let guard = Guard(dropped.clone());
        // Never done by itself: only cancelling ends it.
        let f = clorus_interop::call(move || {
            clorus_interop::returned!(async move {
                let _guard = guard;
                std::future::pending::<()>().await;
                1i64
            })
        });
        // A deref already waiting is woken, and throws.
        // The waiter's own reference, which deref_future releases.
        unsafe { clorus_retain(val(f)) };
        let waiting = val(f) as usize;
        let waiter = std::thread::spawn(move || deref_future(raw(waiting as *mut Value)).1);
        std::thread::sleep(std::time::Duration::from_millis(50));
        unsafe {
            assert!(truthy(raw(crate::deferred::clorus_future_cancel(val(f)))));
            // Cancelled once: a second cancel says it did nothing.
            assert!(!truthy(raw(crate::deferred::clorus_future_cancel(val(f)))));
            assert!(truthy(raw(crate::deferred::clorus_future_cancelled(val(f)))));
        }
        assert!(waiter.join().unwrap().unwrap_err().contains("cancelled"));
        let start = std::time::Instant::now();
        while !dropped.load(Ordering::SeqCst) && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dropped.load(Ordering::SeqCst), "the Rust future was not dropped");
        unsafe { clorus_release(val(f)) };
        // A done future cannot be cancelled, and keeps its result.
        let done = clorus_interop::call(|| clorus_interop::returned!(async { 7i64 }));
        unsafe {
            let d = crate::deferred::deferred_of(val(done)).unwrap();
            let start = std::time::Instant::now();
            while !d.is_realized() && start.elapsed() < std::time::Duration::from_secs(5) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(!truthy(raw(crate::deferred::clorus_future_cancel(val(done)))));
        }
        assert_eq!(deref_future(done), (true, Ok(7)));
    }

    #[derive(PartialEq, Hash, PartialOrd, Debug)]
    struct Point(i64, i64);

    impl std::fmt::Display for Point {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "({}, {})", self.0, self.1)
        }
    }

    static DROPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    unsafe extern "C" fn counted_drop(object: *mut c_void) {
        DROPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        unsafe { clorus_interop::drop_slot::<Point>(object) };
    }

    static POINT: HandleClass = HandleClass {
        abi_version: ABI_VERSION,
        type_key: 0,
        name: b"geo::Point".as_ptr(),
        name_len: 10,
        drop: counted_drop,
        display: Some(clorus_interop::display_of::<Point>),
        debug: Some(clorus_interop::debug_of::<Point>),
        eq: Some(clorus_interop::eq_of::<Point>),
        hash: Some(clorus_interop::hash_of::<Point>),
        compare: Some(clorus_interop::compare_of::<Point>),
    };

    fn point_class() -> &'static HandleClass {
        // The key is computed at run time; the test's class is otherwise static.
        static CLASS: std::sync::OnceLock<HandleClass> = std::sync::OnceLock::new();
        CLASS.get_or_init(|| HandleClass { type_key: clorus_interop::type_key::<Point>(), ..unsafe { std::ptr::read(&POINT) } })
    }

    #[test]
    fn a_handle_is_its_rust_value_printed_compared_hashed_and_dropped() {
        installed();
        let before = DROPS.load(std::sync::atomic::Ordering::SeqCst);
        let a = unsafe { handle(Slot::shared_sync(Point(1, 2)), point_class()) };
        let b = unsafe { handle(Slot::shared_sync(Point(1, 2)), point_class()) };
        let c = unsafe { handle(Slot::shared_sync(Point(3, 4)), point_class()) };
        assert_eq!(*slot_of::<Point>(a.borrow()).unwrap().read().unwrap(), Point(1, 2));
        assert!(slot_of::<String>(a.borrow()).is_none(), "a handle is only its own type");
        let (av, bv, cv) = (val(a.borrow().raw()), val(b.borrow().raw()), val(c.borrow().raw()));
        unsafe {
            assert_eq!(str_of(av), "(1, 2)");
            let shown = crate::printer::print_plain(av, crate::printer::PrintMode::Readable);
            assert!(shown.starts_with("#object[geo::Point ") && shown.ends_with(" \"(1, 2)\"]"), "{shown}");
            assert!(crate::value::clorus_equals(av, bv));
            assert!(!crate::value::clorus_equals(av, cv));
            assert_eq!(crate::hash::clorus_hash(av), crate::hash::clorus_hash(bv));
            assert_eq!(crate::host::compare(av, cv), Some(Ordering::Less));
            assert_eq!(crate::protocols::class_name(av), "geo::Point");
        }
        drop((a, b, c));
        assert_eq!(DROPS.load(std::sync::atomic::Ordering::SeqCst) - before, 3);
    }

    fn message(error: clorus_interop::Error) -> String {
        match error {
            clorus_interop::Error::New { message, .. } | clorus_interop::Error::Returned { message, .. } => message,
            clorus_interop::Error::Raised(_) => "raised".to_string(),
        }
    }

    #[test]
    fn an_err_is_an_exception_holding_the_error() {
        installed();
        let error = clorus_interop::IntoClorus::into_clorus("bad input".to_string()).unwrap();
        let exception = clorus_interop::Error::returned("bad input".to_string(), error).into_exception();
        let exception = exception.0 as *mut Value;
        assert!(unsafe { crate::value::clorus_is_exception(exception) });
        let payload = unsafe { crate::value::clorus_exception_payload(exception) };
        let data = unsafe { crate::error::field(payload, "data") };
        let key = Value::keyword("rust/error");
        let held = unsafe { crate::map::clorus_map_get(data, key) };
        assert_eq!(unsafe { crate::value::tag_of(held) }, ValueTag::String);
        assert_eq!(unsafe { crate::string::value_to_print_string(held) }, "bad input");
        let said = unsafe { crate::error::field(payload, "message") };
        assert_eq!(unsafe { (*said).as_string() }, "bad input");
        for v in [held, key, data, said, exception] {
            unsafe { crate::value::clorus_release(v) };
        }
    }

    #[test]
    fn a_handles_value_is_borrowed_as_rust_borrows_it() {
        installed();
        let a = unsafe { handle(Slot::shared_sync(Point(1, 2)), point_class()) };
        let slot = slot_of::<Point>(a.borrow()).unwrap();
        {
            // Any number of `&` borrows; printing and comparing read too.
            let (r1, r2) = (slot.read().unwrap(), slot.read().unwrap());
            assert_eq!(r1.0 + r2.0, 2);
            assert_eq!(str_of(val(a.borrow().raw())), "(1, 2)");
            // `&mut` while borrowed `&` on this thread: Rust's error, not a deadlock.
            assert!(message(slot.write().err().unwrap()).contains("already borrowed"));
        }
        {
            let mut w = slot.write().unwrap();
            w.0 = 10;
            assert!(message(slot.read().err().unwrap()).contains("already borrowed mutably"));
            assert!(message(slot.write().err().unwrap()).contains("already borrowed"));
        }
        assert_eq!(slot.read().unwrap().0, 10);

        // Another thread's borrow is waited for.
        let shared = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = slot.write().unwrap();
        let raw = a.borrow().raw().0 as usize;
        let done = shared.clone();
        let reader = std::thread::spawn(move || {
            let value = unsafe { clorus_interop::Value::from_raw(clorus_interop::RawValue(raw as *mut c_void)) };
            let x = slot_of::<Point>(value).unwrap().read().unwrap().0;
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            x
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!shared.load(std::sync::atomic::Ordering::SeqCst), "the reader waits for the writer");
        drop(w);
        assert_eq!(reader.join().unwrap(), 10);
    }

    #[test]
    fn a_value_that_is_not_send_stays_on_its_thread() {
        installed();
        let a = unsafe { handle(Slot::bound(Point(5, 6)), point_class()) };
        assert_eq!(slot_of::<Point>(a.borrow()).unwrap().read().unwrap().0, 5);
        let raw = a.borrow().raw().0 as usize;
        let elsewhere = std::thread::spawn(move || {
            let value = unsafe { clorus_interop::Value::from_raw(clorus_interop::RawValue(raw as *mut c_void)) };
            message(slot_of::<Point>(value).unwrap().read().err().unwrap())
        })
        .join()
        .unwrap();
        assert!(elsewhere.contains("stays on the thread that made it"), "{elsewhere}");
    }

    /// Whether a second thread's `&` borrow of the value `value` holds, as
    /// a `T`, waits while a first thread's is held.
    fn a_second_reader_waits<T: 'static>(value: &Owned) -> bool {
        use std::sync::mpsc;
        use std::time::Duration;
        let slot = slot_of::<T>(value.borrow()).expect("a handle of T");
        let (held, is_held) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let (got, is_got) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let _first = slot.read().unwrap();
                held.send(()).unwrap();
                released.recv().unwrap();
            });
            is_held.recv().unwrap();
            scope.spawn(move || {
                let _second = slot.read().unwrap();
                got.send(()).unwrap();
            });
            let waited = is_got.recv_timeout(Duration::from_millis(300)).is_err();
            release.send(()).unwrap();
            if waited {
                is_got.recv().unwrap();
            }
            waited
        })
    }

    /// Whether threads may borrow a handle's value `&` at once is what
    /// `rustc` proves of its type, in the dispatch `value_of!` makes: a
    /// `Sync` type may be, one that is only `Send` (a `Cell`) is not; no
    /// flag a caller passes decides it.
    #[test]
    fn threads_borrow_a_value_at_once_only_when_its_type_is_sync() {
        installed();
        #[derive(Debug)]
        struct Tally(#[allow(dead_code)] u8);
        let tally = clorus_interop::value_of!(Tally(1)).unwrap();
        let cell = clorus_interop::value_of!(std::cell::Cell::new(1u8)).unwrap();
        assert!(!a_second_reader_waits::<Tally>(&tally), "a Sync value is read by two threads at once");
        assert!(a_second_reader_waits::<std::cell::Cell<u8>>(&cell), "a Cell is read by one thread at a time");
    }

    /// A Java byte array is Rust's bytes: each keeps its bits as a `u8`
    /// (`-1` is `255`) and is the long it is as any other integer, while a
    /// long that does not fit in a `u8` is still refused as one.
    #[test]
    fn a_byte_array_is_rusts_bytes_by_their_bits() {
        installed();
        let bytes = unsafe { Owned::from_raw(raw(crate::array::byte_array(&[1, 255, 128]))) };
        assert_eq!(back::<Vec<u8>>(&bytes), vec![1, 255, 128]);
        assert_eq!(back::<Vec<i64>>(&bytes), vec![1, -1, -128]);
        let minus_one = (-1i64).into_clorus().unwrap();
        assert!(u8::from_clorus(minus_one.borrow()).is_err(), "a long of -1 is no u8");
        // Only a byte array's bytes: a long array is no Rust bytes.
        let kind = unsafe { Owned::from_raw(raw(Value::string("long"))) };
        let longs = unsafe { Owned::from_raw(raw(crate::array::clorus_array_new(val(kind.borrow().raw()), Value::long(2)))) };
        assert_eq!(back::<Vec<i64>>(&longs), vec![0, 0]);
        assert!(Vec::<u8>::from_clorus(longs.borrow()).is_ok(), "a long array's zeros are bytes");
    }

    /// A `&mut [T]` parameter writes into the array it was given, once the
    /// call ends, as a Java method filling an array does.
    #[test]
    fn rust_writing_a_slice_writes_the_array_given() {
        installed();
        let bytes = unsafe { Owned::from_raw(raw(crate::array::byte_array(&[0, 0, 0]))) };
        {
            let arg = unsafe { clorus_interop::Arg::new(bytes.borrow().raw(), 1, "fill") };
            let slice: &mut [u8] = clorus_interop::arg_at(&arg).expect("a byte array lends &mut [u8]");
            slice.copy_from_slice(&[7, 255, 9]);
        }
        assert_eq!(back::<Vec<i64>>(&bytes), vec![7, -1, 9]);
        let refused = {
            let arg = unsafe { clorus_interop::Arg::new(bytes.borrow().raw(), 1, "scale") };
            match clorus_interop::arg_at::<&mut [f64]>(&arg) {
                Err(clorus_interop::Error::New { message, .. }) => message,
                _ => String::new(),
            }
        };
        assert!(refused.contains("a double array"), "a byte array is no &mut [f64]: {refused}");
    }

    /// A tuple a call is known to return is a vector of its items, each as
    /// a value is: one of Rust values a vector of handles. Not known to be
    /// one, it is a value, as the stage is checked only where it is needed.
    #[test]
    fn a_tuple_is_a_vector_of_its_items() {
        installed();
        #[derive(Debug)]
        struct Sender(#[allow(dead_code)] u8);
        let pair = (|| clorus_interop::returned!(tuple: (Sender(1), 2i64)))().unwrap();
        assert_eq!(unsafe { tag_of(val(pair.borrow().raw())) }, ValueTag::Vector);
        assert!(printed(&pair).starts_with("[#object[") && printed(&pair).contains("\"Sender(1)\""), "{}", printed(&pair));
        assert!(printed(&pair).ends_with(" 2]"), "{}", printed(&pair));
        let ok: Result<(i64, String), String> = Ok((1, "a".to_string()));
        let in_result = (|| clorus_interop::returned!(tuple: ok))().unwrap();
        assert_eq!(printed(&in_result), "[1 \"a\"]");
        let kept = (|| clorus_interop::returned!((Sender(1), 2i64)))().unwrap();
        assert_eq!(unsafe { tag_of(val(kept.borrow().raw())) }, ValueTag::Host);
        // A value used in its call: a tuple always, an item of one as well.
        let items = [(1i64, 2i64), (3, 4)];
        let walked = (|| clorus_interop::returned_in_call!(items.iter().copied()))().unwrap();
        assert_eq!(printed(&walked), "([1 2] [3 4])");
    }

    /// What an `Err` a call returned says.
    fn said(error: clorus_interop::Error) -> String {
        match error {
            clorus_interop::Error::Returned { message, .. } => message,
            _ => panic!("not an Err a call returned"),
        }
    }

    /// Every `Result` is unwrapped, whatever its error: one with no
    /// `Display` (`Vec<E>`) is said by its `Debug`, one with neither by its
    /// type's name.
    #[test]
    fn a_result_is_unwrapped_whatever_its_error() {
        installed();
        #[derive(Debug)]
        struct Problem(#[allow(dead_code)] u8);
        struct Silent;
        let ok: Result<i64, Vec<Problem>> = Ok(5);
        assert_eq!(printed(&(|| clorus_interop::returned!(ok))().unwrap()), "5");
        let err: Result<i64, Vec<Problem>> = Err(vec![Problem(1), Problem(2)]);
        let thrown = said((|| clorus_interop::returned!(err))().expect_err("an Err throws"));
        assert_eq!(thrown, "[Problem(1), Problem(2)]");
        let silent: Result<i64, Silent> = Err(Silent);
        let thrown = said((|| clorus_interop::returned!(silent))().expect_err("an Err throws"));
        assert!(thrown.starts_with("an error of type ") && thrown.ends_with("Silent"), "{thrown}");
    }

    /// A closure Rust's bound wants a future of is not made by calling the
    /// function for its value (the bridge's way returning a future is):
    /// what `called!` would give is `NotAFuture`, which no bound takes.
    /// Checked by type alone; nothing is run.
    #[test]
    fn a_closure_wanting_a_future_is_not_made_from_the_functions_value() {
        #[allow(unused_imports)]
        use clorus_interop::{NotAFuture, Want, WantConverted as _, WantCopied as _, WantFuture as _, WantTaken as _};
        type Pinned = std::pin::Pin<Box<dyn std::future::Future<Output = i64> + Send>>;
        fn refused(_: Result<NotAFuture, clorus_interop::Error>) {}
        fn converted(_: Result<i64, clorus_interop::Error>) {}
        // `called!`'s receiver, for both: which level a want resolves to is
        // what is tested, so the borrows a number does not need stay.
        #[allow(clippy::needless_borrow)]
        let _never_run = |future: Want<Pinned>, number: Want<i64>| {
            refused((&&&&future).want());
            converted((&&&&number).want());
        };
    }

    /// A closure's argument records its type with one expression: the type
    /// a reference refers to, or a value's own (gpui's `hover` gives a
    /// `StyleRefinement`). Checked by type alone; nothing is run.
    #[test]
    fn a_closures_argument_records_its_type_lent_or_given() {
        use clorus_interop::{lent_slot, lent_type, record_type};
        struct Style;
        fn lent<F: Fn(&mut Style)>(_f: F) {}
        fn given<F: Fn(Style) -> Style>(_f: F) {}
        let _never_run = || {
            let slot = lent_slot();
            lent(move |x1| record_type!(slot, x1));
            let _: Style = lent_type(slot);
            let slot = lent_slot();
            given(move |x1| {
                record_type!(slot, x1);
                clorus_interop::never()
            });
            let _: Style = lent_type(slot);
        };
    }

    /// A string passed where Rust takes a `&'static str` is interned: one
    /// copy of each distinct string, whatever calls pass it.
    #[test]
    fn a_static_string_is_one_copy_of_each_distinct_string() {
        use clorus_interop::{interned, Arg};
        installed();
        let pass = |text: &str| -> &'static str {
            let value = text.to_string().into_clorus().unwrap();
            let arg = unsafe { Arg::new(value.borrow().raw(), 1, "debug_bounds") };
            interned(&arg).unwrap()
        };
        let first = pass("row-1");
        let again = pass(&format!("row-{}", 1));
        assert_eq!(first, "row-1");
        assert!(std::ptr::eq(first, again), "the same copy");
        assert!(!std::ptr::eq(first, pass("row-2")));
        // A value that is no string says so, naming the argument.
        let five = 5i64.into_clorus().unwrap();
        let arg = unsafe { Arg::new(five.borrow().raw(), 1, "debug_bounds") };
        assert!(interned(&arg).is_err());
    }

    /// A closure's value is the type its bound fixes: one Clorus converts
    /// to, or a Rust value a handle holds, copied when its type can be,
    /// else taken (gpui's `hover`, given and returning a `StyleRefinement`).
    #[test]
    fn a_closure_returns_the_type_its_bound_fixes() {
        use clorus_interop::{arg_at, Arg, Function, Keyword};
        installed();
        #[derive(Clone, Debug, PartialEq)]
        struct Colour(u32);
        #[derive(Debug, PartialEq)]
        struct Style(&'static str);
        let a: Function = {
            let key = Keyword("a".into()).into_clorus().unwrap();
            let arg = unsafe { Arg::new(key.borrow().raw(), 1, "hover") };
            arg_at::<Function>(&arg).expect("callable")
        };
        let holding = |value: Owned| -> Owned {
            let map: HashMap<Keyword, Owned> = [(Keyword("a".into()), value)].into_iter().collect();
            map.into_clorus().unwrap()
        };
        let number = holding(5i64.into_clorus().unwrap());
        let as_long = |m: &Owned| -> i64 { clorus_interop::called!(a, m.clone()) };
        assert_eq!(as_long(&number), 5);
        let colour = holding((|| clorus_interop::returned!(Colour(9)))().unwrap());
        let as_colour = |m: &Owned| -> Colour { clorus_interop::called!(a, m.clone()) };
        assert_eq!(as_colour(&colour), Colour(9));
        assert_eq!(as_colour(&colour), Colour(9), "a copy: the handle still holds it");
        let style = holding((|| clorus_interop::returned!(Style("hovered")))().unwrap());
        let as_style = |m: &Owned| -> Style { clorus_interop::called!(a, m.clone()) };
        assert_eq!(as_style(&style), Style("hovered"));
        // Taken: a second time is an error, naming the call.
        let raised = clorus_interop::call(|| {
            let _ = as_style(&style);
            unreachable!("raised")
        });
        let message = str_of(val(raised));
        assert!(message.contains("hover: argument 1, a function, returned a value Rust cannot take"), "{message}");
        unsafe { crate::value::clorus_release(val(raised)) };
    }

    /// A handle passed where Rust takes any type it converts from: a copy
    /// of a value of a type that can be copied, the handle still holding
    /// it; else the value itself, as Rust moves it, the handle used up.
    #[test]
    fn a_handle_passed_like_its_type_is_copied_or_moved_as_rust_would() {
        use clorus_interop::Arg;
        installed();
        #[derive(Clone, Debug, PartialEq)]
        struct Colour(u32);
        #[derive(Debug, PartialEq)]
        struct Panel(&'static str);
        let colour = (|| clorus_interop::returned!(Colour(7)))().unwrap();
        let panel = (|| clorus_interop::returned!(Panel("rows")))().unwrap();
        let pass_colour = || -> Result<Colour, clorus_interop::Error> {
            let arg = unsafe { Arg::new(colour.borrow().raw(), 1, "bg") };
            clorus_interop::passed_like!(&arg, || Colour(0))
        };
        assert_eq!(pass_colour().unwrap(), Colour(7));
        assert_eq!(pass_colour().unwrap(), Colour(7), "a copy: the handle still holds it");
        let pass_panel = || -> Result<Panel, clorus_interop::Error> {
            let arg = unsafe { Arg::new(panel.borrow().raw(), 1, "child") };
            clorus_interop::passed_like!(&arg, || Panel(""))
        };
        assert_eq!(pass_panel().unwrap(), Panel("rows"));
        let again = match pass_panel().expect_err("moved: the handle holds it no more") {
            clorus_interop::Error::New { message, .. } => message,
            other => panic!("{other:?}"),
        };
        assert!(again.contains("child") && again.contains("argument 1"), "{again}");
    }

    /// A value used in its call is unwrapped as any value is before it is
    /// walked: a `Result` or `Option` is no list of one, though Rust can
    /// iterate it.
    #[test]
    fn a_value_used_in_its_call_is_unwrapped_before_it_is_walked() {
        installed();
        let names = ["a".to_string(), "b".to_string()];
        let borrowed: Result<(Vec<&str>, i64), Vec<String>> = Ok((names.iter().map(|n| n.as_str()).collect(), 2));
        assert_eq!(printed(&(|| clorus_interop::returned_in_call!(borrowed))().unwrap()), "[[\"a\" \"b\"] 2]");
        let failed: Result<(Vec<&str>, i64), Vec<String>> = Err(vec!["bad".to_string()]);
        let thrown = said((|| clorus_interop::returned_in_call!(failed))().expect_err("an Err throws"));
        assert_eq!(thrown, "[\"bad\"]");
        let n = 7i64;
        assert_eq!(printed(&(|| clorus_interop::returned_in_call!(Some(&n)))().unwrap()), "7");
        assert_eq!(printed(&(|| clorus_interop::returned_in_call!(None::<&i64>))().unwrap()), "nil");
        let items = [1i64, 2];
        assert_eq!(printed(&(|| clorus_interop::returned_in_call!(items.iter()))().unwrap()), "(1 2)");
    }
}
