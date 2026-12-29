//! The floating-point functions of `clojure.math`, and of the
//! `java.lang.Math` static methods Clojure code calls (`Math/sqrt`), as
//! Java computes them: each takes and gives doubles unless it says
//! otherwise. Arguments are numbers, converted to double as a `^double`
//! parameter converts them.
//!
//! The transcendental functions are the `libm` crate's (a port of musl's
//! libm, mostly fdlibm, which Java's StrictMath is specified as), not the
//! operating system's, so that a program's results are the same on every
//! platform Clorus supports: a target the test suite checks bit for bit
//! (tests/language/test-math-reproducible.clrs), not a promise beyond
//! what it covers. Each is within the error bound Java gives its Math
//! function, which allows any result within an ulp (2.5 for sinh, cosh and
//! tanh), so its last digit may differ from a JVM's, whose Math may use
//! the processor's instructions. Java's exactly specified cases (signed
//! zeros, NaN and infinities, round, rint, min, max, pow's special cases,
//! IEEEremainder) are Java's, computed here where they differ from C's.

use crate::error::{self, Kind};
use crate::value::Value;

/// The number `val` is, as a double; the cast error for anything else.
unsafe fn double_arg(val: *mut Value) -> Result<f64, *mut Value> {
    (unsafe { crate::arithmetic::num(val) }).map(|n| n.as_f64())
}

/// A named function of one double.
pub type Unary = (&'static str, fn(f64) -> f64);

/// A named function of two doubles.
pub type Binary = (&'static str, fn(f64, f64) -> f64);

/// clojure.math's one-argument functions of a double, by name. Compiled
/// code calls them unboxed by their place here (`clorus_math1_raw`).
pub const UNARY: &[Unary] = &[
    ("sin", libm::sin),
    ("cos", libm::cos),
    ("tan", libm::tan),
    ("asin", libm::asin),
    ("acos", libm::acos),
    ("atan", libm::atan),
    ("sinh", libm::sinh),
    ("cosh", libm::cosh),
    ("tanh", libm::tanh),
    ("exp", libm::exp),
    ("expm1", libm::expm1),
    ("log", libm::log),
    ("log10", libm::log10),
    ("log1p", libm::log1p),
    // Correctly rounded, as IEEE 754 requires: the same everywhere.
    ("sqrt", f64::sqrt),
    ("cbrt", libm::cbrt),
    ("to-radians", f64::to_radians),
    ("to-degrees", f64::to_degrees),
    ("ceil", f64::ceil),
    ("floor", f64::floor),
    // Java's rint: to the nearest integer, ties to even.
    ("rint", f64::round_ties_even),
    ("signum", |x| if x.is_nan() || x == 0.0 { x } else { x.signum() }),
    ("ulp", ulp),
    ("next-up", |x| next_toward(x, f64::INFINITY)),
    ("next-down", |x| next_toward(x, f64::NEG_INFINITY)),
];

/// `op` applied to the double `x`, for the one-argument functions.
fn unary(op: &str, x: f64) -> Option<f64> {
    UNARY.iter().find(|(name, _)| *name == op).map(|(_, f)| f(x))
}

/// The one-argument function at `index` in [`UNARY`] applied to `x`: what
/// compiled code calls with a double it holds unboxed.
#[no_mangle]
pub extern "C" fn clorus_math1_raw(index: u32, x: f64) -> f64 {
    (UNARY[index as usize].1)(x)
}

/// clojure.math's and Java's Math's two-argument functions of doubles, by
/// name. Compiled code calls them unboxed by their place here
/// (`clorus_math2_raw`).
pub const BINARY: &[Binary] = &[
    ("atan2", libm::atan2),
    ("pow", java_pow),
    ("hypot", libm::hypot),
    ("copy-sign", f64::copysign),
    ("next-after", next_toward),
    // IEEE 754's remainder: x - y*n, n the integer nearest x/y, ties to
    // even, computed exactly (x/y rounded first loses it).
    ("IEEE-remainder", libm::remainder),
    ("min", java_min),
    ("max", java_max),
];

/// The two-argument function at `index` in [`BINARY`] applied to `x` and
/// `y`, unboxed.
#[no_mangle]
pub extern "C" fn clorus_math2_raw(index: u32, x: f64, y: f64) -> f64 {
    (BINARY[index as usize].1)(x, y)
}

/// Java's Math.round of the double `x`, unboxed.
#[no_mangle]
pub extern "C" fn clorus_math_round_raw(x: f64) -> i64 {
    round(x)
}

/// `op` applied to the doubles `x` and `y`.
fn binary(op: &str, x: f64, y: f64) -> Option<f64> {
    BINARY.iter().find(|(name, _)| *name == op).map(|(_, f)| f(x, y))
}

/// The distance from `x` to the next double away from zero.
fn ulp(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x.is_infinite() {
        return f64::INFINITY;
    }
    let x = x.abs();
    if x == f64::MAX {
        return x - next_toward(x, 0.0);
    }
    next_toward(x, f64::INFINITY) - x
}

/// The double adjacent to `x` in the direction of `toward`, as Java's
/// Math.nextAfter.
fn next_toward(x: f64, toward: f64) -> f64 {
    if x.is_nan() || toward.is_nan() {
        return f64::NAN;
    }
    if x == toward {
        return toward;
    }
    if x == 0.0 {
        let tiny = f64::from_bits(1);
        return if toward > 0.0 { tiny } else { -tiny };
    }
    let bits = x.to_bits();
    let away_from_zero = (toward > x) == (x > 0.0);
    f64::from_bits(if away_from_zero { bits + 1 } else { bits - 1 })
}

/// Java's Math.round of a double: the closest long, ties toward positive
/// infinity, NaN as 0, saturating at the long range. Exact, as Java's
/// (since 7) is: (x + 0.5).floor() rounds 0.49999999999999994 up, as
/// adding a half rounds to 1.0 first.
fn round(x: f64) -> i64 {
    const SIGNIFICAND_BITS: i64 = 52;
    const EXPONENT_BIAS: i64 = 1023;
    let bits = x.to_bits() as i64;
    let biased_exponent = (bits >> SIGNIFICAND_BITS) & 0x7ff;
    // Where the bit worth a half is: within the significand, the value is
    // its fixed-point integer shifted right by it.
    let shift = (SIGNIFICAND_BITS - 1 + EXPONENT_BIAS) - biased_exponent;
    if shift & -64 == 0 {
        let mut r = (bits & ((1 << SIGNIFICAND_BITS) - 1)) | (1 << SIGNIFICAND_BITS);
        if bits < 0 {
            r = -r;
        }
        ((r >> shift) + 1) >> 1
    } else {
        // An integer already, NaN, or too large: Java's (long) cast.
        x as i64
    }
}

/// Java's Math.pow: C's pow except where Java's special cases differ from
/// C99's, which makes pow(1.0, y) 1.0 for every y and pow(-1.0, ±∞) 1.0;
/// Java makes them NaN when y is NaN, or ±∞ with |x| = 1.
fn java_pow(x: f64, y: f64) -> f64 {
    if y == 0.0 {
        1.0
    } else if y.is_nan() || (y.is_infinite() && x.abs() == 1.0) {
        f64::NAN
    } else {
        libm::pow(x, y)
    }
}

/// Java's Math.min of doubles: NaN if either is, and -0.0 below 0.0.
fn java_min(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        f64::NAN
    } else if x == 0.0 && y == 0.0 {
        if x.is_sign_negative() { x } else { y }
    } else if x <= y {
        x
    } else {
        y
    }
}

/// Java's Math.max of doubles: NaN if either is, and 0.0 above -0.0.
fn java_max(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        f64::NAN
    } else if x == 0.0 && y == 0.0 {
        if x.is_sign_positive() { x } else { y }
    } else if x >= y {
        x
    } else {
        y
    }
}

/// `(op x)`: `op` a keyword naming one of clojure.math's one-argument
/// functions. Borrows its arguments.
///
/// # Safety
///
/// `op` and `x` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_math1(op: *mut Value, x: *mut Value) -> *mut Value {
    let op = unsafe { (*op).as_keyword() };
    let x = match unsafe { double_arg(x) } {
        Ok(x) => x,
        Err(e) => return e,
    };
    match op {
        "round" => Value::long(round(x)),
        "get-exponent" => Value::long(if x == 0.0 || !x.is_finite() {
            if x.is_finite() { -1023 } else { 1024 }
        } else {
            ((x.to_bits() >> 52) & 0x7ff) as i64 - 1023
        }),
        _ => match unary(op, x) {
            Some(result) => Value::double(result),
            None => error::raise(Kind::IllegalArgument, &format!("no math function {op}")),
        },
    }
}

/// `(op x y)`: `op` a keyword naming one of clojure.math's two-argument
/// functions of doubles, Java's `min` or `max` of doubles, or `scalb` (a
/// double and an int). Borrows its arguments.
///
/// # Safety
///
/// `op`, `x` and `y` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_math2(op: *mut Value, x: *mut Value, y: *mut Value) -> *mut Value {
    let op = unsafe { (*op).as_keyword() };
    let (x, y) = match (unsafe { double_arg(x) }, unsafe { double_arg(y) }) {
        (Ok(x), Ok(y)) => (x, y),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    if op == "scalb" {
        // Exact, one rounding at the end, as Java's: x * 2^y with 2^y a
        // double first overflows or underflows where x * 2^y does not.
        return Value::double(libm::scalbn(x, y as i32));
    }
    match binary(op, x, y) {
        Some(result) => Value::double(result),
        None => error::raise(Kind::IllegalArgument, &format!("no math function {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same double, -0.0 and 0.0 told apart, any NaN equal to any.
    fn same(a: f64, b: f64) -> bool {
        a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
    }

    #[test]
    fn round_is_javas_ties_toward_positive_infinity() {
        for (x, rounded) in [
            (-1.5, -1),
            (-2.5, -2),
            (2.5, 3),
            (-0.5, 0),
            (0.49999999999999994, 0),
            (-0.49999999999999994, 0),
            (4503599627370497.0, 4503599627370497),
            (f64::NAN, 0),
            (f64::INFINITY, i64::MAX),
            (-1.0e20, i64::MIN),
            (1.0e20, i64::MAX),
        ] {
            assert_eq!(round(x), rounded, "round({x})");
        }
    }

    #[test]
    fn min_and_max_order_signed_zeros_and_propagate_nan() {
        assert!(same(java_min(-0.0, 0.0), -0.0) && same(java_min(0.0, -0.0), -0.0));
        assert!(same(java_max(-0.0, 0.0), 0.0) && same(java_max(0.0, -0.0), 0.0));
        assert!(java_min(1.0, f64::NAN).is_nan() && java_max(f64::NAN, 1.0).is_nan());
        assert!(same(java_min(1.0, 2.0), 1.0) && same(java_max(1.0, 2.0), 2.0));
    }

    #[test]
    fn pow_has_javas_special_cases_not_c99s() {
        assert!(java_pow(1.0, f64::NAN).is_nan());
        assert!(java_pow(-1.0, f64::INFINITY).is_nan());
        assert!(java_pow(1.0, f64::NEG_INFINITY).is_nan());
        assert!(same(java_pow(f64::NAN, 0.0), 1.0) && same(java_pow(f64::NAN, -0.0), 1.0));
        assert!(same(java_pow(1.0, 5.5), 1.0));
        assert!(same(java_pow(-0.0, 3.0), -0.0) && same(java_pow(-0.0, -3.0), f64::NEG_INFINITY));
        assert!(java_pow(-8.0, 1.0 / 3.0).is_nan());
        // Exact wherever the exact result is a double, as Java requires of
        // integer arguments.
        assert!(same(java_pow(5.0, 20.0), 95367431640625.0) && same(java_pow(-2.0, 63.0), -(2f64.powi(63))));
    }

    #[test]
    fn exact_functions_are_exact() {
        let remainder = |x, y| binary("IEEE-remainder", x, y).unwrap();
        assert!(same(remainder(1.0e300, 3.0), 0.0) && same(remainder(7.5, 2.0), -0.5));
        assert!(same(remainder(-5.0, 2.0), -1.0) && same(remainder(-0.0, 1.0), -0.0));
        assert!(same(remainder(5.0, f64::INFINITY), 5.0));
        assert!(remainder(f64::INFINITY, 2.0).is_nan() && remainder(5.0, 0.0).is_nan());
        assert!(same(libm::scalbn(1.0e-300, 1100), 1.0e-300 * 2f64.powi(550) * 2f64.powi(550)));
        assert!(same(libm::scalbn(4.9e-324, 1074), 1.0));
        for (x, n) in [(1000.0, 3.0), (1.0e22, 22.0), (1.0e-5, -5.0)] {
            assert!(same(unary("log10", x).unwrap(), n), "log10({x})");
        }
    }

    #[test]
    fn odd_functions_keep_the_sign_of_zero() {
        for op in ["sin", "tan", "asin", "atan", "sinh", "tanh", "cbrt", "expm1", "log1p", "sqrt", "rint", "floor", "ceil", "signum"] {
            assert!(same(unary(op, -0.0).unwrap(), -0.0), "{op}(-0.0)");
        }
        assert!(same(unary("tanh", f64::INFINITY).unwrap(), 1.0) && same(unary("tanh", f64::NEG_INFINITY).unwrap(), -1.0));
    }
}
