//! Clojure's arbitrary-precision numbers: BigInt (`1N`) and Ratio (`1/2`).
//!
//! - A BigInt holds an integer of any size. Arithmetic with one stays a
//!   BigInt (`(+ 1N 2)` is `3N`), as Clojure's BigInt ops do; long
//!   arithmetic that overflows throws, unless it is the promoting kind
//!   (`+'` and the rest), which gives a BigInt.
//! - A Ratio is an exact fraction, reduced, its denominator positive and
//!   never 1: a ratio result that is whole is a BigInt (`(+ 1/2 1/2)` is
//!   `1N`), and long division that divides evenly is a long (`(/ 4 2)`).
//! - Printed, a BigInt carries its `N` (`pr`, `print`), except through
//!   `str`; a Ratio prints as `1/2`. Hashes are Clojure's: a BigInt within a
//!   long's range hashes as that long, so `(= 1 1N)` keys find each other.
//!
//! Arithmetic itself is in crate::arithmetic, which ranks numbers as
//! Clojure's `Numbers.ops` does: long < BigInt < ratio < double.

use crate::error::{cast, raise, Kind};
use crate::value::{Value, ValueTag};
use num_bigint::{BigInt, Sign};
use num_rational::BigRational;
use num_traits::{ToPrimitive, Zero};

/// A BigInt value. Owned.
pub fn bigint(n: BigInt) -> *mut Value {
    Value::from_ptr(ValueTag::BigInt, Box::into_raw(Box::new(n)) as *mut u8)
}

/// `r` as a value: a BigInt when it is whole, else a Ratio. Owned.
pub fn rational(r: BigRational) -> *mut Value {
    if r.is_integer() {
        return bigint(r.to_integer());
    }
    Value::from_ptr(ValueTag::Ratio, Box::into_raw(Box::new(r)) as *mut u8)
}

/// `n` as the smallest integer value that holds it: a long when it fits,
/// else a BigInt. Owned.
pub fn reduced(n: BigInt) -> *mut Value {
    match n.to_i64() {
        Some(long) => Value::long(long),
        None => bigint(n),
    }
}

/// The integer of a BigInt value (caller ensures the tag).
pub(crate) unsafe fn as_bigint<'a>(val: *mut Value) -> &'a BigInt {
    unsafe { &*((*val).as_ptr() as *const BigInt) }
}

/// The fraction of a Ratio value (caller ensures the tag).
pub(crate) unsafe fn as_ratio<'a>(val: *mut Value) -> &'a BigRational {
    unsafe { &*((*val).as_ptr() as *const BigRational) }
}

/// Free a BigInt or Ratio's number; the caller frees the value.
pub(crate) unsafe fn release(val: *mut Value) {
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::BigInt => drop(unsafe { Box::from_raw((*val).as_ptr() as *mut BigInt) }),
        ValueTag::Ratio => drop(unsafe { Box::from_raw((*val).as_ptr() as *mut BigRational) }),
        _ => {}
    }
}

/// How `pr` and `print` show a BigInt or Ratio: `12N`, `1/2`.
pub(crate) unsafe fn printed(val: *mut Value) -> String {
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::BigInt => unsafe { format!("{}N", as_bigint(val)) },
        _ => unsafe { text(val) },
    }
}

/// How `str` shows a BigInt or Ratio: `12`, `1/2`.
pub(crate) unsafe fn text(val: *mut Value) -> String {
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::BigInt => (unsafe { as_bigint(val) }).to_string(),
        _ => {
            let r = unsafe { as_ratio(val) };
            format!("{}/{}", r.numer(), r.denom())
        }
    }
}

/// The value of a literal's canonical text (`12N`, `1/2`, `1.5M`), as the reader
/// gives it (see clorus_syntax::lexer::number). None if it is not one.
pub fn literal(text: &str) -> Option<*mut Value> {
    if text.ends_with('M') {
        return crate::decimal::literal(text);
    }
    if let Some(digits) = text.strip_suffix('N') {
        return digits.parse::<BigInt>().ok().map(bigint);
    }
    let (n, d) = text.split_once('/')?;
    let (n, d) = (n.parse::<BigInt>().ok()?, d.parse::<BigInt>().ok()?);
    (!d.is_zero()).then(|| rational(BigRational::new(n, d)))
}

/// A BigInt or ratio literal in compiled code: its canonical text, a C
/// string. Owned.
///
/// # Safety
///
/// `text` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn clorus_number_literal(text: *const std::os::raw::c_char) -> *mut Value {
    let text = unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy();
    literal(&text).unwrap_or_else(|| raise(Kind::IllegalArgument, &format!("Invalid number: {text}")))
}

// ============================================================================
// Hashing and equality, as Clojure's
// ============================================================================

/// Java's `BigInteger.hashCode`: the magnitude's 32-bit words, most
/// significant first, folded by 31, times the sign.
pub(crate) fn java_biginteger_hash(n: &BigInt) -> i32 {
    let (sign, words) = n.to_u32_digits();
    let hash = words.iter().rev().fold(0i32, |h, word| h.wrapping_mul(31).wrapping_add(*word as i32));
    match sign {
        Sign::Minus => hash.wrapping_neg(),
        Sign::NoSign => 0,
        Sign::Plus => hash,
    }
}

/// `(hash x)` of a BigInt or Ratio: a BigInt within a long's range as that
/// long (BigInt.hasheq), a larger one as Java's BigInteger; a Ratio as
/// Java's `Ratio.hashCode`, its parts' hashes combined.
pub(crate) unsafe fn hasheq(val: *mut Value) -> i32 {
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::BigInt => {
            let n = unsafe { as_bigint(val) };
            n.to_i64().map_or_else(|| java_biginteger_hash(n), crate::hash::hash_long)
        }
        _ => ratio_hash(unsafe { as_ratio(val) }),
    }
}

/// Java's `hashCode` of a BigInt or Ratio (`.hashCode`).
pub(crate) unsafe fn java_hash(val: *mut Value) -> i32 {
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::BigInt => {
            let n = unsafe { as_bigint(val) };
            n.to_i64().map_or_else(|| java_biginteger_hash(n), |l| (l ^ (l >> 32)) as i32)
        }
        _ => ratio_hash(unsafe { as_ratio(val) }),
    }
}

fn ratio_hash(r: &BigRational) -> i32 {
    java_biginteger_hash(r.numer()) ^ java_biginteger_hash(r.denom())
}

/// `=` between integers, a long and a BigInt or two BigInts: by value, as
/// Clojure's `=` treats them as one category.
pub(crate) unsafe fn integers_equal(a: *mut Value, b: *mut Value) -> bool {
    let of = |v: *mut Value| match unsafe { crate::value::tag_of(v) } {
        ValueTag::Long => Some(std::borrow::Cow::Owned(BigInt::from(unsafe { crate::value::long_of(v) }))),
        ValueTag::BigInt => Some(std::borrow::Cow::Borrowed(unsafe { as_bigint(v) })),
        _ => None,
    };
    matches!((of(a), of(b)), (Some(x), Some(y)) if x == y)
}

// ============================================================================
// clojure.core functions over them
// ============================================================================

/// The error Clojure's `NumberFormatException` stands for.
fn number_format(message: &str) -> *mut Value {
    crate::error::raise_class("NumberFormatException", message)
}

/// A finite double's exact decimal as Java's `BigDecimal.valueOf` takes it,
/// from its shortest repr (`Double.toString`): the unscaled digits and the
/// scale, so the value is `unscaled / 10^scale` (0.1 is 1 and 1, not the
/// binary value's 55 digits).
pub(crate) fn java_decimal(d: f64) -> (BigInt, i64) {
    let shown = crate::string::format_double(d);
    let (mantissa, exponent) = match shown.split_once('E') {
        Some((m, e)) => (m, e.parse::<i64>().unwrap_or(0)),
        None => (shown.as_str(), 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits: BigInt = format!("{whole}{fraction}").parse().unwrap_or_default();
    (digits, fraction.len() as i64 - exponent)
}

fn ten_to(power: i64) -> BigInt {
    num_traits::pow(BigInt::from(10), power.unsigned_abs() as usize)
}

/// `(bigint x)`: x as a BigInt. A double is truncated (as its decimal,
/// Java's BigDecimal); a ratio is truncated; a string is read as a decimal
/// integer. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_bigint(x: *mut Value) -> *mut Value {
    let tag = if x.is_null() { ValueTag::Nil } else { unsafe { crate::value::tag_of(x) } };
    match tag {
        ValueTag::Long => bigint(BigInt::from(unsafe { crate::value::long_of(x) })),
        ValueTag::BigInt => {
            unsafe { crate::value::clorus_retain(x) };
            x
        }
        ValueTag::Ratio => bigint(unsafe { as_ratio(x) }.trunc().to_integer()),
        ValueTag::Decimal => bigint(unsafe { crate::decimal::as_decimal(x) }.to_bigint()),
        ValueTag::Double => {
            let d = unsafe { (*x).as_double() };
            if !d.is_finite() {
                return number_format(&format!("bigint needs a finite number, got {}", crate::error::described(x)));
            }
            let (unscaled, scale) = java_decimal(d);
            bigint(if scale <= 0 { unscaled * ten_to(scale) } else { unscaled / ten_to(scale) })
        }
        ValueTag::String => {
            let s = unsafe { (*x).as_string() };
            let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
            match s.parse::<BigInt>() {
                Ok(n) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => bigint(n),
                _ => number_format(&format!("not an integer: {s:?}")),
            }
        }
        _ => cast(x, "java.lang.Number"),
    }
}

/// `(rationalize x)`: a double as the exact ratio of its decimal (0.1 is
/// 1/10, 1.0 is 1N), as Clojure's; an integer or ratio as it is. Borrows
/// `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_rationalize(x: *mut Value) -> *mut Value {
    let tag = if x.is_null() { ValueTag::Nil } else { unsafe { crate::value::tag_of(x) } };
    match tag {
        ValueTag::Long | ValueTag::BigInt | ValueTag::Ratio => {
            unsafe { crate::value::clorus_retain(x) };
            x
        }
        // Its exact value: a ratio, or a BigInt when whole ((rationalize
        // 1M) is 1N).
        ValueTag::Decimal => {
            let r = unsafe { crate::decimal::as_decimal(x) }.to_rational();
            if r.is_integer() { bigint(r.to_integer()) } else { rational(r) }
        }
        ValueTag::Double => {
            let d = unsafe { (*x).as_double() };
            if !d.is_finite() {
                return number_format(&format!("rationalize needs a finite number, got {}", crate::error::described(x)));
            }
            let (unscaled, scale) = java_decimal(d);
            if scale <= 0 {
                bigint(unscaled * ten_to(scale))
            } else {
                rational(BigRational::new(unscaled, ten_to(scale)))
            }
        }
        _ => cast(x, "java.lang.Number"),
    }
}

/// `(numerator r)` and `(denominator r)` of a ratio: a long when it fits,
/// else a BigInt. Borrows `r`.
unsafe fn ratio_part(r: *mut Value, part: fn(&BigRational) -> &BigInt) -> *mut Value {
    if r.is_null() || unsafe { crate::value::tag_of(r) } != ValueTag::Ratio {
        return cast(r, "clojure.lang.Ratio");
    }
    reduced(part(unsafe { as_ratio(r) }).clone())
}

/// # Safety
///
/// `r` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_numerator(r: *mut Value) -> *mut Value {
    unsafe { ratio_part(r, |r| r.numer()) }
}

/// # Safety
///
/// `r` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_denominator(r: *mut Value) -> *mut Value {
    unsafe { ratio_part(r, |r| r.denom()) }
}

/// The low 64 bits of `n`, two's complement, as Java's `longValue`.
pub fn low_bits(n: &BigInt) -> i64 {
    let mask = BigInt::from(u64::MAX);
    (n & mask).to_u64().unwrap_or(0) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::clorus_release;

    #[test]
    fn hashes_as_clojure() {
        // (hash 99999999999999999999) in Clojure 1.12.
        let big: BigInt = "99999999999999999999".parse().unwrap();
        assert_eq!(java_biginteger_hash(&big), 1882487351);
        assert_eq!(java_biginteger_hash(&-big.clone()), -1882487351);
        unsafe {
            let one = bigint(BigInt::from(1));
            assert_eq!(hasheq(one), crate::hash::hash_long(1));
            clorus_release(one);
            let half = literal("1/2").unwrap();
            assert_eq!(hasheq(half), 3);
            clorus_release(half);
        }
    }

    #[test]
    fn reads_and_prints_literals() {
        unsafe {
            for (text, printed_text, str_text) in [("12N", "12N", "12"), ("-1/2", "-1/2", "-1/2"), ("4/2", "2N", "2")] {
                let v = literal(text).unwrap();
                assert_eq!(printed(v), printed_text);
                assert_eq!(super::text(v), str_text);
                clorus_release(v);
            }
            assert!(literal("1/0").is_none());
            assert!(literal("x").is_none());
        }
    }

    #[test]
    fn decimals_of_doubles_are_javas() {
        assert_eq!(java_decimal(0.1), (BigInt::from(1), 1));
        assert_eq!(java_decimal(1.0), (BigInt::from(10), 1));
        // "1.0E23": 10 / 10^-22.
        assert_eq!(java_decimal(1e23), (BigInt::from(10), -22));
        assert_eq!(java_decimal(-1.25), (BigInt::from(-125), 2));
    }

    #[test]
    fn low_bits_wrap_as_java() {
        let n: BigInt = "18446744073709551617".parse().unwrap();
        assert_eq!(low_bits(&n), 1);
        assert_eq!(low_bits(&BigInt::from(-1)), -1);
    }
}
