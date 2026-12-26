//! Ordering, as Clojure's `compare` (`clojure.lang.Util/compare`).
//!
//! - nil is less than everything else.
//! - Numbers compare by value: longs exactly, otherwise as doubles (NaN
//!   compares equal to everything, as Clojure's `Numbers/compare` finds
//!   neither less nor greater).
//! - Strings, symbols, keywords and characters compare as Java's
//!   `compareTo`: the difference of the first differing UTF-16 code units,
//!   else of the lengths (`(compare "a" "c")` is -2). Symbols and keywords
//!   without a namespace come first, then by namespace, then by name.
//! - Booleans: false before true.
//! - Vectors: the shorter first, else element by element.
//! - A value of one kind compared with another, or a list, map, set or
//!   record, is Clojure's cast error.
//!
//! [`compare`] is what `compare`, `sort` and the sorted collections use;
//! [`compare_with`] calls a comparator function as Clojure calls one.

use crate::value::{Value, ValueTag};
use std::cmp::Ordering;

/// Java's `String.compareTo`: UTF-16 code units.
fn compare_text(a: &str, b: &str) -> i64 {
    let mut a_units = a.encode_utf16();
    let mut b_units = b.encode_utf16();
    let (mut a_len, mut b_len) = (0i64, 0i64);
    loop {
        match (a_units.next(), b_units.next()) {
            (Some(x), Some(y)) if x != y => return x as i64 - y as i64,
            (Some(_), Some(_)) => {
                a_len += 1;
                b_len += 1;
            }
            (Some(_), None) => return a_len + 1 + a_units.count() as i64 - b_len,
            (None, Some(_)) => return a_len - (b_len + 1 + b_units.count() as i64),
            (None, None) => return 0,
        }
    }
}

/// Clojure's `Symbol.compareTo`, on the `ns/name` text of a symbol or
/// keyword.
fn compare_named(a: &str, b: &str) -> i64 {
    fn split(s: &str) -> (Option<&str>, &str) {
        match s.split_once('/') {
            Some((ns, name)) if !ns.is_empty() && !name.is_empty() => (Some(ns), name),
            _ => (None, s),
        }
    }
    if a == b {
        return 0;
    }
    match (split(a), split(b)) {
        ((None, _), (Some(_), _)) => -1,
        ((Some(_), _), (None, _)) => 1,
        ((Some(ans), aname), (Some(bns), bname)) => match compare_text(ans, bns) {
            0 => compare_text(aname, bname),
            c => c,
        },
        ((None, aname), (None, bname)) => compare_text(aname, bname),
    }
}

fn sign(ordering: Option<Ordering>) -> i64 {
    match ordering {
        Some(Ordering::Less) => -1,
        Some(Ordering::Greater) => 1,
        // Equal, or NaN on either side.
        _ => 0,
    }
}

fn tag_of(val: *mut Value) -> ValueTag {
    if val.is_null() { ValueTag::Nil } else { unsafe { crate::value::tag_of(val) } }
}

/// Order `a` and `b` as Clojure's `compare`: negative, zero or positive,
/// or the exception Clojure raises for values it cannot order. Borrows both.
pub(crate) unsafe fn compare(a: *mut Value, b: *mut Value) -> Result<i64, *mut Value> {
    if a == b {
        return Ok(0);
    }
    let (at, bt) = (tag_of(a), tag_of(b));
    match (at, bt) {
        (ValueTag::Nil, ValueTag::Nil) => return Ok(0),
        (ValueTag::Nil, _) => return Ok(-1),
        (_, ValueTag::Nil) => return Ok(1),
        _ => {}
    }
    let cast = |target: &str| Err(crate::protocols::cast_error(b, target));
    match at {
        ValueTag::Long | ValueTag::Double | ValueTag::BigInt | ValueTag::Ratio | ValueTag::Decimal => match (at, bt) {
            // Longs and doubles, the common case, directly.
            (ValueTag::Long, ValueTag::Long) => Ok(sign(unsafe { crate::value::long_of(a) }.partial_cmp(&unsafe { crate::value::long_of(b) }))),
            (ValueTag::Long | ValueTag::Double, ValueTag::Long | ValueTag::Double) => {
                let x = if at == ValueTag::Long { (unsafe { crate::value::long_of(a) }) as f64 } else { unsafe { (*a).as_double() } };
                let y = if bt == ValueTag::Long { (unsafe { crate::value::long_of(b) }) as f64 } else { unsafe { (*b).as_double() } };
                Ok(sign(x.partial_cmp(&y)))
            }
            _ if unsafe { crate::value::clorus_is_number(b) } => Ok(sign(unsafe { crate::arithmetic::compare(a, b) }?)),
            _ => cast("java.lang.Number"),
        },
        ValueTag::String if bt == ValueTag::String => Ok(compare_text(unsafe { (*a).as_string() }, unsafe { (*b).as_string() })),
        ValueTag::String => cast("java.lang.String"),
        ValueTag::Keyword if bt == ValueTag::Keyword => Ok(compare_named(unsafe { (*a).as_keyword() }, unsafe { (*b).as_keyword() })),
        ValueTag::Keyword => cast("clojure.lang.Keyword"),
        ValueTag::Symbol if bt == ValueTag::Symbol => Ok(compare_named(unsafe { (*a).as_symbol() }, unsafe { (*b).as_symbol() })),
        ValueTag::Symbol => cast("clojure.lang.Symbol"),
        ValueTag::Char if bt == ValueTag::Char => Ok(unsafe { (*a).as_char() } as i64 - unsafe { (*b).as_char() } as i64),
        ValueTag::Char => cast("java.lang.Character"),
        ValueTag::Bool if bt == ValueTag::Bool => Ok(sign(unsafe { (*a).as_bool() }.partial_cmp(&unsafe { (*b).as_bool() }))),
        ValueTag::Bool => cast("java.lang.Boolean"),
        ValueTag::Uuid if bt == ValueTag::Uuid => Ok(crate::instant::compare_uuids(unsafe { (*a).as_uuid() }, unsafe { (*b).as_uuid() })),
        ValueTag::Uuid => cast("java.util.UUID"),
        ValueTag::Inst if bt == ValueTag::Inst => Ok(sign(unsafe { (*a).as_inst() }.partial_cmp(&unsafe { (*b).as_inst() }))),
        ValueTag::Inst => cast("java.util.Date"),
        ValueTag::Host => match unsafe { crate::host::compare(a, b) } {
            Some(order) => Ok(order as i64),
            None => cast("java.lang.Comparable"),
        },
        ValueTag::Vector if unsafe { crate::protocols::type_info(a) }.is_none() => {
            if bt != ValueTag::Vector {
                return cast("clojure.lang.IPersistentVector");
            }
            let (x, y) = (
                unsafe { (*a).as_ptr() } as *mut crate::vector::PersistentVector,
                unsafe { (*b).as_ptr() } as *mut crate::vector::PersistentVector,
            );
            let (xn, yn) = (unsafe { (*x).count() }, unsafe { (*y).count() });
            if xn != yn {
                return Ok(if xn < yn { -1 } else { 1 });
            }
            for i in 0..xn {
                let (p, q) = (unsafe { crate::vector::PersistentVector::nth(x, i) }, unsafe { crate::vector::PersistentVector::nth(y, i) });
                let c = unsafe { compare(p, q) };
                unsafe { crate::value::clorus_release(p) };
                unsafe { crate::value::clorus_release(q) };
                match c {
                    Ok(0) => {}
                    other => return other,
                }
            }
            Ok(0)
        }
        _ => Err(crate::protocols::cast_error(a, "java.lang.Comparable")),
    }
}

/// Order `a` and `b` with a comparator function, as Clojure calls a
/// function used as a `java.util.Comparator`: a number is the order; a
/// boolean means "a before b", and when false, `(f b a)` decides between
/// after and equal. Borrows all three.
pub(crate) unsafe fn compare_with(f: *mut Value, a: *mut Value, b: *mut Value) -> Result<i64, *mut Value> {
    let call = |x: *mut Value, y: *mut Value| unsafe { crate::function::call(f, &[x, y]) };
    let result = call(a, b)?;
    let order = match tag_of(result) {
        ValueTag::Long => Ok(unsafe { crate::value::long_of(result) }),
        ValueTag::Double => Ok(unsafe { (*result).as_double() } as i64),
        ValueTag::Bool | ValueTag::Nil => {
            if unsafe { crate::value::clorus_is_truthy(result) } != 0 {
                Ok(-1)
            } else {
                let reverse = call(b, a)?;
                let after = unsafe { crate::value::clorus_is_truthy(reverse) } != 0;
                unsafe { crate::value::clorus_release(reverse) };
                Ok(if after { 1 } else { 0 })
            }
        }
        _ => Err(crate::protocols::cast_error(result, "java.lang.Number")),
    };
    unsafe { crate::value::clorus_release(result) };
    order
}

/// `(compare a b)`: a long, or the exception for values that do not order.
/// Borrows both.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_compare(a: *mut Value, b: *mut Value) -> *mut Value {
    match unsafe { compare(a, b) } {
        Ok(order) => Value::long(order),
        Err(e) => e,
    }
}

/// `(.compare comp a b)`: `a` and `b` ordered by the comparator function
/// `comp`, as a long. Borrows its arguments.
///
/// # Safety
///
/// `comp`, `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_compare_with(comp: *mut Value, a: *mut Value, b: *mut Value) -> *mut Value {
    match unsafe { compare_with(comp, a, b) } {
        Ok(n) => Value::long(n),
        Err(e) => e,
    }
}

/// `(sort comp coll)`, as Clojure's: the items of `coll` in order, a
/// stable sort by `comp` (nil for `compare`), as a list; the empty list
/// for none. A comparator that throws, or items `compare` cannot order,
/// raise that exception. Borrows its arguments.
///
/// # Safety
///
/// `comp` and `coll` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_sort(comp: *mut Value, coll: *mut Value) -> *mut Value {
    let mut items = match crate::function::realize_items(coll) {
        Ok(items) => items,
        Err(e) => return e,
    };
    let natural = comp.is_null() || unsafe { crate::value::tag_of(comp) } == crate::value::ValueTag::Nil;
    let mut failure: Option<*mut Value> = None;
    items.sort_by(|&a, &b| {
        if failure.is_some() {
            return std::cmp::Ordering::Equal;
        }
        let order = unsafe { if natural { compare(a, b) } else { compare_with(comp, a, b) } };
        match order {
            Ok(n) => n.cmp(&0),
            Err(e) => {
                failure = Some(e);
                std::cmp::Ordering::Equal
            }
        }
    });
    let result = match failure {
        Some(e) => e,
        None => {
            let mut list = crate::list::clorus_list_empty();
            for &item in items.iter().rev() {
                let next = unsafe { crate::list::clorus_list_cons(list, item) };
                unsafe { crate::value::clorus_release(list) };
                list = next;
            }
            list
        }
    };
    crate::value::release_all(items);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmp(a: *mut Value, b: *mut Value) -> Result<i64, String> {
        let r = unsafe { compare(a, b) };
        unsafe { crate::value::clorus_release(a) };
        unsafe { crate::value::clorus_release(b) };
        r.map_err(|e| unsafe { crate::string::value_to_rust_string(e) })
    }

    #[test]
    fn orders_as_clojure() {
        let s = Value::string;
        let k = Value::keyword;
        assert_eq!(cmp(s("a"), s("c")), Ok(-2));
        assert_eq!(cmp(s("abc"), s("ab")), Ok(1));
        assert_eq!(cmp(s(""), s("a")), Ok(-1));
        assert_eq!(cmp(s("é"), s("e")), Ok(132));
        assert_eq!(cmp(k("a"), k("c")), Ok(-2));
        assert_eq!(cmp(k("b/x"), k("a/y")), Ok(1));
        assert_eq!(cmp(k("a/b"), k("a")), Ok(1));
        assert_eq!(cmp(Value::char('a'), Value::char('d')), Ok(-3));
        assert_eq!(cmp(Value::long(9007199254740993), Value::long(9007199254740992)), Ok(1));
        assert_eq!(cmp(Value::double(1.5), Value::double(f64::NAN)), Ok(0));
        assert_eq!(cmp(Value::long(1), Value::double(1.5)), Ok(-1));
        assert_eq!(cmp(Value::boolean(false), Value::nil()), Ok(1));
        assert!(cmp(Value::long(1), s("a")).is_err());
    }
}
