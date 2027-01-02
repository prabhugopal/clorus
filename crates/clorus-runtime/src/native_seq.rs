//! Seqs implemented in Rust, each a kind of its own, as Clojure's `Repeat`,
//! `Iterate` and `Cycle` are classes of their own: `(repeat n x)` knows its
//! item and how many, `(iterate f x)` calls `f` only for the items reached,
//! `(cycle coll)` walks its collection again and again. All share one value
//! tag, `NativeSeq`, whose value names its kind; the kind gives the
//! interfaces it implements, its class and how it is freed, so another
//! native seq needs no new tag.

use crate::interfaces::{
    IPersistentCollection, IReduceInit, ISeq, Raises, Seqable, ValueType,
};
use crate::value::{clorus_release, Value, ValueTag};
use std::sync::Mutex;

/// A kind of native seq.
pub(crate) struct Kind {
    /// The interfaces it implements.
    pub(crate) ty: &'static dyn ValueType,
    /// Its class's simple name, as `class` gives it.
    pub(crate) class: &'static str,
    /// Frees its data.
    release: unsafe fn(*mut u8),
}

/// What a NativeSeq value points at: its kind and its data.
struct Header {
    kind: &'static Kind,
    data: *mut u8,
}

/// A NativeSeq value of `kind` holding `data`.
fn value<T>(kind: &'static Kind, data: T) -> *mut Value {
    let header = crate::value::small(Header { kind, data: Box::into_raw(Box::new(data)) as *mut u8 });
    Value::from_ptr(ValueTag::NativeSeq, header as *mut u8)
}

unsafe fn header<'a>(this: *mut Value) -> &'a Header {
    unsafe { &*((*this).as_ptr() as *const Header) }
}

/// The kind of the NativeSeq value `this`.
pub(crate) unsafe fn kind_of(this: *mut Value) -> &'static Kind {
    (unsafe { header(this) }).kind
}

/// The data of the NativeSeq value `this`, which is of the kind holding a `T`.
unsafe fn data<'a, T>(this: *mut Value) -> &'a T {
    unsafe { &*(header(this).data as *const T) }
}

unsafe fn release_data<T>(data: *mut u8) {
    drop(unsafe { Box::from_raw(data as *mut T) });
}

/// Free a NativeSeq value's data.
pub(crate) unsafe fn release(val: *mut Value) {
    let h = unsafe { (*val).as_ptr() } as *mut Header;
    unsafe { ((*h).kind.release)((*h).data) };
    unsafe { crate::value::free_small(h) };
}

unsafe fn retained(v: *mut Value) -> *mut Value {
    unsafe { crate::interfaces::retained(v) }
}

/// The function `f` (borrowed) on `args` (borrowed), its result owned.
unsafe fn call(f: *mut Value, args: &[*mut Value]) -> Raises<*mut Value> {
    unsafe { crate::function::call(f, args) }
}

/// Onto any of these seqs, `conj` adds at the front, and `empty` is `()`.
macro_rules! seq_collection {
    ($ty:ty) => {
        impl IPersistentCollection for $ty {
            unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
                unsafe { crate::seq_node::cons_result(item, this) }
            }
            unsafe fn empty(&self, _this: *mut Value) -> Raises<*mut Value> {
                Ok(crate::list::clorus_list_empty())
            }
        }
        impl Seqable for $ty {
            /// Never empty: a seq of itself.
            unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
                Ok(unsafe { retained(this) })
            }
        }
    };
}

// ---------------------------------------------------------------------------
// Repeat
// ---------------------------------------------------------------------------

/// `(repeat x)` or `(repeat n x)`, as Clojure's `Repeat`.
struct Repeat {
    /// How many items, at least 1; None for no end.
    count: Option<u64>,
    val: *mut Value,
}

unsafe impl Send for Repeat {}
unsafe impl Sync for Repeat {}

impl Drop for Repeat {
    fn drop(&mut self) {
        unsafe { clorus_release(self.val) };
    }
}

static REPEAT_KIND: Kind = Kind { ty: &REPEAT, class: "Repeat", release: release_data::<Repeat> };
struct RepeatType;
static REPEAT: RepeatType = RepeatType;

/// A repeat of `count` items (None: endless), or `()` when none.
unsafe fn repeat_value(count: Option<u64>, val: *mut Value) -> *mut Value {
    if count == Some(0) {
        return crate::list::clorus_list_empty();
    }
    value(&REPEAT_KIND, Repeat { count, val: unsafe { retained(val) } })
}

/// `(repeat x)` when `n` is nil, else `(repeat n x)`: `()` when `n` is not
/// positive. Borrows both.
///
/// # Safety
///
/// `n` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_repeat(n: *mut Value, x: *mut Value) -> *mut Value {
    if unsafe { crate::interfaces::is_nil(n) } {
        return unsafe { repeat_value(None, x) };
    }
    let count = match unsafe { crate::arithmetic::num(n) } {
        Ok(crate::arithmetic::Num::Long(n)) => n.max(0) as u64,
        Ok(other) => other.as_f64().max(0.0) as u64,
        Err(e) => return e,
    };
    unsafe { repeat_value(Some(count), x) }
}

impl ValueType for RepeatType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn reducible(&self) -> Option<&dyn IReduceInit> {
        Some(self)
    }
    fn idrop(&self) -> Option<&dyn crate::interfaces::IDrop> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

seq_collection!(RepeatType);

impl crate::interfaces::IObj for RepeatType {
    unsafe fn share(&self, this: *mut Value) -> Raises<*mut Value> {
        let r = unsafe { data::<Repeat>(this) };
        Ok(unsafe { repeat_value(r.count, r.val) })
    }
}

impl ISeq for RepeatType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { retained(data::<Repeat>(this).val) })
    }
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let r = unsafe { data::<Repeat>(this) };
        Ok(match r.count {
            None => unsafe { retained(this) },
            Some(n) => unsafe { repeat_value(Some(n - 1), r.val) },
        })
    }
}

impl crate::interfaces::IDrop for RepeatType {
    /// As Clojure's `Repeat.drop`: an endless repeat is itself.
    unsafe fn drop(&self, this: *mut Value, n: u64) -> Raises<*mut Value> {
        let r = unsafe { data::<Repeat>(this) };
        Ok(match r.count {
            None => unsafe { retained(this) },
            Some(count) if n < count => unsafe { repeat_value(Some(count - n), r.val) },
            Some(_) => Value::nil(),
        })
    }
}

impl IReduceInit for RepeatType {
    unsafe fn reduce(&self, this: *mut Value, f: *mut Value, init: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
        let r = unsafe { data::<Repeat>(this) };
        let mut acc = unsafe { retained(init) };
        let mut i = 0_u64;
        while r.count.is_none_or(|count| i < count) {
            acc = unsafe { crate::function::call_owning_first(f, &[acc, r.val]) }?;
            if reduced(acc) {
                break;
            }
            i += 1;
        }
        Ok(acc)
    }
}

// ---------------------------------------------------------------------------
// Iterate
// ---------------------------------------------------------------------------

/// `(iterate f x)`, as Clojure's `Iterate`: each item is `f` of the one
/// before, called when the item is first reached and then kept.
struct Iterate {
    f: *mut Value,
    /// The item before this one, when this one is `f` of it (null for the
    /// first, which is given).
    prev: *mut Value,
    state: Mutex<IterateState>,
}

struct IterateState {
    /// This item, once computed (null until then).
    seed: *mut Value,
    /// The seq after this item, once made (null until then).
    next: *mut Value,
}

unsafe impl Send for Iterate {}
unsafe impl Sync for Iterate {}

impl Drop for Iterate {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        for v in [self.f, self.prev, state.seed, state.next] {
            if !v.is_null() {
                unsafe { clorus_release(v) };
            }
        }
    }
}

static ITERATE_KIND: Kind = Kind { ty: &ITERATE, class: "Iterate", release: release_data::<Iterate> };
struct IterateType;
static ITERATE: IterateType = IterateType;

/// An iterate of `f` whose item is `seed` (null: `f` of `prev`, not yet
/// computed). Retains what it keeps.
unsafe fn iterate_value(f: *mut Value, prev: *mut Value, seed: *mut Value) -> *mut Value {
    let keep = |v: *mut Value| if v.is_null() { v } else { unsafe { retained(v) } };
    value(&ITERATE_KIND, Iterate { f: unsafe { retained(f) }, prev: keep(prev), state: Mutex::new(IterateState { seed: keep(seed), next: std::ptr::null_mut() }) })
}

/// `(iterate f x)`. Borrows both.
///
/// # Safety
///
/// `f` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_iterate(f: *mut Value, x: *mut Value) -> *mut Value {
    unsafe { iterate_value(f, std::ptr::null_mut(), x) }
}

impl Iterate {
    fn state(&self) -> std::sync::MutexGuard<'_, IterateState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// This item, borrowed: computed by `f` the first time it is asked for.
    /// `f` runs without the lock held; if two threads race, one result is
    /// kept, as Clojure's (unlocked) `Iterate` keeps one.
    unsafe fn seed(&self) -> Raises<*mut Value> {
        let seed = self.state().seed;
        if !seed.is_null() {
            return Ok(seed);
        }
        let computed = unsafe { call(self.f, &[self.prev]) }?;
        let mut state = self.state();
        if state.seed.is_null() {
            state.seed = computed;
        } else {
            unsafe { clorus_release(computed) };
        }
        Ok(state.seed)
    }
}

impl ValueType for IterateType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn reducible(&self) -> Option<&dyn IReduceInit> {
        Some(self)
    }
    fn pending(&self) -> Option<&dyn crate::interfaces::IPending> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

seq_collection!(IterateType);

impl crate::interfaces::IObj for IterateType {
    unsafe fn share(&self, this: *mut Value) -> Raises<*mut Value> {
        let it = unsafe { data::<Iterate>(this) };
        let seed = it.state().seed;
        Ok(unsafe { iterate_value(it.f, it.prev, seed) })
    }
}

impl crate::interfaces::IPending for IterateType {
    unsafe fn is_realized(&self, this: *mut Value) -> bool {
        !unsafe { data::<Iterate>(this) }.state().seed.is_null()
    }
}

impl ISeq for IterateType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        (unsafe { data::<Iterate>(this).seed() }).map(|v| unsafe { retained(v) })
    }
    /// The iterate after this item, made once and kept; its item is not
    /// computed until it is reached.
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let it = unsafe { data::<Iterate>(this) };
        let next = it.state().next;
        if !next.is_null() {
            return Ok(unsafe { retained(next) });
        }
        let seed = unsafe { it.seed() }?;
        let made = unsafe { iterate_value(it.f, seed, std::ptr::null_mut()) };
        let mut state = it.state();
        if state.next.is_null() {
            state.next = made;
        } else {
            unsafe { clorus_release(made) };
        }
        Ok(unsafe { retained(state.next) })
    }
}

impl IReduceInit for IterateType {
    /// As Clojure's `Iterate.reduce`: `f` called afresh for each item
    /// reached, until `rf` returns a reduced value.
    unsafe fn reduce(&self, this: *mut Value, rf: *mut Value, init: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
        let it = unsafe { data::<Iterate>(this) };
        let mut v = unsafe { retained(it.seed()?) };
        let mut acc = match unsafe { call(rf, &[init, v]) } {
            Ok(acc) => acc,
            Err(e) => {
                unsafe { clorus_release(v) };
                return Err(e);
            }
        };
        while !reduced(acc) {
            let next = unsafe { call(it.f, &[v]) };
            unsafe { clorus_release(v) };
            v = match next {
                Ok(v) => v,
                Err(e) => {
                    unsafe { clorus_release(acc) };
                    return Err(e);
                }
            };
            let next = unsafe { crate::function::call_owning_first(rf, &[acc, v]) };
            acc = match next {
                Ok(acc) => acc,
                Err(e) => {
                    unsafe { clorus_release(v) };
                    return Err(e);
                }
            };
        }
        unsafe { clorus_release(v) };
        Ok(acc)
    }
}

// ---------------------------------------------------------------------------
// Cycle
// ---------------------------------------------------------------------------

/// `(cycle coll)` of a non-empty coll, as Clojure's `Cycle`: its items over
/// and over, the seq of them (`all`) walked again at each end.
struct Cycle {
    /// The seq of the collection's items.
    all: *mut Value,
    /// The seq whose `next` this one's items start at (null for the first,
    /// which starts at `all`).
    prev: *mut Value,
    state: Mutex<CycleState>,
}

struct CycleState {
    /// The seq this one's items start at, once found (null until then).
    current: *mut Value,
    /// The cycle after this item, once made (null until then).
    next: *mut Value,
}

unsafe impl Send for Cycle {}
unsafe impl Sync for Cycle {}

impl Drop for Cycle {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        for v in [self.all, self.prev, state.current, state.next] {
            if !v.is_null() {
                unsafe { clorus_release(v) };
            }
        }
    }
}

static CYCLE_KIND: Kind = Kind { ty: &CYCLE, class: "Cycle", release: release_data::<Cycle> };
struct CycleType;
static CYCLE: CycleType = CycleType;

unsafe fn cycle_value(all: *mut Value, prev: *mut Value, current: *mut Value) -> *mut Value {
    let keep = |v: *mut Value| if v.is_null() { v } else { unsafe { retained(v) } };
    value(&CYCLE_KIND, Cycle { all: unsafe { retained(all) }, prev: keep(prev), state: Mutex::new(CycleState { current: keep(current), next: std::ptr::null_mut() }) })
}

/// `(cycle coll)` of the non-empty seq `s`, as Clojure's `Cycle/create`.
/// Borrows `s`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_cycle(s: *mut Value) -> *mut Value {
    unsafe { cycle_value(s, std::ptr::null_mut(), s) }
}

impl Cycle {
    fn state(&self) -> std::sync::MutexGuard<'_, CycleState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The seq this one's items start at, borrowed: `prev`'s next, or `all`
    /// again at the end, found the first time it is asked for.
    unsafe fn current(&self) -> Raises<*mut Value> {
        let current = self.state().current;
        if !current.is_null() {
            return Ok(current);
        }
        let next = unsafe { crate::interfaces::next(self.prev) }?;
        let found = if unsafe { crate::interfaces::is_nil(next) } {
            unsafe { clorus_release(next) };
            unsafe { retained(self.all) }
        } else {
            next
        };
        let mut state = self.state();
        if state.current.is_null() {
            state.current = found;
        } else {
            unsafe { clorus_release(found) };
        }
        Ok(state.current)
    }
}

impl ValueType for CycleType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn reducible(&self) -> Option<&dyn IReduceInit> {
        Some(self)
    }
    fn pending(&self) -> Option<&dyn crate::interfaces::IPending> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

seq_collection!(CycleType);

impl crate::interfaces::IObj for CycleType {
    unsafe fn share(&self, this: *mut Value) -> Raises<*mut Value> {
        let c = unsafe { data::<Cycle>(this) };
        let current = c.state().current;
        Ok(unsafe { cycle_value(c.all, c.prev, current) })
    }
}

impl crate::interfaces::IPending for CycleType {
    unsafe fn is_realized(&self, this: *mut Value) -> bool {
        !unsafe { data::<Cycle>(this) }.state().current.is_null()
    }
}

impl ISeq for CycleType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        let current = unsafe { data::<Cycle>(this).current() }?;
        unsafe { crate::interfaces::first(current) }
    }
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let c = unsafe { data::<Cycle>(this) };
        let next = c.state().next;
        if !next.is_null() {
            return Ok(unsafe { retained(next) });
        }
        let current = unsafe { c.current() }?;
        let made = unsafe { cycle_value(c.all, current, std::ptr::null_mut()) };
        let mut state = c.state();
        if state.next.is_null() {
            state.next = made;
        } else {
            unsafe { clorus_release(made) };
        }
        Ok(unsafe { retained(state.next) })
    }
}

impl IReduceInit for CycleType {
    /// As Clojure's `Cycle.reduce`: the items in order, from `all` again at
    /// each end, until `rf` returns a reduced value.
    unsafe fn reduce(&self, this: *mut Value, rf: *mut Value, init: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
        let c = unsafe { data::<Cycle>(this) };
        let mut s = unsafe { retained(c.current()?) };
        let mut acc = unsafe { retained(init) };
        loop {
            // The call takes the accumulator's reference.
            let step = match unsafe { crate::interfaces::first(s) } {
                Ok(item) => {
                    let out = unsafe { crate::function::call_owning_first(rf, &[acc, item]) };
                    unsafe { clorus_release(item) };
                    out
                }
                Err(e) => {
                    unsafe { clorus_release(acc) };
                    Err(e)
                }
            };
            acc = match step {
                Ok(acc) => acc,
                Err(e) => {
                    unsafe { clorus_release(s) };
                    return Err(e);
                }
            };
            if reduced(acc) {
                unsafe { clorus_release(s) };
                return Ok(acc);
            }
            let next = unsafe { crate::interfaces::next(s) };
            unsafe { clorus_release(s) };
            s = match next {
                Ok(n) if unsafe { crate::interfaces::is_nil(n) } => {
                    unsafe { clorus_release(n) };
                    unsafe { retained(c.all) }
                }
                Ok(n) => n,
                Err(e) => {
                    unsafe { clorus_release(acc) };
                    return Err(e);
                }
            };
        }
    }
}

// ---------------------------------------------------------------------------
// The items of a Rust iterator
// ---------------------------------------------------------------------------

/// The items of a Rust iterator (a handle), as Clojure's `iterator-seq`:
/// each taken from the iterator once, when first reached, and kept, so the
/// seq is a value however often it is walked.
struct RustItems {
    /// The iterator, a handle.
    handle: *mut Value,
    /// Takes its next item (see `crate::bridge::items_after`).
    step: clorus_interop::MethodFn,
    /// This item.
    item: *mut Value,
    /// The seq after this item, once made (null until then).
    next: Mutex<*mut Value>,
}

unsafe impl Send for RustItems {}
unsafe impl Sync for RustItems {}

impl Drop for RustItems {
    fn drop(&mut self) {
        let next = *self.next.get_mut().unwrap_or_else(|e| e.into_inner());
        for v in [self.handle, self.item, next] {
            if !v.is_null() {
                unsafe { clorus_release(v) };
            }
        }
    }
}

static RUST_ITEMS_KIND: Kind = Kind { ty: &RUST_ITEMS, class: "IteratorSeq", release: release_data::<RustItems> };
struct RustItemsType;
static RUST_ITEMS: RustItemsType = RustItemsType;

/// The items of the iterator `handle` (borrowed, retained), the first
/// `item` (taken), the rest taken by `step` when reached.
pub(crate) unsafe fn rust_items(handle: *mut Value, step: clorus_interop::MethodFn, item: *mut Value) -> *mut Value {
    value(&RUST_ITEMS_KIND, RustItems { handle: unsafe { retained(handle) }, step, item, next: Mutex::new(std::ptr::null_mut()) })
}

impl ValueType for RustItemsType {
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

seq_collection!(RustItemsType);

impl ISeq for RustItemsType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { retained(data::<RustItems>(this).item) })
    }

    /// The items after this one, taken from the iterator the first time
    /// they are asked for: under the lock, as the iterator gives each item
    /// once.
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let items = unsafe { data::<RustItems>(this) };
        let mut next = items.next.lock().unwrap_or_else(|e| e.into_inner());
        if next.is_null() {
            *next = unsafe { crate::bridge::items_after(items.handle, items.step) }?;
        }
        Ok(unsafe { retained(*next) })
    }
}
