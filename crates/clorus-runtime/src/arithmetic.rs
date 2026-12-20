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

use crate::error::{raise, Kind};
use crate::value::{Value, ValueTag};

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
    crate::protocols::cast_error(val, "java.lang.Number")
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
    raise(Kind::Arithmetic, "long overflow")
}

/// The exception primitive long arithmetic in compiled code raises when it
/// overflows, as boxed arithmetic does.
#[no_mangle]
pub extern "C" fn clorus_long_overflow() -> *mut Value {
    overflow()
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
                    return Err(raise(Kind::Arithmetic, "Divide by zero"));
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
                    return Err(raise(Kind::Arithmetic, "Divide by zero"));
                }
                checked(x.checked_div(y))
            },
            |x, y| {
                if y == 0.0 {
                    return Err(raise(Kind::Arithmetic, "Divide by zero"));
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
                    return Err(raise(Kind::Arithmetic, "Divide by zero"));
                }
                // i64::MIN rem -1 is 0, not an overflow.
                Ok(Num::Long(x.wrapping_rem(y)))
            },
            |x, y| {
                if y == 0.0 {
                    return Err(raise(Kind::Arithmetic, "Divide by zero"));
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
                    return Err(raise(Kind::Arithmetic, "Divide by zero"));
                }
                let r = x.wrapping_rem(y);
                Ok(Num::Long(if r != 0 && (r < 0) != (y < 0) { r + y } else { r }))
            },
            |x, y| {
                if y == 0.0 {
                    return Err(raise(Kind::Arithmetic, "Divide by zero"));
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
    raise(Kind::Arity, &format!("Wrong number of args ({count}) passed to: {op}"))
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
    Err(raise(Kind::IllegalArgument, &format!("bit operations need integers, got {}", crate::error::described(val))))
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

// ============================================================================
// Coercions, as Clojure's: long, int, short, byte, char, double, and the
// unchecked casts that wrap instead of checking
// ============================================================================

/// `val` as an integer of the type `type_name`, within [min, max]: a long as
/// it is, a double truncated toward zero (NaN is 0, as Java casts it), a
/// character as its code. Out of range is Clojure's error.
unsafe fn integral(val: *mut Value, type_name: &str, min: i64, max: i64) -> Result<i64, *mut Value> {
    let out_of_range = |shown: String| raise(Kind::IllegalArgument, &format!("Value out of range for {type_name}: {shown}"));
    let tag = if val.is_null() { ValueTag::Nil } else { (*val).tag() };
    match tag {
        ValueTag::Long => {
            let n = (*val).as_long();
            if n < min || n > max {
                // Clojure's int of a long that does not fit.
                return Err(if type_name == "int" { raise(Kind::Arithmetic, "integer overflow") } else { out_of_range(n.to_string()) });
            }
            Ok(n)
        }
        ValueTag::Double => {
            let d = (*val).as_double();
            if d < min as f64 || d > max as f64 {
                return Err(out_of_range(crate::string::format_double(d)));
            }
            Ok(if d.is_nan() { 0 } else { d.trunc() as i64 })
        }
        ValueTag::Char => {
            let n = (*val).as_char() as i64;
            if n < min || n > max {
                return Err(out_of_range(n.to_string()));
            }
            Ok(n)
        }
        _ => Err(not_a_number(val)),
    }
}

fn boxed_long(n: Result<i64, *mut Value>) -> *mut Value {
    n.map_or_else(|e| e, Value::long)
}

/// `(long x)`. Borrows `x`.
#[no_mangle]
pub extern "C" fn clorus_to_long(x: *mut Value) -> *mut Value {
    boxed_long(unsafe { integral(x, "long", i64::MIN, i64::MAX) })
}

/// `(int x)`: a long within int's range. Borrows `x`.
#[no_mangle]
pub extern "C" fn clorus_to_int(x: *mut Value) -> *mut Value {
    boxed_long(unsafe { integral(x, "int", i32::MIN as i64, i32::MAX as i64) })
}

/// `(short x)`. Borrows `x`.
#[no_mangle]
pub extern "C" fn clorus_to_short(x: *mut Value) -> *mut Value {
    boxed_long(unsafe { integral(x, "short", i16::MIN as i64, i16::MAX as i64) })
}

/// `(byte x)`. Borrows `x`.
#[no_mangle]
pub extern "C" fn clorus_to_byte(x: *mut Value) -> *mut Value {
    boxed_long(unsafe { integral(x, "byte", i8::MIN as i64, i8::MAX as i64) })
}

/// `(char x)`: a character, or the character with code `x` (a UTF-16 unit,
/// as Clojure's chars are). Borrows `x`.
#[no_mangle]
pub extern "C" fn clorus_to_char(x: *mut Value) -> *mut Value {
    unsafe {
        if !x.is_null() && (*x).tag() == ValueTag::Char {
            return Value::char((*x).as_char());
        }
        match integral(x, "char", 0, 0xFFFF) {
            Ok(code) => match char::from_u32(code as u32) {
                Some(c) => Value::char(c),
                // A lone surrogate is not a character here.
                None => raise(Kind::IllegalArgument, &format!("Value out of range for char: {code}")),
            },
            Err(e) => e,
        }
    }
}

/// `(double x)`. Borrows `x`.
#[no_mangle]
pub extern "C" fn clorus_to_double(x: *mut Value) -> *mut Value {
    unsafe {
        match num(x) {
            Ok(n) => Value::double(n.as_f64()),
            Err(e) => e,
        }
    }
}

/// `(unchecked-long x)`: truncated, saturating at long's bounds, NaN as 0,
/// as Java's cast. Borrows `x`.
#[no_mangle]
pub extern "C" fn clorus_unchecked_long(x: *mut Value) -> *mut Value {
    unsafe {
        let tag = if x.is_null() { ValueTag::Nil } else { (*x).tag() };
        match tag {
            ValueTag::Long => Value::long((*x).as_long()),
            ValueTag::Double => Value::long((*x).as_double() as i64),
            ValueTag::Char => Value::long((*x).as_char() as i64),
            _ => not_a_number(x),
        }
    }
}

/// `x` as an unchecked long, wrapped to a signed integer of `bits` bits
/// (8 byte, 16 short, 32 int), as Java's narrowing cast. Borrows both.
#[no_mangle]
pub extern "C" fn clorus_unchecked_narrow(x: *mut Value, bits: *mut Value) -> *mut Value {
    unsafe {
        let long = clorus_unchecked_long(x);
        if (*long).tag() != ValueTag::Long || bits.is_null() || (*bits).tag() != ValueTag::Long {
            return long;
        }
        let n = (*long).as_long();
        crate::value::clorus_release(long);
        let shift = 64 - (*bits).as_long().clamp(1, 64) as u32;
        Value::long(n.wrapping_shl(shift).wrapping_shr(shift))
    }
}

/// `(unchecked-add a b)`: longs wrap instead of overflowing.
#[no_mangle]
pub extern "C" fn clorus_unchecked_add(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, |x, y| Ok(Num::Long(x.wrapping_add(y))), |x, y| Ok(Num::Double(x + y))) }
}

/// `(unchecked-subtract a b)`: longs wrap instead of overflowing.
#[no_mangle]
pub extern "C" fn clorus_unchecked_subtract(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, |x, y| Ok(Num::Long(x.wrapping_sub(y))), |x, y| Ok(Num::Double(x - y))) }
}

/// `(unchecked-multiply a b)`: longs wrap instead of overflowing.
#[no_mangle]
pub extern "C" fn clorus_unchecked_multiply(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, |x, y| Ok(Num::Long(x.wrapping_mul(y))), |x, y| Ok(Num::Double(x * y))) }
}

/// 64 random bits, from a per-thread xorshift generator seeded from the
/// clock and the thread: `rand`'s and `random-uuid`'s source.
pub(crate) fn random_u64() -> u64 {
    use std::cell::Cell;
    thread_local! {
        static STATE: Cell<u64> = Cell::new({
            let clock = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            let thread = &clock as *const u64 as u64;
            (clock ^ thread.rotate_left(32)) | 1
        });
    }
    STATE.with(|state| {
        // xorshift64*
        let mut x = state.get();
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        state.set(x);
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    })
}

/// `(rand)`: a double in [0, 1), the top 53 random bits as a fraction of
/// 2^53.
#[no_mangle]
pub extern "C" fn clorus_rand() -> *mut Value {
    Value::double((random_u64() >> 11) as f64 / (1u64 << 53) as f64)
}

// ============================================================================
// Reading numbers from strings, as Java's Long.valueOf and Double.valueOf
// ============================================================================

/// `s` as a long, as Java's `Long.valueOf`: an optional sign and decimal
/// digits, in range; None for anything else.
fn parse_long(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `s` as a double, as Java's `Double.valueOf`: surrounding whitespace
/// ignored, `NaN` and `Infinity`, decimal and hexadecimal (`0x1.8p1`)
/// floating-point literals, an optional `f`/`d` suffix. None otherwise.
fn parse_double(s: &str) -> Option<f64> {
    let s = s.trim_matches(|c: char| c <= ' ');
    let (negative, body) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let sign = |x: f64| if negative { -x } else { x };
    match body {
        "NaN" => return Some(f64::NAN),
        "Infinity" => return Some(sign(f64::INFINITY)),
        _ => {}
    }
    let body = body.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(body);
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        return parse_hex_double(hex).map(sign);
    }
    // digits [. digits] | . digits, then [eE [+-] digits]
    let bytes = body.as_bytes();
    let mut at = 0;
    let count_digits = |at: &mut usize| {
        let from = *at;
        while *at < bytes.len() && bytes[*at].is_ascii_digit() {
            *at += 1;
        }
        *at - from
    };
    let mut mantissa_digits = count_digits(&mut at);
    if at < bytes.len() && bytes[at] == b'.' {
        at += 1;
        mantissa_digits += count_digits(&mut at);
    }
    if mantissa_digits == 0 {
        return None;
    }
    if at < bytes.len() && (bytes[at] == b'e' || bytes[at] == b'E') {
        at += 1;
        if at < bytes.len() && (bytes[at] == b'+' || bytes[at] == b'-') {
            at += 1;
        }
        if count_digits(&mut at) == 0 {
            return None;
        }
    }
    if at != bytes.len() {
        return None;
    }
    body.parse::<f64>().ok().map(sign)
}

/// The part of a hexadecimal floating-point literal after `0x`:
/// `hexdigits [. hexdigits] (p|P) [+-] digits`.
fn parse_hex_double(hex: &str) -> Option<f64> {
    let (mantissa, exponent) = hex.split_once(['p', 'P'])?;
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let exponent: i32 = {
        let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        exponent.parse().unwrap_or(if exponent.starts_with('-') { i32::MIN / 2 } else { i32::MAX / 2 })
    };
    // Up to 28 significant hex digits exactly; past that only their place.
    let mut value: u128 = 0;
    let mut scale = exponent;
    let mut significant = 0;
    for (i, c) in whole.chars().chain(fraction.chars()).enumerate() {
        let digit = c.to_digit(16)? as u128;
        let in_fraction = i >= whole.len();
        if significant < 28 {
            value = value * 16 + digit;
            if value != 0 {
                significant += 1;
            }
            if in_fraction {
                scale = scale.saturating_sub(4);
            }
        } else if !in_fraction {
            scale = scale.saturating_add(4);
        }
    }
    Some(value as f64 * 2f64.powi(scale))
}

/// Whether `s` is a string; else the error Clojure's parse functions raise.
unsafe fn parse_input(s: *mut Value) -> Result<&'static str, *mut Value> {
    if !s.is_null() && (*s).tag() == ValueTag::String {
        return Ok((*s).as_string());
    }
    // Clojure's parse functions raise IllegalArgumentException here.
    Err(crate::error::raise(
        crate::error::Kind::IllegalArgument,
        &format!("expected a string, got {}", crate::error::described(s)),
    ))
}

/// `(parse-boolean s)`: true for "true", false for "false", else nil;
/// anything but a string is Clojure's error. Borrows `s`.
#[no_mangle]
pub extern "C" fn clorus_parse_boolean(s: *mut Value) -> *mut Value {
    unsafe {
        match parse_input(s) {
            Ok("true") => Value::boolean(true),
            Ok("false") => Value::boolean(false),
            Ok(_) => Value::nil(),
            Err(e) => e,
        }
    }
}

/// `(parse-long s)`: the long `s` reads as, or nil; anything but a string
/// is Clojure's error. Borrows `s`.
#[no_mangle]
pub extern "C" fn clorus_parse_long(s: *mut Value) -> *mut Value {
    unsafe {
        match parse_input(s) {
            Ok(text) => parse_long(text).map_or_else(Value::nil, Value::long),
            Err(e) => e,
        }
    }
}

/// `(parse-double s)`: the double `s` reads as, or nil. Borrows `s`.
#[no_mangle]
pub extern "C" fn clorus_parse_double(s: *mut Value) -> *mut Value {
    unsafe {
        match parse_input(s) {
            Ok(text) => parse_double(text).map_or_else(Value::nil, Value::double),
            Err(e) => e,
        }
    }
}

#[cfg(test)]
mod parse_tests {
    use super::*;

    #[test]
    fn reads_longs_as_java() {
        let cases = [("12", Some(12)), ("-3", Some(-3)), ("+4", Some(4)), ("007", Some(7)), ("1.0", None), ("x", None),
                     ("", None), (" 1", None), ("+", None), ("9223372036854775807", Some(i64::MAX)), ("9223372036854775808", None)];
        for (text, expected) in cases {
            assert_eq!(parse_long(text), expected, "{text:?}");
        }
    }

    #[test]
    fn reads_doubles_as_java() {
        let cases = [("1.5", Some(1.5)), ("-2", Some(-2.0)), ("1e3", Some(1000.0)), ("Infinity", Some(f64::INFINITY)),
                     ("-Infinity", Some(f64::NEG_INFINITY)), (" 1.5 ", Some(1.5)), (".5", Some(0.5)), ("1.", Some(1.0)),
                     ("1.5d", Some(1.5)), ("2f", Some(2.0)), ("0x1.8p1", Some(3.0)), ("0x10p0", Some(16.0)),
                     ("x", None), ("", None), ("0x10", None), ("inf", None), ("nan", None), ("1e", None), (".", None), ("e5", None)];
        for (text, expected) in cases {
            assert_eq!(parse_double(text), expected, "{text:?}");
        }
        assert!(parse_double("NaN").is_some_and(f64::is_nan));
    }
}
