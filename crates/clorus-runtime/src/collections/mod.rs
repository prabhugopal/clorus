//! The collection operations of `clojure.core`, for compiled code: each a
//! C-ABI wrapper over the one implementation in `crate::interfaces`, which
//! dispatches on the interfaces a value implements. Every function borrows
//! its arguments and returns an owned value; an exception value is raised.

use crate::interfaces::{self, Raises};
use crate::value::{Value, ValueTag};

pub mod in_place;
pub mod map_ops;
pub mod sorted;

pub use map_ops::*;

/// The value, or the exception raised computing it.
fn raised(result: Raises<*mut Value>) -> *mut Value {
    result.unwrap_or_else(|exception| exception)
}

/// The value found, nil when there is none, or the exception raised.
fn found(result: Raises<Option<*mut Value>>) -> *mut Value {
    match result {
        Ok(found) => found.unwrap_or_else(Value::nil),
        Err(exception) => exception,
    }
}

/// The map entry `[k v]`, Clojure's MapEntry: a vector of the two, which
/// `key` and `val` take. Borrows `k` and `v`.
pub(crate) unsafe fn map_entry(k: *mut Value, v: *mut Value) -> *mut Value {
    let entry = clorus_vector_of([k, v].as_ptr(), 2);
    crate::value::header_of(entry).flags.fetch_or(crate::value::HEADER_MAP_ENTRY, std::sync::atomic::Ordering::Release);
    entry
}

/// `(clojure.lang.MapEntry. k v)`.
///
/// # Safety
///
/// `k` and `v` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_entry(k: *mut Value, v: *mut Value) -> *mut Value {
    unsafe { map_entry(k, v) }
}

/// `(map-entry? x)`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_entry_q(x: *mut Value) -> *mut Value {
    Value::boolean(!x.is_null() && unsafe { crate::value::header_of(x).is_map_entry() })
}

/// `(find coll key)`. Borrows both.
///
/// # Safety
///
/// `coll` and `key` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_find(coll: *mut Value, key: *mut Value) -> *mut Value {
    unsafe { crate::interfaces::find(coll, key).unwrap_or_else(|e| e) }
}

/// The map a map pattern destructures `x` as (see
/// `interfaces::destructuring_map`). Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_destructuring_map(x: *mut Value) -> *mut Value {
    unsafe { crate::interfaces::destructuring_map(x).unwrap_or_else(|e| e) }
}

/// `(seq-to-map-for-destructuring s)`. Borrows `s`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_seq_to_map(s: *mut Value) -> *mut Value {
    unsafe { crate::interfaces::seq_to_map(s).unwrap_or_else(|e| e) }
}

/// `(assoc coll k v)`.
///
/// # Safety
///
/// `coll`, `k` and `v` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_assoc(coll: *mut Value, k: *mut Value, v: *mut Value) -> *mut Value {
    unsafe { crate::value::keeping_meta(coll, raised(interfaces::assoc(coll, k, v))) }
}

/// `(get coll key)`.
///
/// # Safety
///
/// `coll` and `key` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_get(coll: *mut Value, key: *mut Value) -> *mut Value {
    unsafe { found(interfaces::get(coll, key)) }
}

/// `(get coll key not-found)`: `not_found` only when `key` is absent; a key
/// mapped to nil is present.
///
/// # Safety
///
/// `coll`, `key` and `not_found` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_get_or(coll: *mut Value, key: *mut Value, not_found: *mut Value) -> *mut Value {
    unsafe {
        let not_found = if not_found.is_null() { Value::nil() } else { not_found };
        raised(interfaces::get_or(coll, key, not_found))
    }
}

/// `(contains? coll key)`.
///
/// # Safety
///
/// `coll` and `key` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_contains(coll: *mut Value, key: *mut Value) -> *mut Value {
    unsafe { interfaces::contains(coll, key).map_or_else(|exception| exception, Value::boolean) }
}

/// An index for `nth`: a number's integer part, as Clojure's `intCast`.
unsafe fn nth_index(index: *mut Value) -> Raises<i64> {
    match if index.is_null() { ValueTag::Nil } else { crate::value::tag_of(index) } {
        ValueTag::Long => Ok(crate::value::long_of(index)),
        ValueTag::Double => Ok((*index).as_double() as i64),
        _ => Err(crate::protocols::cast_error(index, "java.lang.Number")),
    }
}

/// `(nth coll index)`: past the end is an error, except in nil.
///
/// # Safety
///
/// `coll` and `index` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_nth_value(coll: *mut Value, index: *mut Value) -> *mut Value {
    unsafe {
        let index = match nth_index(index) {
            Ok(index) => index,
            Err(exception) => return exception,
        };
        match interfaces::nth(coll, index) {
            Ok(Some(item)) => item,
            Ok(None) if interfaces::is_nil(coll) => Value::nil(),
            Ok(None) => match interfaces::count(coll) {
                Ok(count) => crate::error::index(index as i64, count),
                Err(exception) => exception,
            },
            Err(exception) => exception,
        }
    }
}

/// `(nth coll index not-found)`.
///
/// # Safety
///
/// `coll`, `index` and `not_found` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_nth_or(coll: *mut Value, index: *mut Value, not_found: *mut Value) -> *mut Value {
    unsafe {
        raised(nth_index(index).and_then(|i| interfaces::nth_or(coll, i, not_found)))
    }
}

/// The item at `index` of a collection the runtime built (an argument
/// vector, say), or nil past its end.
pub(crate) fn clorus_nth(coll: *mut Value, index: i64) -> *mut Value {
    unsafe { found(interfaces::nth(coll, index)) }
}

/// `(seqable? x)`: can `seq` be called on `x`?
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_seqable(x: *mut Value) -> *mut Value {
    Value::boolean(unsafe { interfaces::type_of(x).seqable().is_some() })
}

/// `(seq coll)`.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_seq(coll: *mut Value) -> *mut Value {
    unsafe { raised(interfaces::seq(coll)) }
}

/// `(first coll)`.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_first(coll: *mut Value) -> *mut Value {
    unsafe { raised(interfaces::first(coll)) }
}

/// `(rest coll)`.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_rest(coll: *mut Value) -> *mut Value {
    unsafe { raised(interfaces::rest(coll)) }
}

/// `(last coll)`.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_last(coll: *mut Value) -> *mut Value {
    unsafe { raised(interfaces::last(coll)) }
}

/// `(count coll)`.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_count_value(coll: *mut Value) -> *mut Value {
    unsafe { interfaces::count(coll).map_or_else(|exception| exception, Value::long) }
}

/// The count of a collection the compiler or runtime built (an argument
/// vector, say), as a machine integer.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_count(coll: *mut Value) -> i64 {
    unsafe {
        interfaces::count(coll).unwrap_or_else(|exception| {
            crate::value::clorus_release(exception);
            0
        })
    }
}

/// `(empty coll)`.
///
/// # Safety
///
/// `coll` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_empty(coll: *mut Value) -> *mut Value {
    unsafe { raised(interfaces::empty(coll)) }
}

/// `(conj coll x)`.
///
/// # Safety
///
/// `coll` and `elem` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_conj(coll: *mut Value, elem: *mut Value) -> *mut Value {
    unsafe { crate::value::keeping_meta(coll, raised(interfaces::conj(coll, elem))) }
}

/// The `count` values at `items`, borrowed. Null `items` is no values.
unsafe fn items<'a>(items: *const *mut Value, count: u32) -> &'a [*mut Value] {
    if items.is_null() || count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(items, count as usize)
    }
}

/// Start from `empty` and add each group of `width` items with `add`,
/// releasing each intermediate collection.
unsafe fn build_from(
    empty: *mut Value,
    values: &[*mut Value],
    width: usize,
    add: impl Fn(*mut Value, &[*mut Value]) -> *mut Value,
) -> *mut Value {
    values.chunks_exact(width).fold(empty, |collection, group| {
        let next = add(collection, group);
        crate::value::clorus_release(collection);
        next
    })
}

/// A vector of the `count` values at `items`, in order: a vector literal.
/// Borrows the values.
///
/// # Safety
///
/// `values` points to `count` live values, borrowed; it may be null when `count` is 0.
#[no_mangle]
pub unsafe extern "C" fn clorus_vector_of(values: *const *mut Value, count: u32) -> *mut Value {
    unsafe {
        let vector = crate::vector::PersistentVector::from_slice(items(values, count));
        Value::from_ptr(ValueTag::Vector, vector as *mut u8)
    }
}

/// A list of the `count` values at `items`, in order: `(list ...)`. Borrows
/// them.
///
/// # Safety
///
/// `values` points to `count` live values, borrowed; it may be null when `count` is 0.
#[no_mangle]
pub unsafe extern "C" fn clorus_list_of(values: *const *mut Value, count: u32) -> *mut Value {
    unsafe {
        let reversed: Vec<*mut Value> = items(values, count).iter().rev().copied().collect();
        build_from(crate::list::clorus_list_empty(), &reversed, 1, |list, item| {
            crate::list::clorus_list_cons(list, item[0])
        })
    }
}

/// A set of the `count` values at `items`: a set literal. Borrows them.
///
/// # Safety
///
/// `values` points to `count` live values, borrowed; it may be null when `count` is 0.
#[no_mangle]
pub unsafe extern "C" fn clorus_set_of(values: *const *mut Value, count: u32) -> *mut Value {
    unsafe {
        build_from(crate::set::clorus_set_empty(), items(values, count), 1, |set, item| {
            crate::set::clorus_set_conj(set, item[0])
        })
    }
}

/// A map of the `count` key-value pairs at `items` (keys and values
/// alternating): a map literal. Borrows them.
///
/// # Safety
///
/// `values` points to `count` live values, keys and values alternating, borrowed; it may be
/// null when `count` is 0.
#[no_mangle]
pub unsafe extern "C" fn clorus_map_of(values: *const *mut Value, count: u32) -> *mut Value {
    unsafe {
        build_from(crate::map::clorus_map_empty(), items(values, count * 2), 2, |map, entry| {
            crate::map::clorus_map_assoc(map, entry[0], entry[1])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nth_vector() {
        unsafe {
            let vec = crate::vector::clorus_vector_empty();
            let val1 = Value::double(1.0);
            let val2 = Value::double(2.0);
            let val3 = Value::double(3.0);

            let vec1 = crate::vector::clorus_vector_conj(vec, val1);
            let vec2 = crate::vector::clorus_vector_conj(vec1, val2);
            let vec3 = crate::vector::clorus_vector_conj(vec2, val3);

            let result = clorus_nth(vec3, 1);
            assert_eq!((*result).as_double(), 2.0);

            crate::value::clorus_release(result);
            crate::value::clorus_release(vec);
            crate::value::clorus_release(vec1);
            crate::value::clorus_release(vec2);
            crate::value::clorus_release(vec3);
        }
    }

    #[test]
    fn test_first_vector() {
        unsafe {
            let vec = crate::vector::clorus_vector_empty();
            let val1 = Value::double(42.0);
            let vec1 = crate::vector::clorus_vector_conj(vec, val1);

            let result = clorus_first(vec1);
            assert_eq!((*result).as_double(), 42.0);

            crate::value::clorus_release(result);
            crate::value::clorus_release(vec);
            crate::value::clorus_release(vec1);
        }
    }

    #[test]
    fn test_last_vector() {
        unsafe {
            let vec = crate::vector::clorus_vector_empty();
            let val1 = Value::double(1.0);
            let val2 = Value::double(2.0);
            let val3 = Value::double(99.0);

            let vec1 = crate::vector::clorus_vector_conj(vec, val1);
            let vec2 = crate::vector::clorus_vector_conj(vec1, val2);
            let vec3 = crate::vector::clorus_vector_conj(vec2, val3);

            let result = clorus_last(vec3);
            assert_eq!((*result).as_double(), 99.0);

            crate::value::clorus_release(result);
            crate::value::clorus_release(vec);
            crate::value::clorus_release(vec1);
            crate::value::clorus_release(vec2);
            crate::value::clorus_release(vec3);
        }
    }

    #[test]
    fn test_count_vector() {
        let vec = crate::vector::clorus_vector_empty();
        let val1 = Value::double(1.0);
        let val2 = Value::double(2.0);

        assert_eq!(unsafe { clorus_count(vec) }, 0);

        let vec1 = unsafe { crate::vector::clorus_vector_conj(vec, val1) };
        assert_eq!(unsafe { clorus_count(vec1) }, 1);

        let vec2 = unsafe { crate::vector::clorus_vector_conj(vec1, val2) };
        assert_eq!(unsafe { clorus_count(vec2) }, 2);

        unsafe { crate::value::clorus_release(vec) };
        unsafe { crate::value::clorus_release(vec1) };
        unsafe { crate::value::clorus_release(vec2) };
    }

    #[test]
    fn test_vector_rest_uses_a_non_copying_sequence_cursor() {
        unsafe {
            let vector = crate::vector::clorus_vector_empty();
            let one = Value::double(1.0);
            let vector1 = crate::vector::clorus_vector_conj(vector, one);
            let two = Value::double(2.0);
            let vector2 = crate::vector::clorus_vector_conj(vector1, two);
            let three = Value::double(3.0);
            let vector3 = crate::vector::clorus_vector_conj(vector2, three);
            crate::value::clorus_release(one);
            crate::value::clorus_release(two);
            crate::value::clorus_release(three);

            let rest1 = clorus_rest(vector3);
            assert_eq!(crate::value::tag_of(rest1), ValueTag::VectorSeq);
            assert_eq!(clorus_count(rest1), 2);
            let first = clorus_first(rest1);
            assert_eq!((*first).as_double(), 2.0);
            crate::value::clorus_release(first);

            let rest2 = clorus_rest(rest1);
            assert_eq!(crate::value::tag_of(rest2), ValueTag::VectorSeq);
            let last_item = clorus_nth(rest2, 0);
            assert_eq!((*last_item).as_double(), 3.0);
            crate::value::clorus_release(last_item);
            let last = clorus_last(rest2);
            assert_eq!((*last).as_double(), 3.0);
            crate::value::clorus_release(last);

            crate::value::clorus_release(rest2);
            crate::value::clorus_release(rest1);
            crate::value::clorus_release(vector);
            crate::value::clorus_release(vector1);
            crate::value::clorus_release(vector2);
            crate::value::clorus_release(vector3);
        }
    }

    #[test]
    fn test_seq_of_non_empty_vector_is_a_cursor() {
        unsafe {
            let vec = crate::vector::clorus_vector_empty();
            let vec1 = crate::vector::clorus_vector_conj(vec, Value::double(1.0));
            let vec2 = crate::vector::clorus_vector_conj(vec1, Value::double(2.0));

            // A cursor into the vector, not a copy of it.
            let seq = clorus_seq(vec2);
            assert_eq!(crate::value::header_of(seq).tag(), ValueTag::VectorSeq);
            assert_eq!(clorus_count(seq), 2);

            let first = clorus_first(seq);
            assert_eq!((*first).as_double(), 1.0);
            crate::value::clorus_release(first);
            crate::value::clorus_release(seq);

            let empty_seq = clorus_seq(vec);
            assert_eq!(crate::value::header_of(empty_seq).tag(), ValueTag::Nil);
            crate::value::clorus_release(empty_seq);
            crate::value::clorus_release(vec);
            crate::value::clorus_release(vec1);
            crate::value::clorus_release(vec2);
        }
    }

    #[test]
    fn test_string_sequence_uses_unicode_scalar_characters() {
        unsafe {
            let string = Value::string("aλ");
            assert_eq!(clorus_count(string), 2);

            let first = clorus_first(string);
            assert_eq!(crate::value::tag_of(first), ValueTag::Char);
            assert_eq!((*first).as_char(), 'a');
            crate::value::clorus_release(first);

            let second = clorus_nth(string, 1);
            assert_eq!((*second).as_char(), 'λ');
            crate::value::clorus_release(second);

            let seq = clorus_seq(string);
            assert_eq!(crate::value::tag_of(seq), ValueTag::List);
            let seq_second = clorus_nth(seq, 1);
            assert_eq!((*seq_second).as_char(), 'λ');
            crate::value::clorus_release(seq_second);
            crate::value::clorus_release(seq);
            crate::value::clorus_release(string);
        }
    }

    #[test]
    fn test_empty_preserves_persistent_collection_kind() {
        unsafe {
            let string = Value::string("clorus");
            let empty_string = clorus_empty(string);
            assert_eq!(crate::value::header_of(empty_string).tag(), ValueTag::Nil);

            let vector = crate::vector::clorus_vector_empty();
            let empty_vector = clorus_empty(vector);
            assert_eq!(crate::value::header_of(empty_vector).tag(), ValueTag::Vector);
            assert_eq!(clorus_count(empty_vector), 0);

            crate::value::clorus_release(string);
            crate::value::clorus_release(empty_string);
            crate::value::clorus_release(vector);
            crate::value::clorus_release(empty_vector);
        }
    }

    #[test]
    fn test_get_map() {
        unsafe {
            let map = crate::map::clorus_map_empty();
            let key = crate::keyword::clorus_keyword(c"name".as_ptr());
            let val = Value::string("Alice");

            let map1 = crate::map::clorus_map_assoc(map, key, val);

            let result = clorus_get(map1, key);
            assert!(!result.is_null());
            assert_eq!(crate::value::header_of(result).tag(), ValueTag::String);

            crate::value::clorus_release(result);
            crate::value::clorus_release(key);
            crate::value::clorus_release(map);
            crate::value::clorus_release(map1);
        }
    }

    #[test]
    fn test_get_or_distinguishes_missing_from_present_nil_map_entry() {
        unsafe {
            let map = crate::map::clorus_map_empty();
            let present_key = Value::long(1);
            let absent_key = Value::long(2);
            let nil_value = Value::nil();
            let fallback = Value::long(99);
            let populated = crate::map::clorus_map_assoc(map, present_key, nil_value);

            let present = clorus_get_or(populated, present_key, fallback);
            assert_eq!(crate::value::header_of(present).tag(), ValueTag::Nil);

            let missing = clorus_get_or(populated, absent_key, fallback);
            assert_eq!(crate::value::long_of(missing), 99);

            crate::value::clorus_release(present);
            crate::value::clorus_release(missing);
            crate::value::clorus_release(populated);
            crate::value::clorus_release(map);
            crate::value::clorus_release(present_key);
            crate::value::clorus_release(absent_key);
            crate::value::clorus_release(nil_value);
            crate::value::clorus_release(fallback);
        }
    }
}
