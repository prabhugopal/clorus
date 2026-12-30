//! Numbers, as Clojure's: longs, doubles, BigInts, ratios and BigDecimals.
//!
//! - An operation works in the widest kind of its operands, ranked as
//!   Clojure's `Numbers.ops`: long < BigInt < ratio < BigDecimal < double.
//!   So long op long stays a long, a BigInt makes the result a BigInt
//!   (`(+ 1N 2)` is `3N`), a ratio a ratio (a whole one a BigInt), a
//!   BigDecimal a BigDecimal (in `*math-context*`, see crate::decimal), a
//!   double a double.
//! - Long `+ - *` (and `inc`, `dec`, negation) throw "long overflow"
//!   instead of wrapping, as Clojure's default (checked) arithmetic does;
//!   the promoting forms (`+'` and the rest) give a BigInt instead.
//! - `/` of longs that do not divide evenly is a ratio (`(/ 1 3)`).
//! - Comparisons are exact except against a double, where both compare as
//!   doubles, so NaN compares false with everything.
//! - Anything that is not a number raises (nil included), and exact
//!   division by zero raises; nothing here prints and returns nil.
//!
//! Longs and doubles take a fast path that reads no BigInt or ratio.
//!
//! Ownership: every binary function borrows its arguments and returns an
//! owned value (a number, a boolean or an exception). The variadic forms
//! take the variadic calling convention (a vector of arguments plus an
//! unused environment pointer) and borrow the vector.

use crate::decimal::{Decimal, MathContext};
use crate::error::{raise, Kind};
use crate::value::{Value, ValueTag};
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{Signed, ToPrimitive, Zero};

/// A number read out of a Value, in one of Clojure's kinds.
#[derive(Clone)]
pub(crate) enum Num {
    Long(i64),
    Big(BigInt),
    Ratio(BigRational),
    Decimal(Decimal),
    Double(f64),
}

impl Num {
    /// Clojure's ranking of kinds: an operation works in the widest.
    fn rank(&self) -> u8 {
        match self {
            Num::Long(_) => 0,
            Num::Big(_) => 1,
            Num::Ratio(_) => 2,
            Num::Decimal(_) => 3,
            Num::Double(_) => 4,
        }
    }

    pub(crate) fn as_f64(&self) -> f64 {
        match self {
            Num::Long(n) => *n as f64,
            Num::Big(n) => n.to_f64().unwrap_or(f64::NAN),
            Num::Ratio(r) => r.to_f64().unwrap_or(f64::NAN),
            Num::Decimal(d) => d.to_f64(),
            Num::Double(d) => *d,
        }
    }

    /// As a BigInt (the number is a long or a BigInt).
    fn as_big(&self) -> BigInt {
        match self {
            Num::Long(n) => BigInt::from(*n),
            Num::Big(n) => n.clone(),
            _ => unreachable!("only integers widen to a BigInt"),
        }
    }

    /// As a ratio (the number is a long, BigInt or ratio).
    fn as_ratio(&self) -> BigRational {
        match self {
            Num::Ratio(r) => r.clone(),
            integer => BigRational::from_integer(integer.as_big()),
        }
    }

    /// As a decimal (the number is not a double), as Clojure's
    /// `toBigDecimal`: a ratio divided out in the math context `mc`, so one
    /// with no finite expansion raises without a precision.
    fn as_decimal(&self, mc: Option<MathContext>) -> Raises<Decimal> {
        match self {
            Num::Decimal(d) => Ok(d.clone()),
            Num::Ratio(r) => Decimal::of_integer(r.numer().clone())
                .divide(&Decimal::of_integer(r.denom().clone()), mc)
                .map_err(crate::decimal::arithmetic),
            integer => Ok(Decimal::of_integer(integer.as_big())),
        }
    }

    fn boxed(self) -> *mut Value {
        match self {
            Num::Long(n) => Value::long(n),
            Num::Big(n) => crate::bignum::bigint(n),
            Num::Ratio(r) => crate::bignum::rational(r),
            Num::Decimal(d) => crate::decimal::decimal(d),
            Num::Double(d) => Value::double(d),
        }
    }
}

/// The error Clojure raises when a non-number reaches arithmetic.
fn not_a_number(val: *mut Value) -> *mut Value {
    crate::protocols::cast_error(val, "java.lang.Number")
}

pub(crate) unsafe fn num(val: *mut Value) -> Result<Num, *mut Value> {
    if val.is_null() {
        return Err(not_a_number(val));
    }
    match unsafe { crate::value::tag_of(val) } {
        ValueTag::Long => Ok(Num::Long(unsafe { crate::value::long_of(val) })),
        ValueTag::Double => Ok(Num::Double(unsafe { (*val).as_double() })),
        ValueTag::BigInt => Ok(Num::Big(unsafe { crate::bignum::as_bigint(val) }.clone())),
        ValueTag::Ratio => Ok(Num::Ratio(unsafe { crate::bignum::as_ratio(val) }.clone())),
        ValueTag::Decimal => Ok(Num::Decimal(unsafe { crate::decimal::as_decimal(val) }.clone())),
        _ => Err(not_a_number(val)),
    }
}

fn overflow() -> *mut Value {
    raise(Kind::Arithmetic, "long overflow")
}

fn divide_by_zero() -> *mut Value {
    raise(Kind::Arithmetic, "Divide by zero")
}

/// The exception primitive long arithmetic in compiled code raises when it
/// overflows, as boxed arithmetic does.
#[no_mangle]
pub extern "C" fn clorus_long_overflow() -> *mut Value {
    overflow()
}

/// The exception primitive `quot`, `rem` and `mod` of longs in compiled
/// code raise for a zero divisor, as boxed arithmetic does.
#[no_mangle]
pub extern "C" fn clorus_divide_by_zero() -> *mut Value {
    divide_by_zero()
}

type Raises<T> = Result<T, *mut Value>;

/// A binary operation in each kind of number: its operands are first
/// widened to the wider of their two kinds.
struct Ops {
    long: fn(i64, i64) -> Raises<Num>,
    big: fn(&BigInt, &BigInt) -> Raises<Num>,
    ratio: fn(&BigRational, &BigRational) -> Raises<Num>,
    /// In the math context, which the result is rounded to.
    decimal: fn(&Decimal, &Decimal, Option<MathContext>) -> Raises<Num>,
    double: fn(f64, f64) -> Raises<Num>,
    /// What a Rust value whose type has the operator is asked for by
    /// (`clorus_interop::clojure::ADD`); None for an operation no Rust
    /// type has.
    host: Option<&'static str>,
}

/// `ops` applied to `a` and `b`, borrowed.
unsafe fn binary(a: *mut Value, b: *mut Value, ops: &Ops) -> *mut Value {
    // A Rust value is its type's operator (`Add` for `+`), when it has it.
    if let Some(name) = ops.host {
        if unsafe { crate::value::tag_of(a) } == ValueTag::Host {
            if let Some(result) = unsafe { crate::bridge::operate(name, a, Some(b)) } {
                return result.unwrap_or_else(|e| e);
            }
        }
    }
    match unsafe { apply(a, b, ops) } {
        Ok(n) => n.boxed(),
        Err(e) => e,
    }
}

unsafe fn apply(a: *mut Value, b: *mut Value, ops: &Ops) -> Raises<Num> {
    // Longs and doubles, the common case, read nothing else.
    if !a.is_null() && !b.is_null() {
        match (unsafe { crate::value::tag_of(a) }, unsafe { crate::value::tag_of(b) }) {
            (ValueTag::Long, ValueTag::Long) => return (ops.long)(unsafe { crate::value::long_of(a) }, unsafe { crate::value::long_of(b) }),
            (ValueTag::Double, ValueTag::Double) => return (ops.double)(unsafe { (*a).as_double() }, unsafe { (*b).as_double() }),
            (ValueTag::Long, ValueTag::Double) => return (ops.double)(unsafe { crate::value::long_of(a) } as f64, unsafe { (*b).as_double() }),
            (ValueTag::Double, ValueTag::Long) => return (ops.double)(unsafe { (*a).as_double() }, unsafe { crate::value::long_of(b) } as f64),
            _ => {}
        }
    }
    let (x, y) = (unsafe { num(a) }?, unsafe { num(b) }?);
    match x.rank().max(y.rank()) {
        0 => match (x, y) {
            (Num::Long(x), Num::Long(y)) => (ops.long)(x, y),
            _ => unreachable!("rank 0 is two longs"),
        },
        1 => (ops.big)(&x.as_big(), &y.as_big()),
        2 => (ops.ratio)(&x.as_ratio(), &y.as_ratio()),
        3 => {
            let mc = crate::decimal::context();
            (ops.decimal)(&x.as_decimal(mc)?, &y.as_decimal(mc)?, mc)
        }
        _ => (ops.double)(x.as_f64(), y.as_f64()),
    }
}

fn checked(n: Option<i64>) -> Raises<Num> {
    n.map(Num::Long).ok_or_else(overflow)
}

/// A long result, or the exact one as a BigInt when it overflows: the
/// promoting operators' (`+'`) long arithmetic.
fn promoted(n: Option<i64>, exact: impl FnOnce() -> BigInt) -> Raises<Num> {
    Ok(n.map_or_else(|| Num::Big(exact()), Num::Long))
}

fn big(n: BigInt) -> Raises<Num> {
    Ok(Num::Big(n))
}

fn ratio(r: BigRational) -> Raises<Num> {
    Ok(Num::Ratio(r))
}

fn double(d: f64) -> Raises<Num> {
    Ok(Num::Double(d))
}

/// A decimal result, rounded to the math context.
fn decimal(d: Result<Decimal, String>, mc: Option<MathContext>) -> Raises<Num> {
    d.and_then(|d| d.round(mc)).map(Num::Decimal).map_err(crate::decimal::arithmetic)
}

// ============================================================================
// Arithmetic
// ============================================================================

const ADD: Ops = Ops {
    long: |x, y| checked(x.checked_add(y)),
    big: |x, y| big(x + y),
    ratio: |x, y| ratio(x + y),
    decimal: |x, y, mc| decimal(Ok(x.add(y)), mc),
    double: |x, y| double(x + y),
    host: Some(clorus_interop::clojure::ADD),
};

const SUB: Ops = Ops {
    long: |x, y| checked(x.checked_sub(y)),
    big: |x, y| big(x - y),
    ratio: |x, y| ratio(x - y),
    decimal: |x, y, mc| decimal(Ok(x.subtract(y)), mc),
    double: |x, y| double(x - y),
    host: Some(clorus_interop::clojure::SUB),
};

const MUL: Ops = Ops {
    long: |x, y| checked(x.checked_mul(y)),
    big: |x, y| big(x * y),
    ratio: |x, y| ratio(x * y),
    decimal: |x, y, mc| decimal(x.multiply(y), mc),
    double: |x, y| double(x * y),
    host: Some(clorus_interop::clojure::MUL),
};

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_add(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, &ADD) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_sub(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, &SUB) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_mul(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, &MUL) }
}

/// `+'`: as `+`, but long overflow gives a BigInt.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_add_promoting(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops { long: |x, y| promoted(x.checked_add(y), || BigInt::from(x) + y), ..ADD };
    unsafe { binary(a, b, &OPS) }
}

/// `-'`: as `-`, but long overflow gives a BigInt.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_sub_promoting(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops { long: |x, y| promoted(x.checked_sub(y), || BigInt::from(x) - y), ..SUB };
    unsafe { binary(a, b, &OPS) }
}

/// `*'`: as `*`, but long overflow gives a BigInt.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_mul_promoting(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops { long: |x, y| promoted(x.checked_mul(y), || BigInt::from(x) * y), ..MUL };
    unsafe { binary(a, b, &OPS) }
}

/// `/`. Exact for longs, BigInts and ratios: a whole quotient of longs is
/// a long, any other whole quotient a BigInt, and a fraction a ratio. Exact
/// division by zero raises; double division follows IEEE (`(/ 1.0 0)` is
/// ##Inf).
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_div(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops {
        long: |x, y| match (y, x.checked_rem(y)) {
            (0, _) => Err(divide_by_zero()),
            (_, Some(0)) => promoted(x.checked_div(y), || BigInt::from(x) / y),
            _ => ratio(BigRational::new(x.into(), y.into())),
        },
        big: |x, y| match y.is_zero() {
            true => Err(divide_by_zero()),
            false => ratio(BigRational::new(x.clone(), y.clone())),
        },
        ratio: |x, y| match y.is_zero() {
            true => Err(divide_by_zero()),
            false => ratio(x / y),
        },
        decimal: |x, y, mc| match y.is_zero() {
            true => Err(divide_by_zero()),
            false => decimal(x.divide(y, mc), None),
        },
        double: |x, y| double(x / y),
        host: Some(clorus_interop::clojure::DIV),
    };
    unsafe { binary(a, b, &OPS) }
}

/// `quot`: the quotient rounded toward zero. A ratio's quotient is a
/// BigInt, as Clojure's.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_quot(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops {
        long: |x, y| match y {
            0 => Err(divide_by_zero()),
            // As Java's long division, which Clojure's quot is: the least
            // long divided by -1 is itself.
            _ => Ok(Num::Long(x.wrapping_div(y))),
        },
        big: |x, y| match y.is_zero() {
            true => Err(divide_by_zero()),
            false => big(x / y),
        },
        ratio: |x, y| match y.is_zero() {
            true => Err(divide_by_zero()),
            false => big((x / y).trunc().to_integer()),
        },
        decimal: |x, y, mc| match y.is_zero() {
            true => Err(divide_by_zero()),
            false => decimal(x.divide_to_integral(y, mc), None),
        },
        double: |x, y| match y == 0.0 {
            true => Err(divide_by_zero()),
            false => double((x / y).trunc()),
        },
        host: None,
    };
    unsafe { binary(a, b, &OPS) }
}

/// `rem`: the remainder of `quot`; its sign follows the dividend.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_rem(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { binary(a, b, &REM) }
}

const REM: Ops = Ops {
    long: |x, y| match y {
        0 => Err(divide_by_zero()),
        // i64::MIN rem -1 is 0, not an overflow.
        _ => Ok(Num::Long(x.wrapping_rem(y))),
    },
    big: |x, y| match y.is_zero() {
        true => Err(divide_by_zero()),
        false => big(x % y),
    },
    ratio: |x, y| match y.is_zero() {
        true => Err(divide_by_zero()),
        false => ratio(x - (x / y).trunc() * y),
    },
    decimal: |x, y, mc| match y.is_zero() {
        true => Err(divide_by_zero()),
        false => decimal(x.remainder(y, mc), None),
    },
    double: |x, y| match y == 0.0 {
        true => Err(divide_by_zero()),
        false => double(x % y),
    },
    host: None,
};

/// `mod`: floored remainder; its sign follows the divisor
/// (`(mod -7 3)` is 2, `(mod 7 -3)` is -2).
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_mod(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops {
        long: |x, y| {
            let r = (REM.long)(x, y)?;
            match r {
                Num::Long(r) if r != 0 && (r < 0) != (y < 0) => Ok(Num::Long(r + y)),
                r => Ok(r),
            }
        },
        big: |x, y| {
            let Num::Big(r) = (REM.big)(x, y)? else { unreachable!() };
            big(if !r.is_zero() && r.is_negative() != y.is_negative() { r + y } else { r })
        },
        ratio: |x, y| {
            let Num::Ratio(r) = (REM.ratio)(x, y)? else { unreachable!() };
            ratio(if !r.is_zero() && r.is_negative() != y.is_negative() { r + y } else { r })
        },
        decimal: |x, y, mc| {
            let Num::Decimal(r) = (REM.decimal)(x, y, mc)? else { unreachable!() };
            let crosses = !r.is_zero() && (r.signum() < 0) != (y.signum() < 0);
            decimal(Ok(if crosses { r.add(y) } else { r }), mc)
        },
        double: |x, y| {
            let Num::Double(r) = (REM.double)(x, y)? else { unreachable!() };
            double(if r != 0.0 && (r < 0.0) != (y < 0.0) { r + y } else { r })
        },
        host: None,
    };
    unsafe { binary(a, b, &OPS) }
}

/// `abs`. As Clojure, the absolute value of the smallest long is itself.
///
/// # Safety
///
/// `a` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_abs(a: *mut Value) -> *mut Value {
    unsafe {
        match num(a) {
            Ok(Num::Long(n)) => Value::long(n.wrapping_abs()),
            Ok(Num::Big(n)) => crate::bignum::bigint(n.abs()),
            Ok(Num::Ratio(r)) => crate::bignum::rational(r.abs()),
            Ok(Num::Decimal(d)) => crate::decimal::decimal(d.abs()),
            Ok(Num::Double(d)) => Value::double(d.abs()),
            Err(e) => e,
        }
    }
}

// ============================================================================
// Comparison
// ============================================================================

/// Compare two numbers: exactly, unless either is a double, when both
/// compare as doubles. `None` when unordered (a NaN is involved).
pub(crate) unsafe fn compare(a: *mut Value, b: *mut Value) -> Raises<Option<std::cmp::Ordering>> {
    const OPS: Ops = Ops {
        long: |x, y| Ok(Num::Long(x.cmp(&y) as i64)),
        big: |x, y| Ok(Num::Long(x.cmp(y) as i64)),
        ratio: |x, y| Ok(Num::Long(x.cmp(y) as i64)),
        decimal: |x, y, _| Ok(Num::Long(x.compare(y) as i64)),
        // NaN is unordered: 2 stands for it.
        double: |x, y| Ok(Num::Long(x.partial_cmp(&y).map_or(2, |o| o as i64))),
        host: None,
    };
    match unsafe { apply(a, b, &OPS) }? {
        Num::Long(-1) => Ok(Some(std::cmp::Ordering::Less)),
        Num::Long(0) => Ok(Some(std::cmp::Ordering::Equal)),
        Num::Long(1) => Ok(Some(std::cmp::Ordering::Greater)),
        _ => Ok(None),
    }
}

unsafe fn compare_with(
    a: *mut Value,
    b: *mut Value,
    holds: fn(std::cmp::Ordering) -> bool,
) -> *mut Value {
    match unsafe { compare(a, b) } {
        Ok(order) => Value::boolean(order.is_some_and(holds)),
        Err(e) => e,
    }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_lt(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_lt()) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_lte(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_le()) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_gt(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_gt()) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_gte(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { compare_with(a, b, |o| o.is_ge()) }
}

/// `==`: numeric equality across kinds (`(== 1 1.0)` is true, unlike `=`).
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_num_eq(a: *mut Value, b: *mut Value) -> *mut Value {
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
        unsafe { std::slice::from_raw_parts(args, count as usize) }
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
    op: unsafe extern "C" fn(*mut Value, *mut Value) -> *mut Value,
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
            let mut acc = unsafe { op(*first, rest[0]) };
            for next in &rest[1..] {
                if unsafe { crate::value::clorus_is_exception(acc) } {
                    break;
                }
                let combined = unsafe { op(acc, *next) };
                unsafe { crate::value::clorus_release(acc) };
                acc = combined;
            }
            acc
        }
    }
}

/// A number unchanged (but checked), as `(+ x)` and `(* x)`.
unsafe fn checked_identity(x: *mut Value) -> *mut Value {
    if unsafe { crate::value::clorus_is_number(x) } {
        unsafe { crate::value::clorus_retain(x) };
        return x;
    }
    not_a_number(x)
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_add_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { fold(frame(args, count), clorus_add, Some(0), |x| checked_identity(x), "+") }
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_mul_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { fold(frame(args, count), clorus_mul, Some(1), |x| checked_identity(x), "*") }
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_sub_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    let negate = |x: *mut Value| {
        // `(- x)` of a Rust value is its type's `Neg`, when it has it.
        if unsafe { crate::value::tag_of(x) } == ValueTag::Host {
            if let Some(result) = unsafe { crate::bridge::operate(clorus_interop::clojure::NEGATE, x, None) } {
                return result.unwrap_or_else(|e| e);
            }
        }
        let zero = Value::long(0);
        let negated = unsafe { clorus_sub(zero, x) };
        unsafe { crate::value::clorus_release(zero) };
        negated
    };
    unsafe { fold(frame(args, count), clorus_sub, None, negate, "-") }
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_div_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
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
    pairwise: unsafe extern "C" fn(*mut Value, *mut Value) -> *mut Value,
    name: &str,
) -> *mut Value {
    if args.is_empty() {
        return arity_error(name, 0);
    }
    for pair in args.windows(2) {
        let holds = unsafe { pairwise(pair[0], pair[1]) };
        if unsafe { crate::value::clorus_is_exception(holds) } {
            return holds;
        }
        let truthy = unsafe { crate::value::clorus_is_truthy(holds) } != 0;
        unsafe { crate::value::clorus_release(holds) };
        if !truthy {
            return Value::boolean(false);
        }
    }
    Value::boolean(true)
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_eq_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), crate::value::clorus_eq, "=") }
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_num_eq_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_num_eq, "==") }
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_lt_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_lt, "<") }
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_gt_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_gt, ">") }
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_lte_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_lte, "<=") }
}

/// # Safety
///
/// `args` points to `count` live values, borrowed; it may be null when `count` is 0. `_env`
/// is not read.
#[no_mangle]
pub unsafe extern "C" fn clorus_gte_variadic(args: *const *mut Value, count: i32, _env: *mut i8) -> *mut Value {
    unsafe { chain(frame(args, count), clorus_gte, ">=") }
}

// ============================================================================
// Bit operations: longs only, as Clojure.
// ============================================================================

unsafe fn long_bits(val: *mut Value) -> Result<i64, *mut Value> {
    if !val.is_null() && unsafe { crate::value::tag_of(val) } == ValueTag::Long {
        return Ok(unsafe { crate::value::long_of(val) });
    }
    Err(raise(Kind::IllegalArgument, &format!("bit operations need integers, got {}", crate::error::described(val))))
}

unsafe fn bits2(a: *mut Value, b: *mut Value, op: fn(i64, i64) -> i64) -> *mut Value {
    match (unsafe { long_bits(a) }, unsafe { long_bits(b) }) {
        (Ok(x), Ok(y)) => Value::long(op(x, y)),
        (Err(e), _) | (_, Err(e)) => e,
    }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_bit_and(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, y| x & y) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_bit_or(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, y| x | y) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_bit_xor(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, y| x ^ y) }
}

/// # Safety
///
/// `a` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_bit_not(a: *mut Value) -> *mut Value {
    unsafe {
        match long_bits(a) {
            Ok(x) => Value::long(!x),
            Err(e) => e,
        }
    }
}

/// Shifts use the low six bits of the shift count, as the JVM does
/// (`(bit-shift-left 1 65)` is 2).
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_bit_shift_left(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, n| x.wrapping_shl(n as u32)) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_bit_shift_right(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, n| x.wrapping_shr(n as u32)) }
}

/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_unsigned_bit_shift_right(a: *mut Value, b: *mut Value) -> *mut Value {
    unsafe { bits2(a, b, |x, n| (x as u64).wrapping_shr(n as u32) as i64) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{clorus_is_exception, clorus_release};

    unsafe fn long_of(v: *mut Value) -> i64 {
        unsafe { assert_eq!(crate::value::tag_of(v), ValueTag::Long); }
        unsafe { crate::value::long_of(v) }
    }

    unsafe fn bool_of(v: *mut Value) -> bool {
        unsafe { assert_eq!(crate::value::tag_of(v), ValueTag::Bool); }
        (unsafe { crate::value::clorus_is_truthy(v) }) != 0
    }

    fn with2(a: *mut Value, b: *mut Value, f: unsafe extern "C" fn(*mut Value, *mut Value) -> *mut Value) -> *mut Value {
        let r = unsafe { f(a, b) };
        unsafe { clorus_release(a) };
        unsafe { clorus_release(b) };
        r
    }

    #[test]
    fn longs_stay_exact() {
        unsafe {
            let r = with2(Value::long(42), Value::long(10), clorus_add);
            assert_eq!(long_of(r), 52);
            clorus_release(r);
            let r = with2(Value::long(6), Value::long(3), clorus_div);
            assert_eq!(long_of(r), 2);
            clorus_release(r);
        }
    }

    #[test]
    fn mixed_promotes_to_double() {
        unsafe {
            let r = with2(Value::long(42), Value::double(2.5), clorus_add);
            assert_eq!(crate::value::tag_of(r), ValueTag::Double);
            assert_eq!((*r).as_double(), 44.5);
            clorus_release(r);
        }
    }

    #[test]
    fn overflow_raises() {
        let r = with2(Value::long(i64::MAX), Value::long(1), clorus_add);
        assert!(unsafe { clorus_is_exception(r) });
        unsafe { clorus_release(r) };
    }

    /// As Clojure (Java's `/` on longs): the least long divided by -1 is
    /// itself, not an overflow.
    #[test]
    fn quot_of_the_least_long_by_minus_one_is_itself() {
        unsafe {
            let r = with2(Value::long(i64::MIN), Value::long(-1), clorus_quot);
            assert_eq!(crate::value::tag_of(r), ValueTag::Long);
            assert_eq!((*r).as_long(), i64::MIN);
            clorus_release(r);
        }
    }

    #[test]
    fn integer_division_by_zero_raises() {
        for f in [clorus_div, clorus_quot, clorus_rem, clorus_mod] {
            let r = with2(Value::long(1), Value::long(0), f);
            assert!(unsafe { clorus_is_exception(r) });
            unsafe { clorus_release(r) };
        }
    }

    #[test]
    fn non_numbers_raise() {
        let r = with2(Value::long(1), Value::keyword("a"), clorus_add);
        assert!(unsafe { clorus_is_exception(r) });
        unsafe { clorus_release(r) };
        let r = with2(Value::long(1), Value::nil(), clorus_lt);
        assert!(unsafe { clorus_is_exception(r) });
        unsafe { clorus_release(r) };
    }

    #[test]
    fn large_longs_compare_exactly() {
        unsafe {
            let r = with2(Value::long(9007199254740992), Value::long(9007199254740993), clorus_lt);
            assert!(bool_of(r));
            clorus_release(r);
        }
    }

    #[test]
    fn nan_compares_false() {
        unsafe {
            for f in [clorus_lt, clorus_lte, clorus_gt, clorus_gte, clorus_num_eq] {
                let r = with2(Value::double(f64::NAN), Value::long(1), f);
                assert!(!bool_of(r));
                clorus_release(r);
            }
        }
    }

    #[test]
    fn floored_and_truncated_remainders() {
        unsafe {
            let r = with2(Value::long(-7), Value::long(2), clorus_mod);
            assert_eq!(long_of(r), 1);
            clorus_release(r);
            let r = with2(Value::long(-7), Value::long(2), clorus_rem);
            assert_eq!(long_of(r), -1);
            clorus_release(r);
        }
    }

    #[test]
    fn bit_operations() {
        let r = with2(Value::long(0b1100), Value::long(0b1010), clorus_bit_and);
        unsafe { assert_eq!(long_of(r), 0b1000); }
        unsafe { clorus_release(r) };
        let r = with2(Value::long(1), Value::long(65), clorus_bit_shift_left);
        unsafe { assert_eq!(long_of(r), 2); }
        unsafe { clorus_release(r) };
        let r = with2(Value::long(1), Value::double(2.0), clorus_bit_and);
        unsafe { assert!(clorus_is_exception(r)); }
        unsafe { clorus_release(r) };
    }
}

// ============================================================================
// Coercions, as Clojure's: long, int, short, byte, char, double, and the
// unchecked casts that wrap instead of checking
// ============================================================================

/// `val` as an integer of the type `type_name`, within [min, max]: a long as
/// it is, a double truncated toward zero (NaN is 0, as Java casts it), a
/// BigInt as the long it holds, a ratio truncated toward zero, a character
/// as its code. Out of range is Clojure's error.
unsafe fn integral(val: *mut Value, type_name: &str, min: i64, max: i64) -> Result<i64, *mut Value> {
    let out_of_range = |shown: String| raise(Kind::IllegalArgument, &format!("Value out of range for {type_name}: {shown}"));
    let tag = if val.is_null() { ValueTag::Nil } else { unsafe { crate::value::tag_of(val) } };
    if tag == ValueTag::Decimal {
        // As Clojure's casts: through its double.
        let double = Value::double(unsafe { crate::decimal::as_decimal(val) }.to_f64());
        let result = unsafe { integral(double, type_name, min, max) };
        unsafe { crate::value::clorus_release(double) };
        return result;
    }
    let whole = match tag {
        ValueTag::BigInt => Some(unsafe { crate::bignum::as_bigint(val) }.clone()),
        ValueTag::Ratio => Some(unsafe { crate::bignum::as_ratio(val) }.trunc().to_integer()),
        _ => None,
    };
    if let Some(whole) = whole {
        // Clojure casts a BigInt to a long first: beyond one, the error
        // names long whatever the type.
        let Some(n) = whole.to_i64() else {
            return Err(raise(Kind::IllegalArgument, &format!("Value out of range for long: {whole}")));
        };
        let long = Value::long(n);
        let result = unsafe { integral(long, type_name, min, max) };
        unsafe { crate::value::clorus_release(long) };
        return result;
    }
    match tag {
        ValueTag::Long => {
            let n = unsafe { crate::value::long_of(val) };
            if n < min || n > max {
                // Clojure's int of a long that does not fit.
                return Err(if type_name == "int" { raise(Kind::Arithmetic, "integer overflow") } else { out_of_range(n.to_string()) });
            }
            Ok(n)
        }
        ValueTag::Double => {
            let d = unsafe { (*val).as_double() };
            if d < min as f64 || d > max as f64 {
                return Err(out_of_range(crate::string::format_double(d)));
            }
            Ok(if d.is_nan() { 0 } else { d.trunc() as i64 })
        }
        ValueTag::Char => {
            let n = unsafe { (*val).as_char() } as i64;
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

/// `n` as Java's `narrow` box, as `(int x)` gives one.
fn boxed_narrow(n: Result<i64, *mut Value>, narrow: crate::value::Narrow) -> *mut Value {
    n.map_or_else(|e| e, |n| Value::narrowed(n, narrow))
}

/// `(long x)`. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_to_long(x: *mut Value) -> *mut Value {
    boxed_long(unsafe { integral(x, "long", i64::MIN, i64::MAX) })
}

/// `(int x)`: a long within int's range. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_to_int(x: *mut Value) -> *mut Value {
    boxed_narrow(unsafe { integral(x, "int", i32::MIN as i64, i32::MAX as i64) }, crate::value::Narrow::Int)
}

/// `x`, a boxed array index, as Clojure's `aget` and `aset` take one: as
/// `RT.intCast` of an object, a long first, then an int, so beyond int's
/// range an error, never another element.
///
/// # Safety
///
/// `x` is a live value, borrowed.
pub(crate) unsafe fn int_index(x: *mut Value) -> Result<i64, *mut Value> {
    let n = unsafe { integral(x, "long", i64::MIN, i64::MAX) }?;
    if i32::try_from(n).is_err() {
        return Err(clorus_int_overflow());
    }
    Ok(n)
}

/// The error `(int n)` raises for a long `n` beyond int's range, as array
/// access raises it for such an index.
#[no_mangle]
pub extern "C" fn clorus_int_overflow() -> *mut Value {
    raise(Kind::Arithmetic, "integer overflow")
}

/// The error `(int d)` raises for a double `d` beyond int's range, as
/// compiled array access raises it for such an index.
#[no_mangle]
pub extern "C" fn clorus_int_out_of_range(d: f64) -> *mut Value {
    raise(Kind::IllegalArgument, &format!("Value out of range for int: {}", crate::string::format_double(d)))
}

/// `(short x)`. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_to_short(x: *mut Value) -> *mut Value {
    boxed_narrow(unsafe { integral(x, "short", i16::MIN as i64, i16::MAX as i64) }, crate::value::Narrow::Short)
}

/// `(byte x)`. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_to_byte(x: *mut Value) -> *mut Value {
    boxed_narrow(unsafe { integral(x, "byte", i8::MIN as i64, i8::MAX as i64) }, crate::value::Narrow::Byte)
}

/// `(char x)`: a character, or the character with code `x` (a UTF-16 unit,
/// as Clojure's chars are). Borrows `x`.
///
/// # Safety
///
/// `x` is a live value (`x` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_to_char(x: *mut Value) -> *mut Value {
    if !x.is_null() && unsafe { crate::value::tag_of(x) } == ValueTag::Char {
        return Value::char(unsafe { (*x).as_char() });
    }
    match unsafe { integral(x, "char", 0, 0xFFFF) } {
        Ok(code) => match char::from_u32(code as u32) {
            Some(c) => Value::char(c),
            // A lone surrogate is not a character here.
            None => raise(Kind::IllegalArgument, &format!("Value out of range for char: {code}")),
        },
        Err(e) => e,
    }
}

/// `n` rounded to the nearest float, as Java's `(float)` rounds it (a
/// long directly, not through a double, which could round twice), as the
/// double it widens to: Clorus has no Float, so a float is a double whose
/// value is a float's.
fn nearest_float(n: &Num) -> f64 {
    let f = match n {
        Num::Long(l) => *l as f32,
        n => n.as_f64() as f32,
    };
    f64::from(f)
}

/// `(float x)`: x rounded to a float, an error beyond float's range.
/// Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_to_float(x: *mut Value) -> *mut Value {
    match unsafe { num(x) } {
        Ok(n) => {
            let d = n.as_f64();
            if d.is_finite() && d.abs() > f32::MAX as f64 {
                raise(Kind::IllegalArgument, &format!("Value out of range for float: {}", crate::string::format_double(d)))
            } else {
                Value::double(nearest_float(&n))
            }
        }
        Err(e) => e,
    }
}

/// `(unchecked-float x)`: x rounded to a float, infinite beyond float's
/// range. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_unchecked_to_float(x: *mut Value) -> *mut Value {
    match unsafe { num(x) } {
        Ok(n) => Value::double(nearest_float(&n)),
        Err(e) => e,
    }
}

/// `(double x)`. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_to_double(x: *mut Value) -> *mut Value {
    unsafe {
        match num(x) {
            Ok(n) => Value::double(n.as_f64()),
            Err(e) => e,
        }
    }
}

/// `(unchecked-long x)`: truncated, saturating at long's bounds, NaN as 0,
/// as Java's cast; a BigInt or ratio's low 64 bits, as Java's `longValue`.
/// Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_unchecked_long(x: *mut Value) -> *mut Value {
    let tag = if x.is_null() { ValueTag::Nil } else { unsafe { crate::value::tag_of(x) } };
    match tag {
        ValueTag::Long => Value::long(unsafe { crate::value::long_of(x) }),
        ValueTag::Double => Value::long(unsafe { (*x).as_double() } as i64),
        ValueTag::Char => Value::long(unsafe { (*x).as_char() } as i64),
        ValueTag::BigInt => Value::long(crate::bignum::low_bits(unsafe { crate::bignum::as_bigint(x) })),
        ValueTag::Ratio => Value::long(crate::bignum::low_bits(&unsafe { crate::bignum::as_ratio(x) }.trunc().to_integer())),
        ValueTag::Decimal => Value::long(crate::bignum::low_bits(&unsafe { crate::decimal::as_decimal(x) }.to_bigint())),
        _ => not_a_number(x),
    }
}

/// `x` as an unchecked long, wrapped to a signed integer of `bits` bits
/// (8 byte, 16 short, 32 int), as Java's narrowing cast. Borrows both.
///
/// # Safety
///
/// `x` and `bits` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_unchecked_narrow(x: *mut Value, bits: *mut Value) -> *mut Value {
    let long = unsafe { clorus_unchecked_long(x) };
    if unsafe { crate::value::tag_of(long) } != ValueTag::Long || bits.is_null() || unsafe { crate::value::tag_of(bits) } != ValueTag::Long {
        return long;
    }
    let n = unsafe { crate::value::long_of(long) };
    unsafe { crate::value::clorus_release(long) };
    let bits = unsafe { crate::value::long_of(bits) }.clamp(1, 64);
    let shift = 64 - bits as u32;
    let n = n.wrapping_shl(shift).wrapping_shr(shift);
    match crate::value::Narrow::of_bits(bits) {
        Some(narrow) => Value::narrowed(n, narrow),
        None => Value::long(n),
    }
}

/// `(unchecked-add a b)`: longs wrap instead of overflowing.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_unchecked_add(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops { long: |x, y| Ok(Num::Long(x.wrapping_add(y))), ..ADD };
    unsafe { binary(a, b, &OPS) }
}

/// `(unchecked-subtract a b)`: longs wrap instead of overflowing.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_unchecked_subtract(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops { long: |x, y| Ok(Num::Long(x.wrapping_sub(y))), ..SUB };
    unsafe { binary(a, b, &OPS) }
}

/// `(unchecked-multiply a b)`: longs wrap instead of overflowing.
///
/// # Safety
///
/// `a` and `b` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_unchecked_multiply(a: *mut Value, b: *mut Value) -> *mut Value {
    const OPS: Ops = Ops { long: |x, y| Ok(Num::Long(x.wrapping_mul(y))), ..MUL };
    unsafe { binary(a, b, &OPS) }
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
    if !s.is_null() && unsafe { crate::value::tag_of(s) } == ValueTag::String {
        return Ok(unsafe { (*s).as_string() });
    }
    // Clojure's parse functions raise IllegalArgumentException here.
    Err(crate::error::raise(
        crate::error::Kind::IllegalArgument,
        &format!("expected a string, got {}", crate::error::described(s)),
    ))
}

/// `(parse-boolean s)`: true for "true", false for "false", else nil;
/// anything but a string is Clojure's error. Borrows `s`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_parse_boolean(s: *mut Value) -> *mut Value {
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
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_parse_long(s: *mut Value) -> *mut Value {
    unsafe {
        match parse_input(s) {
            Ok(text) => parse_long(text).map_or_else(Value::nil, Value::long),
            Err(e) => e,
        }
    }
}

/// `(parse-double s)`: the double `s` reads as, or nil. Borrows `s`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_parse_double(s: *mut Value) -> *mut Value {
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
