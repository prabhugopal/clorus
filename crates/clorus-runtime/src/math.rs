//! The floating-point functions of `clojure.math`, and of the
//! `java.lang.Math` static methods Clojure code calls (`Math/sqrt`), as
//! Java computes them: each takes and gives doubles unless it says
//! otherwise. Arguments are numbers, converted to double as a `^double`
//! parameter converts them.

use crate::error::{self, Kind};
use crate::value::Value;

/// The number `val` is, as a double; the cast error for anything else.
unsafe fn double_arg(val: *mut Value) -> Result<f64, *mut Value> {
    crate::arithmetic::num(val).map(|n| n.as_f64())
}

/// `op` applied to the double `x`, for the one-argument functions.
fn unary(op: &str, x: f64) -> Option<f64> {
    Some(match op {
        "sin" => x.sin(),
        "cos" => x.cos(),
        "tan" => x.tan(),
        "asin" => x.asin(),
        "acos" => x.acos(),
        "atan" => x.atan(),
        "sinh" => x.sinh(),
        "cosh" => x.cosh(),
        "tanh" => x.tanh(),
        "exp" => x.exp(),
        "expm1" => x.exp_m1(),
        "log" => x.ln(),
        "log10" => x.log10(),
        "log1p" => x.ln_1p(),
        "sqrt" => x.sqrt(),
        "cbrt" => x.cbrt(),
        "to-radians" => x.to_radians(),
        "to-degrees" => x.to_degrees(),
        "ceil" => x.ceil(),
        "floor" => x.floor(),
        // Java's rint: to the nearest integer, ties to even.
        "rint" => x.round_ties_even(),
        "signum" => {
            if x.is_nan() || x == 0.0 {
                x
            } else {
                x.signum()
            }
        }
        "ulp" => ulp(x),
        "next-up" => next_toward(x, f64::INFINITY),
        "next-down" => next_toward(x, f64::NEG_INFINITY),
        _ => return None,
    })
}

/// `op` applied to the doubles `x` and `y`.
fn binary(op: &str, x: f64, y: f64) -> Option<f64> {
    Some(match op {
        "atan2" => x.atan2(y),
        "pow" => x.powf(y),
        "hypot" => x.hypot(y),
        "copy-sign" => x.copysign(y),
        "next-after" => next_toward(x, y),
        // IEEE 754's remainder: x - y*n, n the integer nearest x/y, ties to even.
        "IEEE-remainder" => {
            if y.is_infinite() && x.is_finite() {
                x
            } else {
                x - y * (x / y).round_ties_even()
            }
        }
        _ => return None,
    })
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
/// infinity, NaN as 0, saturating at the long range.
fn round(x: f64) -> i64 {
    if x.is_nan() {
        return 0;
    }
    (x + 0.5).floor() as i64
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
    unsafe {
        let op = (*op).as_keyword();
        let x = match double_arg(x) {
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
}

/// `(op x y)`: `op` a keyword naming one of clojure.math's two-argument
/// functions of doubles, or `scalb` (a double and an int). Borrows its
/// arguments.
///
/// # Safety
///
/// `op`, `x` and `y` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_math2(op: *mut Value, x: *mut Value, y: *mut Value) -> *mut Value {
    unsafe {
        let op = (*op).as_keyword();
        let (x, y) = match (double_arg(x), double_arg(y)) {
            (Ok(x), Ok(y)) => (x, y),
            (Err(e), _) | (_, Err(e)) => return e,
        };
        if op == "scalb" {
            return Value::double(x * 2f64.powi(y as i32));
        }
        match binary(op, x, y) {
            Some(result) => Value::double(result),
            None => error::raise(Kind::IllegalArgument, &format!("no math function {op}")),
        }
    }
}
