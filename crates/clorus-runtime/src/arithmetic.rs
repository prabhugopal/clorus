//! Numbers, as Clojure: longs and doubles.
//!
//! - Long op Long stays Long; any Double makes the result Double.
//! - Long `+ - *` (and `inc`, `dec`, negation) throw "long overflow"
//!   instead of wrapping, as Clojure's default (checked) arithmetic does.
//! - Comparisons are exact between longs and otherwise compare as doubles,
//!   so NaN compares false with everything.
//! - Anything that is not a number raises (nil included), and integer
//!   division by zero raises; nothing here prints and returns nil.
//!
//! Ownership: every binary function borrows its arguments and returns an
//! owned value (a number, a boolean or an exception). The variadic forms
//! take the variadic calling convention (a vector of arguments plus an
//! unused environment pointer) and borrow the vector.

use crate::value::{runtime_error, tag_name, Value, ValueTag};

/// A number read out of a Value.
#[derive(Clone, Copy)]
enum Num {
    Long(i64),
    Double(f64),
}

impl Num {
    fn as_f64(self) -> f64 {
        match self {
            Num::Long(n) => n as f64,
            Num::Double(d) => d,
        }
    }

    fn boxed(self) -> *mut Value {
        match self {
            Num::Long(n) => Value::long(n),
            Num::Double(d) => Value::double(d),
        }
    }
}

/// The error Clojure raises when a non-number reaches arithmetic.
fn not_a_number(val: *mut Value) -> *mut Value {
    let kind = if val.is_null() {
        "nil"
    } else {
        tag_name(unsafe { (*val).tag() })
    };
    runtime_error(&format!("{kind} cannot be cast to number"), Value::nil())
}

unsafe fn num(val: *mut Value) -> Result<Num, *mut Value> {
    if val.is_null() {
        return Err(not_a_number(val));
    }
    match (*val).tag() {
        ValueTag::Long => Ok(Num::Long((*val).as_long())),
        ValueTag::Double => Ok(Num::Double((*val).as_double())),
        _ => Err(not_a_number(val)),
    }
}

fn overflow() -> *mut Value {
    runtime_error("long overflow", Value::nil())
}

/// Apply a binary operation: `on_longs` when both are longs (None means
/// overflow), `on_doubles` otherwise.
unsafe fn binary(
    a: *mut Value,
    b: *mut Value,
    on_longs: impl Fn(i64, i64) -> Result<Num, *mut Value>,
    on_doubles: impl Fn(f64, f64) -> Result<Num, *mut Value>,
) -> *mut Value {
    let (x, y) = match (num(a), num(b)) {
        (Ok(x), Ok(y)) => (x, y),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let result = match (x, y) {
        (Num::Long(x), Num::Long(y)) => on_longs(x, y),
        _ => on_doubles(x.as_f64(), y.as_f64()),
    };
    match result {
        Ok(n) => n.boxed(),
        Err(e) => e,
    }
}

fn checked(n: Option<i64>) -> Result<Num, *mut Value> {
    n.map(Num::Long).ok_or_else(overflow)
}

// ============================================================================
// Arithmetic
// ============================================================================

#[no_mangle]
pub extern "C" fn clorus_add(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, |x, y| checked(x.checked_add(y)), |x, y| Ok(Num::Double(x + y))) }
}

#[no_mangle]
pub extern "C" fn clorus_sub(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, |x, y| checked(x.checked_sub(y)), |x, y| Ok(Num::Double(x - y))) }
}

#[no_mangle]
pub extern "C" fn clorus_mul(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, |x, y| checked(x.checked_mul(y)), |x, y| Ok(Num::Double(x * y))) }
}

/// `/`. Long by long is exact when it divides evenly; otherwise the
/// quotient is a double (Clojure gives a ratio; Clorus has no ratios yet,
/// see docs/CORE_COVERAGE.md). Long division by zero raises; double
/// division follows IEEE (`(/ 1.0 0)` is ##Inf).
#[no_mangle]
pub extern "C" fn clorus_div(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe {
        binary(
            a,
            b,
            |x, y| {
                if y == 0 {
                    return Err(runtime_error("Divide by zero", Value::nil()));
                }
                match x.checked_rem(y) {
                    Some(0) => checked(x.checked_div(y)),
                    Some(_) => Ok(Num::Double(x as f64 / y as f64)),
                    None => Err(overflow()),
                }
            },
            |x, y| Ok(Num::Double(x / y)),
        )
    }
}

/// `quot`: the quotient rounded toward zero.
#[no_mangle]
pub extern "C" fn clorus_quot(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe {
        binary(
            a,
            b,
            |x, y| {
                if y == 0 {
                    return Err(runtime_error("Divide by zero", Value::nil()));
                }
                checked(x.checked_div(y))
            },
            |x, y| {
                if y == 0.0 {
                    return Err(runtime_error("Divide by zero", Value::nil()));
                }
                Ok(Num::Double((x / y).trunc()))
            },
        )
    }
}

/// `rem`: the remainder of `quot`; its sign follows the dividend.
#[no_mangle]
pub extern "C" fn clorus_rem(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe {
        binary(
            a,
            b,
            |x, y| {
                if y == 0 {
                    return Err(runtime_error("Divide by zero", Value::nil()));
                }
                // i64::MIN rem -1 is 0, not an overflow.
                Ok(Num::Long(x.wrapping_rem(y)))
            },
            |x, y| {
                if y == 0.0 {
                    return Err(runtime_error("Divide by zero", Value::nil()));
                }
                Ok(Num::Double(x % y))
            },
        )
    }
}

/// `mod`: floored remainder; its sign follows the divisor
/// (`(mod -7 3)` is 2, `(mod 7 -3)` is -2).
#[no_mangle]
pub extern "C" fn clorus_mod(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe {
        binary(
            a,
            b,
            |x, y| {
                if y == 0 {
                    return Err(runtime_error("Divide by zero", Value::nil()));
                }
                let r = x.wrapping_rem(y);
                Ok(Num::Long(if r != 0 && (r < 0) != (y < 0) { r + y } else { r }))
            },
            |x, y| {
                if y == 0.0 {
                    return Err(runtime_error("Divide by zero", Value::nil()));
                }
                let r = x % y;
                Ok(Num::Double(if r != 0.0 && (r < 0.0) != (y < 0.0) { r + y } else { r }))
            },
        )
    }
}

/// `abs`. As Clojure, the absolute value of the smallest long is itself.
#[no_mangle]
pub extern "C" fn clorus_abs(a: *mut Value) -> *mut Value {
    unsafe {
        match num(a) {
            Ok(Num::Long(n)) => Value::long(n.wrapping_abs()),
            Ok(Num::Double(d)) => Value::double(d.abs()),
            Err(e) => e,
        }
    }
}

// ============================================================================
// Comparison
// ============================================================================

/// Compare two numbers: exactly when both are longs, as doubles otherwise.
/// `None` when unordered (a NaN is involved).
unsafe fn compare(a: *mut Value, b: *mut Value) -> Result<Option<std::cmp::Ordering>, *mut Value> {
    match (num(a)?, num(b)?) {
        (Num::Long(x), Num::Long(y)) => Ok(Some(x.cmp(&y))),
        (x, y) => Ok(x.as_f64().partial_cmp(&y.as_f64())),
    }
}

unsafe fn compare_with(
    a: *mut Value,
    b: *mut Value,
    holds: fn(std::cmp::Ordering) -> bool,
) -> *mut Value {
    match compare(a, b) {
        Ok(order) => Value::boolean(order.is_some_and(holds)),
        Err(e) => e,
    }
}

#[no_mangle]
pub extern "C" fn clorus_lt(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_lt()) }
}

#[no_mangle]
pub extern "C" fn clorus_lte(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_le()) }
}

#[no_mangle]
pub extern "C" fn clorus_gt(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_gt()) }
}

#[no_mangle]
pub extern "C" fn clorus_gte(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_ge()) }
}

/// `==`: numeric equality across kinds (`(== 1 1.0)` is true, unlike `=`).
#[no_mangle]
pub extern "C" fn clorus_num_eq(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_eq()) }
}

// ============================================================================
// Variadic forms, for `(+ a b c)` and for the operators used as values. In
// the call-frame convention: the arguments as an array and a count, and an
// environment (unused), so a call through a value builds no rest seq.
// ============================================================================

/// The arguments of a call frame: `count` values at `args`, borrowed.
unsafe fn frame<'a>(args: *const *mut Value, count: i32) -> &'a [*mut Value] {
    if args.is_null() || count <= 0 {
        &[]
    } else {
        std::slice::from_raw_parts(args, count as usize)
    }
}

fn arity_error(op: &str, count: usize) -> *mut Value {
    runtime_error(&format!("Wrong number of args ({count}) passed to: {op}"), Value::nil())
}

/// Left fold with Clojure's arities: `(op)` is `identity`, `(op x)` is
/// `unary(x)`, more arguments fold pairwise left to right. Stops at the
/// first exception.
unsafe fn fold(
    args: &[*mut Value],
    op: extern "C" fn(*mut Value, *mut Value) -> *mut Value,
    identity: Option<i64>,
    unary: impl Fn(*mut Value) -> *mut Value,
    name: &str,
) -> *mut Value {
    match args {
        [] => match identity {
            Some(n) => Value::long(n),
            None => arity_error(name, 0),
        },
        [x] => unary(*x),
        [first, rest @ ..] => {
            let mut acc = op(*first, rest[0]);
            for next in &rest[1..] {
                if crate::value::clorus_is_exception(acc) {
                    break;
                }
                let combined = op(acc, *next);
                crate::value::clorus_release(acc);
                acc = combined;
            }
            acc
        }
    }
}

/// A number unchanged (but checked), as `(+ x)` and `(* x)`.
unsafe fn checked_identity(x: *mut Value) -> *mut Value {
    match num(x) {
        Ok(n) => n.boxed(),
        Err(e) => e,
    }
}

#[no_mangle]
pub extern "C" fn clorus_add_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { fold(frame(args, count), clorus_add, Some(0), |x| checked_identity(x), "+") }
}

#[no_mangle]
pub extern "C" fn clorus_mul_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { fold(frame(args, count), clorus_mul, Some(1), |x| checked_identity(x), "*") }
}

#[no_mangle]
pub extern "C" fn clorus_sub_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe {
        fold(frame(args, count), clorus_sub, None, |x| {
            let zero = Value::long(0);
            let negated = clorus_sub(zero, x);
            crate::value::clorus_release(zero);
            negated
        }, "-")
    }
}

#[no_mangle]
pub extern "C" fn clorus_div_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe {
        fold(frame(args, count), clorus_div, None, |x| {
            let one = Value::long(1);
            let inverse = clorus_div(one, x);
            crate::value::clorus_release(one);
            inverse
        }, "/")
    }
}

/// Chained comparison with Clojure's semantics: `(op)` is an arity error,
/// `(op x)` is true without inspecting x, and otherwise every consecutive
/// pair must hold. Stops at the first pair that does not hold, so later
/// arguments are not checked (`(< 2 1 :a)` is false).
unsafe fn chain(
    args: &[*mut Value],
    pairwise: extern "C" fn(*mut Value, *mut Value) -> *mut Value,
    name: &str,
) -> *mut Value {
    if args.is_empty() {
        return arity_error(name, 0);
    }
    for pair in args.windows(2) {
        let holds = pairwise(pair[0], pair[1]);
        if crate::value::clorus_is_exception(holds) {
            return holds;
        }
        let truthy = crate::value::clorus_is_truthy(holds) != 0;
        crate::value::clorus_release(holds);
        if !truthy {
            return Value::boolean(false);
        }
    }
    Value::boolean(true)
}

#[no_mangle]
pub extern "C" fn clorus_eq_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), crate::value::clorus_eq, "=") }
}

#[no_mangle]
pub extern "C" fn clorus_num_eq_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_num_eq, "==") }
}

#[no_mangle]
pub extern "C" fn clorus_lt_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_lt, "<") }
}

#[no_mangle]
pub extern "C" fn clorus_gt_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_gt, ">") }
}

#[no_mangle]
pub extern "C" fn clorus_lte_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_lte, "<=") }
}

#[no_mangle]
pub extern "C" fn clorus_gte_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_gte, ">=") }
}

// ============================================================================
// Bit operations: longs only, as Clojure.
// ============================================================================

unsafe fn long_bits(val: *mut Value) -> Result<i64, *mut Value> {
    if !val.is_null() && (*val).tag() == ValueTag::Long {
        return Ok((*val).as_long());
    }
    let kind = if val.is_null() { "nil" } else { tag_name((*val).tag()) };
    Err(runtime_error(&format!("bit operation not supported for: {kind}"), Value::nil()))
}

unsafe fn bits2(a: *mut Value, b: *mut Value, op: fn(i64, i64) -> i64) -> *mut Value {
    match (long_bits(a), long_bits(b)) {
        (Ok(x), Ok(y)) => Value::long(op(x, y)),
        (Err(e), _) | (_, Err(e)) => e,
    }
}

#[no_mangle]
pub extern "C" fn clorus_bit_and(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, y| x & y) }
}

#[no_mangle]
pub extern "C" fn clorus_bit_or(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, y| x | y) }
}

#[no_mangle]
pub extern "C" fn clorus_bit_xor(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, y| x ^ y) }
}

#[no_mangle]
pub extern "C" fn clorus_bit_not(a: *mut Value) -> *mut Value {
    unsafe {
        match long_bits(a) {
            Ok(x) => Value::long(!x),
            Err(e) => e,
        }
    }
}

/// Shifts use the low six bits of the shift count, as the JVM does
/// (`(bit-shift-left 1 65)` is 2).
#[no_mangle]
pub extern "C" fn clorus_bit_shift_left(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, n| x.wrapping_shl(n as u32)) }
}

#[no_mangle]
pub extern "C" fn clorus_bit_shift_right(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, n| x.wrapping_shr(n as u32)) }
}

#[no_mangle]
pub extern "C" fn clorus_unsigned_bit_shift_right(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, n| (x as u64).wrapping_shr(n as u32) as i64) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{clorus_is_exception, clorus_release};

    unsafe fn long_of(v: *mut Value) -> i64 {
        assert_eq!((*v).tag(), ValueTag::Long);
        (*v).as_long()
    }

    unsafe fn bool_of(v: *mut Value) -> bool {
        assert_eq!((*v).tag(), ValueTag::Bool);
        crate::value::clorus_is_truthy(v) != 0
    }

    fn with2<R>(a: *mut Value, b: *mut Value, f: impl FnOnce(*mut Value, *mut Value) -> R) -> R {
        let r = f(a, b);
        clorus_release(a);
        clorus_release(b);
        r
    }

    #[test]
    fn longs_stay_exact() {
        unsafe {
            let r = with2(Value::long(42), Value::long(10), |a, b| clorus_add(a, b));
            assert_eq!(long_of(r), 52);
            clorus_release(r);
            let r = with2(Value::long(6), Value::long(3), |a, b| clorus_div(a, b));
            assert_eq!(long_of(r), 2);
            clorus_release(r);
        }
    }

    #[test]
    fn mixed_promotes_to_double() {
        unsafe {
            let r = with2(Value::long(42), Value::double(3.14), |a, b| clorus_add(a, b));
            assert_eq!((*r).tag(), ValueTag::Double);
            assert!(((*r).as_double() - 45.14).abs() < 1e-9);
            clorus_release(r);
        }
    }

    #[test]
    fn overflow_raises() {
        let r = with2(Value::long(i64::MAX), Value::long(1), |a, b| clorus_add(a, b));
        assert!(clorus_is_exception(r));
        clorus_release(r);
        let r = with2(Value::long(i64::MIN), Value::long(-1), |a, b| clorus_quot(a, b));
        assert!(clorus_is_exception(r));
        clorus_release(r);
    }

    #[test]
    fn integer_division_by_zero_raises() {
        for f in [clorus_div, clorus_quot, clorus_rem, clorus_mod] {
            let r = with2(Value::long(1), Value::long(0), |a, b| f(a, b));
            assert!(clorus_is_exception(r));
            clorus_release(r);
        }
    }

    #[test]
    fn non_numbers_raise() {
        let r = with2(Value::long(1), Value::keyword("a"), |a, b| clorus_add(a, b));
        assert!(clorus_is_exception(r));
        clorus_release(r);
        let r = with2(Value::long(1), Value::nil(), |a, b| clorus_lt(a, b));
        assert!(clorus_is_exception(r));
        clorus_release(r);
    }

    #[test]
    fn large_longs_compare_exactly() {
        unsafe {
            let r = with2(Value::long(9007199254740992), Value::long(9007199254740993), |a, b| clorus_lt(a, b));
            assert!(bool_of(r));
            clorus_release(r);
        }
    }

    #[test]
    fn nan_compares_false() {
        unsafe {
            for f in [clorus_lt, clorus_lte, clorus_gt, clorus_gte, clorus_num_eq] {
                let r = with2(Value::double(f64::NAN), Value::long(1), |a, b| f(a, b));
                assert!(!bool_of(r));
                clorus_release(r);
            }
        }
    }

    #[test]
    fn floored_and_truncated_remainders() {
        unsafe {
            let r = with2(Value::long(-7), Value::long(2), |a, b| clorus_mod(a, b));
            assert_eq!(long_of(r), 1);
            clorus_release(r);
            let r = with2(Value::long(-7), Value::long(2), |a, b| clorus_rem(a, b));
            assert_eq!(long_of(r), -1);
            clorus_release(r);
        }
    }

    #[test]
    fn bit_operations() {
        unsafe {
            let r = with2(Value::long(0b1100), Value::long(0b1010), |a, b| clorus_bit_and(a, b));
            assert_eq!(long_of(r), 0b1000);
            clorus_release(r);
            let r = with2(Value::long(1), Value::long(65), |a, b| clorus_bit_shift_left(a, b));
            assert_eq!(long_of(r), 2);
            clorus_release(r);
            let r = with2(Value::long(1), Value::double(2.0), |a, b| clorus_bit_and(a, b));
            assert!(clorus_is_exception(r));
            clorus_release(r);
        }
    }
}
