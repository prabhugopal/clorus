//! Clojure's LongRange: `(range start end step)` of longs, as a value that
//! knows its count and computes each item, instead of a chain of lazy
//! cells. `count` and `nth` take constant time and `reduce` is a counting
//! loop; walked as a seq, each `rest` is a range one shorter.

use crate::interfaces::{Counted, IPersistentCollection, ISeq, Indexed, Raises, Seqable, ValueType};
use crate::value::{Value, ValueTag};

pub(crate) struct LongRange {
    start: i64,
    step: i64,
    /// How many items; never 0 (an empty range is the empty list).
    count: u64,
}

impl LongRange {
    /// The item at `index` (below `count`), which fits a long: it lies
    /// between `start` and the range's end.
    fn item(&self, index: u64) -> i64 {
        (self.start as i128 + index as i128 * self.step as i128) as i64
    }

    /// A range value of `count` items from `start`, or the empty list.
    fn value(start: i64, step: i64, count: u64) -> *mut Value {
        if count == 0 {
            return crate::list::clorus_list_empty();
        }
        Value::from_ptr(ValueTag::Range, crate::value::small(LongRange { start, step, count }) as *mut u8)
    }
}

/// The range a Range value is, borrowed.
unsafe fn range_of<'a>(this: *mut Value) -> &'a LongRange {
    unsafe { &*((*this).as_ptr() as *const LongRange) }
}

/// Free a Range value's range.
pub(crate) unsafe fn release(val: *mut Value) {
    unsafe { crate::value::free_small((*val).as_ptr() as *mut LongRange) };
}

/// `(range start end step)` of three longs and a step that is not 0, as
/// Clojure's `LongRange/create`: the empty list when it has no items.
/// Borrows its arguments.
///
/// # Safety
///
/// `start`, `end` and `step` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_long_range(start: *mut Value, end: *mut Value, step: *mut Value) -> *mut Value {
    let (start, end, step) = unsafe { (crate::value::long_of(start), crate::value::long_of(end), crate::value::long_of(step)) };
    // The count, in 128 bits so no difference overflows.
    let (span, by) = if step > 0 { (end as i128 - start as i128, step as i128) } else { (start as i128 - end as i128, -(step as i128)) };
    let count = if span <= 0 { 0 } else { (span + by - 1) / by };
    match u64::try_from(count) {
        Ok(count) => LongRange::value(start, step, count),
        Err(_) => crate::error::raise(crate::error::Kind::Arithmetic, "integer overflow"),
    }
}

/// The items of the range `this` from `from` on, as `reduce` takes them:
/// `f` (borrowed) on the accumulator and each item, until it returns a
/// reduced value. See `crate::interfaces::IReduceInit`.
unsafe fn reduce_from(
    r: &LongRange,
    from: u64,
    f: *mut Value,
    init: *mut Value,
    reduced: &dyn Fn(*mut Value) -> bool,
) -> Raises<*mut Value> {
    let mut acc = unsafe { crate::interfaces::retained(init) };
    for index in from..r.count {
        let item = Value::long(r.item(index));
        let next = unsafe { crate::function::call(f, &[acc, item]) };
        unsafe { crate::value::clorus_release(item) };
        unsafe { crate::value::clorus_release(acc) };
        acc = next?;
        if reduced(acc) {
            break;
        }
    }
    Ok(acc)
}

// ---------------------------------------------------------------------------
// Interfaces (see crate::interfaces)
// ---------------------------------------------------------------------------

pub(crate) struct RangeType;
pub(crate) static RANGE: RangeType = RangeType;

impl ValueType for RangeType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn iseq(&self) -> Option<&dyn ISeq> {
        Some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn indexed(&self) -> Option<&dyn Indexed> {
        Some(self)
    }
    fn collection(&self) -> Option<&dyn IPersistentCollection> {
        Some(self)
    }
    fn reducible(&self) -> Option<&dyn crate::interfaces::IReduceInit> {
        Some(self)
    }
    fn chunked(&self) -> Option<&dyn crate::interfaces::IChunkedSeq> {
        Some(self)
    }
    fn idrop(&self) -> Option<&dyn crate::interfaces::IDrop> {
        Some(self)
    }
    fn sequential(&self) -> bool {
        true
    }
}

/// The items a range's chunk holds, as Clojure's `LongChunk`.
const CHUNK_SIZE: u64 = 32;

impl crate::interfaces::IChunkedSeq for RangeType {
    unsafe fn chunked_first(&self, this: *mut Value) -> Raises<*mut Value> {
        let r = unsafe { range_of(this) };
        Ok(crate::chunk::of_items((0..r.count.min(CHUNK_SIZE)).map(|i| Value::long(r.item(i))).collect()))
    }
    unsafe fn chunked_more(&self, this: *mut Value) -> Raises<*mut Value> {
        let r = unsafe { range_of(this) };
        if r.count <= CHUNK_SIZE {
            return Ok(crate::list::clorus_list_empty());
        }
        Ok(LongRange::value(r.item(CHUNK_SIZE), r.step, r.count - CHUNK_SIZE))
    }
}

impl crate::interfaces::IDrop for RangeType {
    unsafe fn drop(&self, this: *mut Value, n: u64) -> Raises<*mut Value> {
        let r = unsafe { range_of(this) };
        Ok(if n < r.count { LongRange::value(r.item(n), r.step, r.count - n) } else { Value::nil() })
    }
}

impl crate::interfaces::IObj for RangeType {
    unsafe fn share(&self, this: *mut Value) -> Raises<*mut Value> {
        let r = unsafe { range_of(this) };
        Ok(LongRange::value(r.start, r.step, r.count))
    }
}

impl Seqable for RangeType {
    /// A range is a seq of itself: it is never empty.
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(unsafe { crate::interfaces::retained(this) })
    }
}

impl ISeq for RangeType {
    unsafe fn first(&self, this: *mut Value) -> Raises<*mut Value> {
        Ok(Value::long(unsafe { range_of(this) }.start))
    }
    unsafe fn more(&self, this: *mut Value) -> Raises<*mut Value> {
        let r = unsafe { range_of(this) };
        Ok(LongRange::value(r.item(1.min(r.count)), r.step, r.count - 1))
    }
}

impl Counted for RangeType {
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        i64::try_from(unsafe { range_of(this) }.count).map_err(|_| crate::error::raise(crate::error::Kind::Arithmetic, "integer overflow"))
    }
}

impl Indexed for RangeType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        let r = unsafe { range_of(this) };
        Ok(u64::try_from(index).ok().filter(|&i| i < r.count).map(|i| Value::long(r.item(i))))
    }
}

impl IPersistentCollection for RangeType {
    /// Onto a seq, conj adds at the front.
    unsafe fn conj(&self, this: *mut Value, item: *mut Value) -> Raises<*mut Value> {
        unsafe { crate::seq_node::cons_result(item, this) }
    }
    unsafe fn empty(&self, _this: *mut Value) -> Raises<*mut Value> {
        Ok(crate::list::clorus_list_empty())
    }
}

impl crate::interfaces::IReduceInit for RangeType {
    unsafe fn reduce(&self, this: *mut Value, f: *mut Value, init: *mut Value, reduced: &dyn Fn(*mut Value) -> bool) -> Raises<*mut Value> {
        unsafe { reduce_from(range_of(this), 0, f, init, reduced) }
    }
}
