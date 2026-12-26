//! Clojure's BigDecimal (`1.5M`): an exact decimal, as Java's BigDecimal.
//!
//! - A decimal is an unscaled integer and a scale: its value is
//!   `unscaled × 10^-scale`, so `1.50M` is 150 and 2. The scale is kept
//!   through arithmetic as Java keeps it (`(* 1.50M 2)` is `3.00M`), and
//!   the text is Java's (`1.5`, `1E+3`, `1E-7`; `pr` adds the `M`).
//! - `+ - *` are exact. `/` is exact too, and throws when the quotient has
//!   no finite decimal expansion (`(/ 1M 3)`), unless `*math-context*` (bound
//!   by `with-precision`) gives a precision to round it to; the context
//!   rounds every decimal result then, as Clojure's BigDecimal ops do.
//! - `=` compares decimals by value whatever their scales (`(= 1.0M 1.00M)`),
//!   never equal to a long, ratio or double (`==` compares across kinds);
//!   hashes agree with that (Clojure's: a decimal hashes as its value with
//!   trailing zeros removed).
//!
//! Arithmetic between kinds is in crate::arithmetic, which ranks decimals
//! between ratios and doubles, as Clojure's `Numbers.ops` does.

use crate::error::{raise, Kind};
use crate::host::HostObject;
use crate::value::{Value, ValueTag};
use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::BigRational;
use num_traits::{One, Signed, ToPrimitive, Zero};
use std::cmp::Ordering;

/// An exact decimal: `unscaled × 10^-scale`.
#[derive(Clone, Debug)]
pub struct Decimal {
    pub unscaled: BigInt,
    pub scale: i32,
}

/// Java's RoundingMode: how a result that does not fit is rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    Up,
    Down,
    Ceiling,
    Floor,
    HalfUp,
    HalfDown,
    HalfEven,
    Unnecessary,
}

impl Rounding {
    pub const ALL: [Rounding; 8] = [
        Rounding::Up,
        Rounding::Down,
        Rounding::Ceiling,
        Rounding::Floor,
        Rounding::HalfUp,
        Rounding::HalfDown,
        Rounding::HalfEven,
        Rounding::Unnecessary,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Rounding::Up => "UP",
            Rounding::Down => "DOWN",
            Rounding::Ceiling => "CEILING",
            Rounding::Floor => "FLOOR",
            Rounding::HalfUp => "HALF_UP",
            Rounding::HalfDown => "HALF_DOWN",
            Rounding::HalfEven => "HALF_EVEN",
            Rounding::Unnecessary => "UNNECESSARY",
        }
    }

    pub fn named(name: &str) -> Option<Rounding> {
        Rounding::ALL.into_iter().find(|r| r.name() == name)
    }
}

/// Java's MathContext: a precision (significant digits; 0 is unlimited)
/// and how to round to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MathContext {
    pub precision: u32,
    pub rounding: Rounding,
}

const NON_TERMINATING: &str = "Non-terminating decimal expansion; no exact representable decimal result.";
const ROUNDING_NECESSARY: &str = "Rounding necessary";

type Result<T> = std::result::Result<T, String>;

fn ten_to(power: u32) -> BigInt {
    num_traits::pow(BigInt::from(10), power as usize)
}

/// The number of decimal digits of `n` (1 for zero).
fn digits(n: &BigInt) -> u32 {
    if n.is_zero() {
        return 1;
    }
    n.magnitude().to_string().len() as u32
}

fn scale_of(scale: i64) -> Result<i32> {
    i32::try_from(scale).map_err(|_| if scale > 0 { "Underflow".to_string() } else { "Overflow".to_string() })
}

/// `numerator / divisor` rounded to an integer as `mode` says; Err when
/// `mode` is Unnecessary and it does not divide exactly.
fn divide_rounded(numerator: &BigInt, divisor: &BigInt, mode: Rounding) -> Result<BigInt> {
    let (n, d) = if divisor.is_negative() { (-numerator, -divisor) } else { (numerator.clone(), divisor.clone()) };
    // Truncated toward zero, as Java's division is.
    let (quotient, remainder) = (&n / &d, &n % &d);
    if remainder.is_zero() {
        return Ok(quotient);
    }
    let twice = remainder.abs() * 2;
    let away = match mode {
        Rounding::Up => true,
        Rounding::Down => false,
        Rounding::Ceiling => n.is_positive(),
        Rounding::Floor => n.is_negative(),
        Rounding::HalfUp => twice >= d,
        Rounding::HalfDown => twice > d,
        Rounding::HalfEven => twice > d || (twice == d && quotient.is_odd()),
        Rounding::Unnecessary => return Err(ROUNDING_NECESSARY.to_string()),
    };
    Ok(if away { quotient + n.signum() } else { quotient })
}

impl Decimal {
    pub fn new(unscaled: BigInt, scale: i32) -> Decimal {
        Decimal { unscaled, scale }
    }

    pub fn of_integer(n: BigInt) -> Decimal {
        Decimal::new(n, 0)
    }

    /// Java's `new BigDecimal(String)`: `[sign] digits [. digits] [e [sign]
    /// digits]`.
    pub fn parse(text: &str) -> Result<Decimal> {
        let (sign, rest) = match text.as_bytes().first() {
            Some(b'-') => ("-", &text[1..]),
            Some(b'+') => ("", &text[1..]),
            _ => ("", text),
        };
        let (significand, exponent) = match rest.find(['e', 'E']) {
            Some(at) => (&rest[..at], Some(&rest[at + 1..])),
            None => (rest, None),
        };
        let (whole, fraction) = significand.split_once('.').unwrap_or((significand, ""));
        if let Some(bad) = whole.chars().chain(fraction.chars()).find(|c| !c.is_ascii_digit()) {
            return Err(format!(
                "Character {bad} is neither a decimal digit number, decimal point, nor \"e\" notation exponential mark."
            ));
        }
        if whole.is_empty() && fraction.is_empty() {
            return Err("No digits found.".to_string());
        }
        let exponent: i64 = match exponent {
            None => 0,
            Some(e) => {
                let digits = e.strip_prefix(['+', '-']).unwrap_or(e);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("No exponent digits.".to_string());
                }
                e.parse().map_err(|_| "Exponent overflow.".to_string())?
            }
        };
        let unscaled: BigInt = format!("{sign}{whole}{fraction}").parse().map_err(|_| "No digits found.".to_string())?;
        let scale = scale_of(fraction.len() as i64 - exponent).map_err(|_| "Scale out of range.".to_string())?;
        Ok(Decimal::new(unscaled, scale))
    }

    /// Java's `BigDecimal.valueOf(double)`: the double's shortest decimal.
    pub fn of_double(d: f64) -> Result<Decimal> {
        if !d.is_finite() {
            return Err("Infinite or NaN".to_string());
        }
        let (unscaled, scale) = crate::bignum::java_decimal(d);
        Ok(Decimal::new(unscaled, scale_of(scale)?))
    }

    pub fn is_zero(&self) -> bool {
        self.unscaled.is_zero()
    }

    pub fn signum(&self) -> i64 {
        self.unscaled.signum().to_i64().unwrap_or(0)
    }

    /// The number of significant digits of its unscaled value.
    pub fn precision(&self) -> u32 {
        digits(&self.unscaled)
    }

    pub fn negate(&self) -> Decimal {
        Decimal::new(-&self.unscaled, self.scale)
    }

    pub fn abs(&self) -> Decimal {
        Decimal::new(self.unscaled.abs(), self.scale)
    }

    /// Its value as a fraction.
    pub fn to_rational(&self) -> BigRational {
        if self.scale >= 0 {
            BigRational::new(self.unscaled.clone(), ten_to(self.scale as u32))
        } else {
            BigRational::from_integer(&self.unscaled * ten_to(self.scale.unsigned_abs()))
        }
    }

    /// Its unscaled value at `scale` (no less than its own).
    fn unscaled_at(&self, scale: i32) -> BigInt {
        &self.unscaled * ten_to((scale as i64 - self.scale as i64) as u32)
    }

    pub fn add(&self, other: &Decimal) -> Decimal {
        let scale = self.scale.max(other.scale);
        Decimal::new(self.unscaled_at(scale) + other.unscaled_at(scale), scale)
    }

    pub fn subtract(&self, other: &Decimal) -> Decimal {
        self.add(&other.negate())
    }

    pub fn multiply(&self, other: &Decimal) -> Result<Decimal> {
        let scale = scale_of(self.scale as i64 + other.scale as i64)?;
        Ok(Decimal::new(&self.unscaled * &other.unscaled, scale))
    }

    pub fn compare(&self, other: &Decimal) -> Ordering {
        let scale = self.scale.max(other.scale);
        self.unscaled_at(scale).cmp(&other.unscaled_at(scale))
    }

    /// Java's `round(mc)`: to `mc`'s precision, as every result in a math
    /// context is.
    pub fn round(&self, mc: Option<MathContext>) -> Result<Decimal> {
        let Some(mc) = mc.filter(|mc| mc.precision > 0) else { return Ok(self.clone()) };
        let mut result = self.clone();
        while result.precision() > mc.precision {
            let drop = result.precision() - mc.precision;
            let unscaled = divide_rounded(&result.unscaled, &ten_to(drop), mc.rounding)?;
            // Rounding up can carry a digit (9.99 -> 10.0): round again.
            result = Decimal::new(unscaled, scale_of(result.scale as i64 - drop as i64)?);
        }
        Ok(result)
    }

    /// Java's `divide`: exact, with the preferred scale (this scale less the
    /// divisor's) or the least larger one that represents the quotient;
    /// with a precision, the quotient rounded to it.
    pub fn divide(&self, divisor: &Decimal, mc: Option<MathContext>) -> Result<Decimal> {
        if divisor.is_zero() {
            return Err("Divide by zero".to_string());
        }
        let preferred = self.scale as i64 - divisor.scale as i64;
        let quotient = self.to_rational() / divisor.to_rational();
        if quotient.is_zero() {
            return Ok(Decimal::new(BigInt::zero(), clamped(preferred)));
        }
        match mc.filter(|mc| mc.precision > 0) {
            None => exact(&quotient, preferred),
            Some(mc) => rounded(&quotient, preferred, mc),
        }
    }

    /// Java's `divideToIntegralValue`: the quotient truncated to an integer,
    /// at the preferred scale where it can be.
    pub fn divide_to_integral(&self, divisor: &Decimal, mc: Option<MathContext>) -> Result<Decimal> {
        if divisor.is_zero() {
            return Err("Divide by zero".to_string());
        }
        let preferred = self.scale as i64 - divisor.scale as i64;
        let quotient = self.to_rational() / divisor.to_rational();
        let integral = Decimal::of_integer(quotient.trunc().to_integer());
        if let Some(mc) = mc.filter(|mc| mc.precision > 0) {
            if integral.strip_trailing_zeros().precision() > mc.precision && !integral.is_zero() {
                return Err("Division impossible".to_string());
            }
        }
        let mut result = integral.strip_zeros_to(preferred);
        if (result.scale as i64) < preferred {
            result = result.with_scale(clamped(preferred), Rounding::Unnecessary)?;
        }
        Ok(result)
    }

    /// Java's `remainder`: this less the integral quotient times the divisor.
    pub fn remainder(&self, divisor: &Decimal, mc: Option<MathContext>) -> Result<Decimal> {
        let integral = self.divide_to_integral(divisor, mc)?;
        Ok(self.subtract(&integral.multiply(divisor)?))
    }

    /// Java's `setScale(scale, mode)`.
    pub fn with_scale(&self, scale: i32, mode: Rounding) -> Result<Decimal> {
        if scale >= self.scale {
            return Ok(Decimal::new(self.unscaled_at(scale), scale));
        }
        let drop = (self.scale as i64 - scale as i64) as u32;
        Ok(Decimal::new(divide_rounded(&self.unscaled, &ten_to(drop), mode)?, scale))
    }

    /// Java's `stripTrailingZeros`: the same value at the least scale (zero
    /// is 0, at scale 0).
    pub fn strip_trailing_zeros(&self) -> Decimal {
        if self.is_zero() {
            return Decimal::new(BigInt::zero(), 0);
        }
        self.strip_zeros_to(i64::MIN)
    }

    /// Trailing zeros removed while the scale is above `scale`.
    fn strip_zeros_to(&self, scale: i64) -> Decimal {
        let ten = BigInt::from(10);
        let mut result = self.clone();
        while (result.scale as i64) > scale && !result.unscaled.is_zero() {
            let (quotient, remainder) = result.unscaled.div_rem(&ten);
            if !remainder.is_zero() {
                break;
            }
            result = Decimal::new(quotient, result.scale - 1);
        }
        result
    }

    /// Java's `ulp`: one unit in its last place.
    pub fn ulp(&self) -> Decimal {
        Decimal::new(BigInt::one(), self.scale)
    }

    /// The integer part, truncated (Java's `toBigInteger`).
    pub fn to_bigint(&self) -> BigInt {
        if self.scale <= 0 {
            &self.unscaled * ten_to(self.scale.unsigned_abs())
        } else {
            &self.unscaled / ten_to(self.scale as u32)
        }
    }

    /// The nearest double (Java's `doubleValue`).
    pub fn to_f64(&self) -> f64 {
        self.to_java_string().parse().unwrap_or(f64::NAN)
    }

    /// Java's `toString`: plain when the scale is not negative and the
    /// exponent is at least -6, else scientific (`1E+3`, `1.5E-7`).
    pub fn to_java_string(&self) -> String {
        let coefficient = self.unscaled.magnitude().to_string();
        let sign = if self.unscaled.is_negative() { "-" } else { "" };
        let adjusted = -(self.scale as i64) + (coefficient.len() as i64 - 1);
        if self.scale >= 0 && adjusted >= -6 {
            return format!("{sign}{}", plain(&coefficient, self.scale));
        }
        let (first, rest) = coefficient.split_at(1);
        let point = if rest.is_empty() { String::new() } else { format!(".{rest}") };
        let exponent_sign = if adjusted >= 0 { "+" } else { "" };
        format!("{sign}{first}{point}E{exponent_sign}{adjusted}")
    }

    /// Java's `toPlainString`: never scientific.
    pub fn to_plain_string(&self) -> String {
        let coefficient = self.unscaled.magnitude().to_string();
        let sign = if self.unscaled.is_negative() { "-" } else { "" };
        if self.scale <= 0 {
            let zeros = if self.unscaled.is_zero() { String::new() } else { "0".repeat(self.scale.unsigned_abs() as usize) };
            return format!("{sign}{coefficient}{zeros}");
        }
        format!("{sign}{}", plain(&coefficient, self.scale))
    }

    /// Clojure's `hash` of it: Java's `hashCode` of the value with trailing
    /// zeros removed (zero's is 0), so equal decimals of any scale agree.
    pub fn hasheq(&self) -> i32 {
        if self.is_zero() {
            return 0;
        }
        self.strip_trailing_zeros().java_hash()
    }

    /// Java's `hashCode`: of the unscaled value, and the scale.
    pub fn java_hash(&self) -> i32 {
        crate::bignum::java_biginteger_hash(&self.unscaled).wrapping_mul(31).wrapping_add(self.scale)
    }
}

/// `coefficient` (digits) with a decimal point `scale` places from its end.
fn plain(coefficient: &str, scale: i32) -> String {
    let scale = scale as usize;
    if scale == 0 {
        coefficient.to_string()
    } else if coefficient.len() > scale {
        let (whole, fraction) = coefficient.split_at(coefficient.len() - scale);
        format!("{whole}.{fraction}")
    } else {
        format!("0.{}{coefficient}", "0".repeat(scale - coefficient.len()))
    }
}

fn clamped(scale: i64) -> i32 {
    scale.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// The exact decimal of `q` (non-zero), at the preferred scale or the least
/// larger one that holds it; Err when it has no finite expansion.
fn exact(q: &BigRational, preferred: i64) -> Result<Decimal> {
    let mut denominator = q.denom().clone();
    let (mut twos, mut fives) = (0i64, 0i64);
    let (two, five) = (BigInt::from(2), BigInt::from(5));
    while denominator.is_even() {
        denominator /= &two;
        twos += 1;
    }
    while (&denominator % &five).is_zero() {
        denominator /= &five;
        fives += 1;
    }
    if !denominator.is_one() {
        return Err(NON_TERMINATING.to_string());
    }
    let least = if q.is_integer() {
        // A whole number's least scale is less its trailing zeros: 10000's
        // is -4 (1E+4).
        Decimal::of_integer(q.numer().clone()).strip_trailing_zeros().scale as i64
    } else {
        twos.max(fives)
    };
    let scale = scale_of(preferred.max(least))?;
    let unscaled = if scale >= 0 {
        (q * BigRational::from_integer(ten_to(scale as u32))).to_integer()
    } else {
        (q / BigRational::from_integer(ten_to(scale.unsigned_abs()))).to_integer()
    };
    Ok(Decimal::new(unscaled, scale))
}

/// `q` (non-zero) rounded to `mc`'s precision, then with trailing zeros
/// removed down to the preferred scale, as Java's `divide(d, mc)`.
fn rounded(q: &BigRational, preferred: i64, mc: MathContext) -> Result<Decimal> {
    // The exponent of its leading digit: 10^e <= |q| < 10^(e+1).
    let magnitude = q.abs();
    let (numerator, denominator) = (magnitude.numer(), magnitude.denom());
    let mut exponent = digits(numerator) as i64 - digits(denominator) as i64;
    let at = |e: i64| -> BigRational {
        if e >= 0 {
            BigRational::from_integer(ten_to(e as u32))
        } else {
            BigRational::new(BigInt::one(), ten_to(e.unsigned_abs() as u32))
        }
    };
    if magnitude < at(exponent) {
        exponent -= 1;
    }
    let scale = mc.precision as i64 - 1 - exponent;
    let scaled = q * at(scale);
    let mut unscaled = divide_rounded(scaled.numer(), scaled.denom(), mc.rounding)?;
    let mut scale = scale;
    if digits(&unscaled) > mc.precision {
        unscaled /= BigInt::from(10);
        scale -= 1;
    }
    Ok(Decimal::new(unscaled, scale_of(scale)?).strip_zeros_to(preferred))
}

// ============================================================================
// Values
// ============================================================================

/// A decimal value. Owned.
pub fn decimal(d: Decimal) -> *mut Value {
    Value::from_ptr(ValueTag::Decimal, Box::into_raw(Box::new(d)) as *mut u8)
}

/// The decimal of a BigDecimal value (caller ensures the tag).
pub(crate) unsafe fn as_decimal<'a>(val: *mut Value) -> &'a Decimal {
    &*((*val).as_ptr() as *const Decimal)
}

/// Free a decimal's number; the caller frees the value.
pub(crate) unsafe fn release(val: *mut Value) {
    drop(Box::from_raw((*val).as_ptr() as *mut Decimal));
}

/// How `pr` shows a decimal: `1.5M`.
pub(crate) unsafe fn printed(val: *mut Value) -> String {
    format!("{}M", as_decimal(val).to_java_string())
}

/// How `str` shows a decimal: `1.5`.
pub(crate) unsafe fn text(val: *mut Value) -> String {
    as_decimal(val).to_java_string()
}

/// The decimal of a literal's text (`1.5M`), None when it is not one.
pub fn literal(text: &str) -> Option<*mut Value> {
    Decimal::parse(text.strip_suffix('M')?).ok().map(decimal)
}

/// The error an arithmetic failure (`Rounding necessary`) raises.
pub fn arithmetic(message: String) -> *mut Value {
    raise(Kind::Arithmetic, &message)
}

/// The math context decimal arithmetic rounds to: `*math-context*`'s
/// value in this thread, None when it is nil (unlimited, exact).
pub fn context() -> Option<MathContext> {
    let value = crate::var::core_value("*math-context*");
    let context = unsafe { crate::host::downcast::<MathContextObject>(value) }.map(|c| c.0);
    unsafe { crate::value::clorus_release(value) };
    context
}

// ============================================================================
// MathContext and RoundingMode, as host objects
// ============================================================================

/// A `java.math.MathContext`, as `with-precision` binds `*math-context*`
/// to.
pub struct MathContextObject(pub MathContext);

impl HostObject for MathContextObject {
    fn class(&self) -> &'static str {
        "MathContext"
    }

    unsafe fn method(&self, _this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
        match (name, args) {
            ("getPrecision", []) => Some(Value::long(self.0.precision as i64)),
            ("getRoundingMode", []) => Some(rounding_mode(self.0.rounding)),
            _ => None,
        }
    }

    fn equals(&self, other: &dyn HostObject) -> bool {
        other.as_any().downcast_ref::<MathContextObject>().is_some_and(|o| o.0 == self.0)
    }

    fn hash(&self) -> Option<i32> {
        Some((self.0.precision as i32).wrapping_mul(31).wrapping_add(self.0.rounding as i32))
    }

    fn text(&self) -> Option<String> {
        Some(format!("precision={} roundingMode={}", self.0.precision, self.0.rounding.name()))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A `java.math.RoundingMode` (`RoundingMode/HALF_UP`).
pub struct RoundingModeObject(pub Rounding);

impl HostObject for RoundingModeObject {
    fn class(&self) -> &'static str {
        "RoundingMode"
    }

    unsafe fn method(&self, _this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
        match (name, args) {
            ("name", []) => Some(Value::string(self.0.name())),
            ("ordinal", []) => Some(Value::long(self.0 as i64)),
            _ => None,
        }
    }

    fn equals(&self, other: &dyn HostObject) -> bool {
        other.as_any().downcast_ref::<RoundingModeObject>().is_some_and(|o| o.0 == self.0)
    }

    fn hash(&self) -> Option<i32> {
        Some(self.0 as i32)
    }

    fn text(&self) -> Option<String> {
        Some(self.0.name().to_string())
    }

    fn compare(&self, other: &dyn HostObject) -> Option<Ordering> {
        other.as_any().downcast_ref::<RoundingModeObject>().map(|o| (self.0 as u8).cmp(&(o.0 as u8)))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn rounding_mode(rounding: Rounding) -> *mut Value {
    crate::host::host_value(RoundingModeObject(rounding))
}

unsafe fn rounding_of(val: *mut Value) -> Option<Rounding> {
    crate::host::downcast::<RoundingModeObject>(val).map(|r| r.0)
}

/// `RoundingMode/HALF_UP` and the others: the mode named `name` (a
/// string, borrowed).
///
/// # Safety
///
/// `name` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_rounding_mode(name: *mut Value) -> *mut Value {
    let Some(name) = (unsafe { crate::host::string_arg(name) }) else {
        return crate::error::expected_but(name, "a string");
    };
    match Rounding::named(name) {
        Some(rounding) => rounding_mode(rounding),
        None => raise(Kind::IllegalArgument, &format!("No enum constant java.math.RoundingMode.{name}")),
    }
}

/// `(MathContext. precision)` and `(MathContext. precision mode)`: the
/// precision a long, the mode a RoundingMode (HALF_UP when nil). Borrows
/// its arguments.
///
/// # Safety
///
/// `precision` and `mode` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_math_context(precision: *mut Value, mode: *mut Value) -> *mut Value {
    unsafe {
        let Some(precision) = crate::host::int_arg(precision) else {
            return crate::error::expected_but(precision, "a precision (a long)");
        };
        if precision < 0 || precision > u32::MAX as i64 {
            return raise(Kind::IllegalArgument, "Digits < 0");
        }
        let rounding = if mode.is_null() || crate::value::tag_of(mode) == ValueTag::Nil {
            Rounding::HalfUp
        } else {
            match rounding_of(mode) {
                Some(rounding) => rounding,
                None => return crate::error::expected_but(mode, "a RoundingMode"),
            }
        };
        crate::host::host_value(MathContextObject(MathContext { precision: precision as u32, rounding }))
    }
}

// ============================================================================
// clojure.core functions over decimals
// ============================================================================

/// `(BigDecimal. unscaled scale)`: the decimal `unscaled × 10^-scale`, the
/// unscaled value an integer, the scale a long within int's range.
/// Borrows both.
///
/// # Safety
///
/// `unscaled` and `scale` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_decimal_of(unscaled: *mut Value, scale: *mut Value) -> *mut Value {
    unsafe {
        let unscaled = match if unscaled.is_null() { ValueTag::Nil } else { crate::value::tag_of(unscaled) } {
            ValueTag::Long => BigInt::from(crate::value::long_of(unscaled)),
            ValueTag::BigInt => crate::bignum::as_bigint(unscaled).clone(),
            _ => return crate::error::expected_but(unscaled, "an integer"),
        };
        match crate::host::int_arg(scale).and_then(|s| i32::try_from(s).ok()) {
            Some(scale) => decimal(Decimal::new(unscaled, scale)),
            None => crate::error::expected_but(scale, "a scale (an int)"),
        }
    }
}

/// `(BigDecimal. d)` of a double: its exact binary value, as Java's
/// `new BigDecimal(double)` (`(BigDecimal. 0.1)` has 55 digits), where
/// `bigdec` gives its shortest decimal. Borrows `d`.
///
/// # Safety
///
/// `d` is a live value (`d` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_decimal_exact(d: *mut Value) -> *mut Value {
    unsafe {
        if d.is_null() || crate::value::tag_of(d) != ValueTag::Double {
            return crate::error::expected_but(d, "a double");
        }
        let value = (*d).as_double();
        let Some(q) = BigRational::from_float(value) else {
            return number_format("Infinite or NaN");
        };
        if q.is_zero() {
            return decimal(Decimal::new(BigInt::zero(), 0));
        }
        match exact(&q, 0) {
            Ok(d) => decimal(d),
            Err(e) => arithmetic(e),
        }
    }
}

/// `(bigdec x)`: x as a decimal. A long or BigInt exactly; a double as its
/// shortest decimal (`(bigdec 0.1)` is `0.1M`); a ratio divided out, in the
/// math context (`(bigdec 1/3)` throws without one); a string read as
/// Java reads one. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value (`x` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_bigdec(x: *mut Value) -> *mut Value {
    unsafe {
        if x.is_null() || crate::value::tag_of(x) == ValueTag::Nil {
            return raise(Kind::Nil, "Cannot make a decimal of nil");
        }
        let result = match crate::value::tag_of(x) {
            ValueTag::Decimal => {
                crate::value::clorus_retain(x);
                return x;
            }
            ValueTag::Long => Ok(Decimal::of_integer(BigInt::from(crate::value::long_of(x)))),
            ValueTag::BigInt => Ok(Decimal::of_integer(crate::bignum::as_bigint(x).clone())),
            ValueTag::Double => Decimal::of_double((*x).as_double()).map_err(|e| number_format(&e)),
            ValueTag::Ratio => {
                let r = crate::bignum::as_ratio(x);
                Decimal::of_integer(r.numer().clone())
                    .divide(&Decimal::of_integer(r.denom().clone()), context())
                    .map_err(arithmetic)
            }
            ValueTag::String => Decimal::parse((*x).as_string()).map_err(|e| number_format(&e)),
            _ => return crate::protocols::cast_error(x, "java.lang.Number"),
        };
        match result {
            Ok(d) => decimal(d),
            Err(e) => e,
        }
    }
}

fn number_format(message: &str) -> *mut Value {
    crate::error::raise_class("NumberFormatException", message)
}

/// `(.method d args…)` on a decimal, as Java's BigDecimal: scale,
/// precision, unscaledValue, stripTrailingZeros, toPlainString, setScale,
/// ulp, signum, negate, abs, toBigInteger and the conversions.
pub(crate) unsafe fn method(this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
    let d = as_decimal(this);
    let ok = |r: Result<Decimal>| match r {
        Ok(d) => decimal(d),
        Err(e) => arithmetic(e),
    };
    Some(match (name, args) {
        ("scale", []) => Value::long(d.scale as i64),
        ("precision", []) => Value::long(d.precision() as i64),
        ("signum", []) => Value::long(d.signum()),
        ("unscaledValue", []) => crate::bignum::reduced(d.unscaled.clone()),
        ("stripTrailingZeros", []) => decimal(d.strip_trailing_zeros()),
        ("toPlainString", []) => Value::string(&d.to_plain_string()),
        ("toString", []) => Value::string(&d.to_java_string()),
        ("toEngineeringString", []) => Value::string(&d.to_java_string()),
        ("ulp", []) => decimal(d.ulp()),
        ("negate", []) => decimal(d.negate()),
        ("abs", []) => decimal(d.abs()),
        ("toBigInteger", []) => crate::bignum::reduced(d.to_bigint()),
        ("longValue" | "intValue", []) => Value::long(crate::bignum::low_bits(&d.to_bigint())),
        ("doubleValue" | "floatValue", []) => Value::double(d.to_f64()),
        ("hashCode", []) => Value::long(d.java_hash() as i64),
        ("setScale", [scale]) | ("setScale", [scale, _]) => {
            let Some(scale) = crate::host::int_arg(*scale).and_then(|s| i32::try_from(s).ok()) else {
                return Some(crate::error::expected_but(*scale, "a scale (an int)"));
            };
            let mode = match args.get(1) {
                None => Rounding::Unnecessary,
                Some(mode) => match rounding_of(*mode) {
                    Some(mode) => mode,
                    None => return Some(crate::error::expected_but(*mode, "a RoundingMode")),
                },
            };
            ok(d.with_scale(scale, mode))
        }
        ("compareTo", [other]) if !other.is_null() && crate::value::tag_of(*other) == ValueTag::Decimal => {
            Value::long(d.compare(as_decimal(*other)) as i64)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Decimal {
        Decimal::parse(text).unwrap()
    }

    fn mc(precision: u32, rounding: Rounding) -> Option<MathContext> {
        Some(MathContext { precision, rounding })
    }

    #[test]
    fn reads_and_shows_as_java() {
        for (text, shown) in [
            ("1.5", "1.5"),
            ("1.50", "1.50"),
            ("-0.0", "0.0"),
            ("1e3", "1E+3"),
            ("1.5e-3", "0.0015"),
            ("123.456e2", "12345.6"),
            ("0.0000001", "1E-7"),
            ("0.000001", "0.000001"),
            ("0.00", "0.00"),
        ] {
            assert_eq!(d(text).to_java_string(), shown, "{text}");
        }
        assert_eq!(d("1e3").to_plain_string(), "1000");
        assert!(Decimal::parse("abc").is_err());
    }

    #[test]
    fn arithmetic_keeps_java_scales() {
        assert_eq!(d("1.5").add(&d("2.25")).to_java_string(), "3.75");
        assert_eq!(d("1.50").multiply(&d("2")).unwrap().to_java_string(), "3.00");
        let quotient = |a: &str, b: &str| d(a).divide(&d(b), None).map(|q| q.to_java_string());
        assert_eq!(quotient("1", "4").unwrap(), "0.25");
        assert_eq!(quotient("6", "2").unwrap(), "3");
        assert_eq!(quotient("1.00", "2").unwrap(), "0.50");
        assert_eq!(quotient("1.5", "0.25").unwrap(), "6");
        assert_eq!(quotient("1e3", "1").unwrap(), "1E+3");
        assert_eq!(quotient("100", "0.01").unwrap(), "1.00E+4");
        assert_eq!(quotient("1", "3").unwrap_err(), NON_TERMINATING);
        assert_eq!(d("7.5").divide_to_integral(&d("2"), None).unwrap().to_java_string(), "3.0");
        assert_eq!(d("7.5").remainder(&d("2"), None).unwrap().to_java_string(), "1.5");
        assert_eq!(d("-7.5").remainder(&d("2"), None).unwrap().to_java_string(), "-1.5");
    }

    #[test]
    fn rounds_in_a_math_context() {
        let divided = |a: &str, b: &str, c| d(a).divide(&d(b), c).unwrap().to_java_string();
        assert_eq!(divided("1", "3", mc(5, Rounding::HalfUp)), "0.33333");
        assert_eq!(divided("5", "2", mc(2, Rounding::HalfUp)), "2.5");
        assert_eq!(divided("-1", "3", mc(2, Rounding::Floor)), "-0.34");
        assert_eq!(divided("1", "3", mc(2, Rounding::Ceiling)), "0.34");
        assert_eq!(divided("2", "3", mc(2, Rounding::Down)), "0.66");
        assert_eq!(divided("1.00", "4", mc(10, Rounding::HalfUp)), "0.25");
        let rounded = |text: &str, c| d(text).round(c).unwrap().to_java_string();
        assert_eq!(rounded("2.2345", mc(3, Rounding::HalfUp)), "2.23");
        assert_eq!(rounded("2.25", mc(2, Rounding::HalfEven)), "2.2");
        assert_eq!(rounded("2.35", mc(2, Rounding::HalfEven)), "2.4");
        assert_eq!(rounded("2.5", mc(1, Rounding::HalfDown)), "2");
        assert_eq!(rounded("9.99", mc(2, Rounding::HalfUp)), "10");
        assert_eq!(rounded("12346", mc(3, Rounding::HalfUp)), "1.23E+4");
        assert!(d("1").divide(&d("3"), mc(2, Rounding::Unnecessary)).is_err());
    }

    #[test]
    fn equal_values_hash_alike_and_compare_equal() {
        assert_eq!(d("1.0").hasheq(), d("1.00").hasheq());
        assert_eq!(d("0").hasheq(), d("0.00").hasheq());
        assert_eq!(d("1.5").compare(&d("1.50")), Ordering::Equal);
        assert_eq!(d("1.500").strip_trailing_zeros().to_java_string(), "1.5");
        assert_eq!(d("100").strip_trailing_zeros().to_java_string(), "1E+2");
        assert_eq!(d("1.55").with_scale(1, Rounding::HalfUp).unwrap().to_java_string(), "1.6");
        assert!(d("1.55").with_scale(1, Rounding::Unnecessary).is_err());
    }
}
