//! `format`, as Clojure's: Java's `java.util.Formatter`.
//!
//! A specifier is `%[index$][flags][width][.precision]conversion`.
//! Conversions: `b` `s` `c` `d` `o` `x` `e` `f` `g` (and their upper-case
//! forms), `%` and `n`. Flags: `-` (left-justify), `#` (alternate form),
//! `+` (always a sign), ` ` (a space for positive numbers), `0` (zero
//! padding), `,` (grouping) and `(` (negative numbers in parentheses).
//!
//! Floating-point output rounds as Java's does: half up, on the shortest
//! decimal digits that read back as the double (so `%.1f` of 0.15 is 0.2 and
//! `%.0f` of 2.5 is 3). An argument that does not fit its specifier is an
//! error saying what it needs and what it got (`%d needs an integer`).
//!
//! `%c` takes a long as well as a character: Clorus' ints are longs, and
//! Clojure's `(format "%c" (int 65))` gives "A".

// The C ABI that compiled code calls: some exports take raw value pointers
// but are not yet marked `unsafe`, and some unsafe functions do not yet
// document their `# Safety` contract. Temporary, until the audit in
// https://github.com/prabhugopal/clorus/issues/12 settles each contract.
#![allow(clippy::not_unsafe_ptr_arg_deref, clippy::missing_safety_doc)]

use crate::value::{Value, ValueTag};

/// One parsed specifier.
struct Spec {
    /// An explicit argument (`2$`), 1-based.
    index: Option<usize>,
    left: bool,
    alternate: bool,
    plus: bool,
    space: bool,
    zero: bool,
    group: bool,
    parens: bool,
    width: Option<usize>,
    precision: Option<usize>,
    conversion: char,
    /// The specifier as written, for errors.
    text: String,
}

/// The error for `val` given to the conversion `%conversion`.
fn mismatch(conversion: char, val: *mut Value) -> String {
    let wants = match conversion.to_ascii_lowercase() {
        'd' | 'o' | 'x' => "an integer",
        'e' | 'f' | 'g' | 'a' => "a number",
        'c' => "a character",
        _ => "a value",
    };
    format!("format: %{conversion} needs {wants}, got {}", crate::error::described(val))
}

/// Parse the specifier starting just after a `%` at `chars[*at]`.
fn parse_spec(chars: &[char], at: &mut usize) -> Result<Spec, String> {
    let start = *at;
    let digits = |at: &mut usize| {
        let from = *at;
        while *at < chars.len() && chars[*at].is_ascii_digit() {
            *at += 1;
        }
        (from < *at).then(|| chars[from..*at].iter().collect::<String>())
    };
    // An argument index is digits followed by `$`.
    let mut index = None;
    let save = *at;
    if let Some(n) = digits(at) {
        if chars.get(*at) == Some(&'$') {
            *at += 1;
            index = n.parse().ok();
        } else {
            *at = save;
        }
    }
    let mut spec = Spec {
        index,
        left: false,
        alternate: false,
        plus: false,
        space: false,
        zero: false,
        group: false,
        parens: false,
        width: None,
        precision: None,
        conversion: ' ',
        text: String::new(),
    };
    while let Some(&c) = chars.get(*at) {
        match c {
            '-' => spec.left = true,
            '#' => spec.alternate = true,
            '+' => spec.plus = true,
            ' ' => spec.space = true,
            '0' => spec.zero = true,
            ',' => spec.group = true,
            '(' => spec.parens = true,
            _ => break,
        }
        *at += 1;
    }
    spec.width = digits(at).and_then(|n| n.parse().ok());
    if chars.get(*at) == Some(&'.') {
        *at += 1;
        spec.precision = Some(digits(at).and_then(|n| n.parse().ok()).ok_or("Missing precision")?);
    }
    let conversion = *chars.get(*at).ok_or_else(|| format!("format: the specifier '%{}' is incomplete", chars[start..].iter().collect::<String>()))?;
    *at += 1;
    spec.conversion = conversion;
    spec.text = std::iter::once('%').chain(chars[start..*at].iter().copied()).collect();
    Ok(spec)
}

/// Pad `body` to the specifier's width: on the right when left-justified,
/// else on the left.
fn pad(spec: &Spec, body: String) -> String {
    let len = body.chars().count();
    match spec.width {
        Some(width) if width > len => {
            let fill = " ".repeat(width - len);
            if spec.left {
                body + &fill
            } else {
                fill + &body
            }
        }
        _ => body,
    }
}

fn upper_if(spec: &Spec, s: String) -> String {
    if spec.conversion.is_ascii_uppercase() {
        s.to_uppercase()
    } else {
        s
    }
}

/// Insert `,` between groups of three digits of an integer's digits.
fn group(digits: &str) -> String {
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A signed number's text from its magnitude: the sign, the zero padding
/// and the parentheses the flags ask for, as Java lays them out.
fn signed(spec: &Spec, negative: bool, magnitude: String) -> String {
    let (prefix, suffix) = match (negative, spec.parens) {
        (true, true) => ("(", ")"),
        (true, false) => ("-", ""),
        (false, _) if spec.plus => ("+", ""),
        (false, _) if spec.space => (" ", ""),
        _ => ("", ""),
    };
    let mut magnitude = magnitude;
    if spec.zero && !spec.left {
        if let Some(width) = spec.width {
            let used = prefix.len() + suffix.len() + magnitude.chars().count();
            if width > used {
                magnitude = "0".repeat(width - used) + &magnitude;
            }
        }
    }
    pad(spec, format!("{prefix}{magnitude}{suffix}"))
}

/// The shortest decimal digits of `x` (> 0, finite) that read back as `x`,
/// with the exponent of the first: x = 0.d1d2... * 10^(exp + 1).
fn shortest_digits(x: f64) -> (Vec<u8>, i32) {
    let text = format!("{x:e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let digits = mantissa.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
    (digits, exponent.parse().unwrap_or(0))
}

/// Round `digits` (with exponent `exp`) half up to `keep` digits. Returns
/// the kept digits and the exponent, which grows when rounding carries.
fn round_half_up(mut digits: Vec<u8>, mut exp: i32, keep: i32) -> (Vec<u8>, i32) {
    if keep < 0 {
        return (vec![0], exp);
    }
    let keep = keep as usize;
    if keep >= digits.len() {
        digits.resize(keep, 0);
        return (digits, exp);
    }
    let up = digits[keep] >= 5;
    digits.truncate(keep);
    if up {
        let mut i = keep;
        loop {
            if i == 0 {
                digits.insert(0, 1);
                exp += 1;
                digits.truncate(keep.max(1));
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    if digits.is_empty() {
        digits.push(0);
    }
    (digits, exp)
}

/// A number's magnitude as decimal digits: the digits (most significant
/// first, the first not zero) and the exponent of the first, so 12.5 is
/// `[1, 2, 5]` and 1. None for zero.
type Digits = Option<(Vec<u8>, i32)>;

/// The digits of a double (>= 0, finite): its shortest decimal, as Java's
/// formatter rounds from.
fn double_digits(x: f64) -> Digits {
    (x != 0.0).then(|| shortest_digits(x))
}

/// The digits of a BigDecimal's magnitude: exactly its own.
fn decimal_digits(d: &crate::decimal::Decimal) -> Digits {
    if d.is_zero() {
        return None;
    }
    let text = d.unscaled.magnitude().to_string();
    let exp = text.len() as i32 - 1 - d.scale;
    Some((text.bytes().map(|b| b - b'0').collect(), exp))
}

/// A magnitude with `precision` digits after the point: the integer digits
/// and the fraction digits.
fn fixed(magnitude: &Digits, precision: usize) -> (String, String) {
    let Some((digits, exp)) = magnitude.clone() else {
        return ("0".into(), "0".repeat(precision));
    };
    let keep = exp + 1 + precision as i32;
    let (digits, exp) = if keep <= 0 {
        // Below the last place kept: it rounds to zero, or up to one unit.
        let unit = keep == 0 && digits[0] >= 5;
        (vec![u8::from(unit)], -(precision as i32))
    } else {
        round_half_up(digits, exp, keep)
    };
    // Lay the digits out from 10^exp down to 10^-precision.
    let mut integer = String::new();
    let mut fraction = String::new();
    for place in (-(precision as i32)..=exp.max(0)).rev() {
        let at = exp - place;
        let digit = if at >= 0 && (at as usize) < digits.len() { digits[at as usize] } else { 0 };
        let c = (b'0' + digit) as char;
        if place >= 0 {
            integer.push(c);
        } else {
            fraction.push(c);
        }
    }
    let integer = integer.trim_start_matches('0');
    (if integer.is_empty() { "0".into() } else { integer.into() }, fraction)
}

/// A magnitude in scientific notation with `precision` digits after the
/// point: `d.ddd` and the exponent.
fn scientific(magnitude: &Digits, precision: usize) -> (String, i32) {
    let Some((digits, exp)) = magnitude.clone() else {
        let fraction = "0".repeat(precision);
        return (if precision > 0 { format!("0.{fraction}") } else { "0".into() }, 0);
    };
    let (digits, exp) = round_half_up(digits, exp, precision as i32 + 1);
    let text: String = digits.iter().map(|d| (b'0' + d) as char).collect();
    let mantissa = if precision > 0 { format!("{}.{}", &text[..1], &text[1..]) } else { text };
    (mantissa, exp)
}

fn exponent_text(exp: i32) -> String {
    format!("e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
}

/// Format a number argument for `d o x e f g`.
unsafe fn number(spec: &Spec, val: *mut Value) -> Result<String, String> {
    let tag = if val.is_null() { ValueTag::Nil } else { crate::value::tag_of(val) };
    let conversion = spec.conversion.to_ascii_lowercase();
    match (conversion, tag) {
        ('d', ValueTag::Long) => {
            let n = crate::value::long_of(val);
            let digits = n.unsigned_abs().to_string();
            let digits = if spec.group { group(&digits) } else { digits };
            Ok(signed(spec, n < 0, digits))
        }
        ('o' | 'x', ValueTag::Long) => {
            let n = crate::value::long_of(val) as u64;
            let (body, prefix) = if conversion == 'o' { (format!("{n:o}"), "0") } else { (format!("{n:x}"), "0x") };
            let body = if spec.alternate { format!("{prefix}{body}") } else { body };
            let body = if spec.zero { signed(spec, false, body) } else { pad(spec, body) };
            Ok(upper_if(spec, body))
        }
        ('e' | 'f' | 'g', ValueTag::Double | ValueTag::Decimal) => {
            let (negative, magnitude) = if tag == ValueTag::Decimal {
                let d = crate::decimal::as_decimal(val);
                (d.signum() < 0, decimal_digits(d))
            } else {
                let x = (*val).as_double();
                if x.is_nan() || x.is_infinite() {
                    let text = if x.is_nan() { "NaN" } else { "Infinity" };
                    let spec_without_zero = Spec { zero: false, ..clone_spec(spec) };
                    return Ok(signed(&spec_without_zero, x < 0.0, text.into()));
                }
                (x.is_sign_negative() && x != 0.0, double_digits(x.abs()))
            };
            let magnitude = &magnitude;
            let precision = spec.precision.unwrap_or(6);
            let body = match conversion {
                'f' => float_fixed(spec, magnitude, precision),
                'e' => {
                    let (mantissa, exp) = scientific(magnitude, precision);
                    mantissa + &exponent_text(exp)
                }
                _ => {
                    // %g: `precision` significant digits, fixed when the
                    // rounded value is in [10^-4, 10^precision), else
                    // scientific.
                    let p = precision.max(1);
                    let (_, exp) = scientific(magnitude, p - 1);
                    if magnitude.is_none() || (-4..p as i32).contains(&exp) {
                        float_fixed(spec, magnitude, (p as i32 - 1 - exp).max(0) as usize)
                    } else {
                        let (mantissa, exp) = scientific(magnitude, p - 1);
                        mantissa + &exponent_text(exp)
                    }
                }
            };
            Ok(upper_if(spec, signed(spec, negative, body)))
        }
        _ => Err(mismatch(spec.conversion, val)),
    }
}

fn float_fixed(spec: &Spec, magnitude: &Digits, precision: usize) -> String {
    let (integer, fraction) = fixed(magnitude, precision);
    let integer = if spec.group { group(&integer) } else { integer };
    if precision == 0 && !spec.alternate {
        integer
    } else {
        format!("{integer}.{fraction}")
    }
}

fn clone_spec(spec: &Spec) -> Spec {
    Spec {
        index: spec.index,
        left: spec.left,
        alternate: spec.alternate,
        plus: spec.plus,
        space: spec.space,
        zero: spec.zero,
        group: spec.group,
        parens: spec.parens,
        width: spec.width,
        precision: spec.precision,
        conversion: spec.conversion,
        text: spec.text.clone(),
    }
}

/// Format one argument.
unsafe fn argument(spec: &Spec, val: *mut Value) -> Result<String, String> {
    let tag = if val.is_null() { ValueTag::Nil } else { crate::value::tag_of(val) };
    match spec.conversion.to_ascii_lowercase() {
        'b' => {
            let truth = match tag {
                ValueTag::Nil => false,
                ValueTag::Bool => (*val).as_bool(),
                _ => true,
            };
            Ok(upper_if(spec, pad(spec, truncate(spec, truth.to_string()))))
        }
        's' => {
            let text = if tag == ValueTag::Nil { "null".to_string() } else { crate::string::value_to_rust_string(val) };
            Ok(upper_if(spec, pad(spec, truncate(spec, text))))
        }
        'c' => {
            let c = match tag {
                ValueTag::Char => Some((*val).as_char()),
                ValueTag::Long => u32::try_from(crate::value::long_of(val)).ok().and_then(char::from_u32),
                ValueTag::Nil => return Ok(pad(spec, "null".into())),
                _ => return Err(mismatch(spec.conversion, val)),
            };
            let c = c.ok_or_else(|| format!("Code point = 0x{:x}", crate::value::long_of(val)))?;
            Ok(upper_if(spec, pad(spec, c.to_string())))
        }
        'd' | 'o' | 'x' | 'e' | 'f' | 'g' if tag == ValueTag::Nil => Ok(pad(spec, "null".into())),
        'd' | 'o' | 'x' | 'e' | 'f' | 'g' => number(spec, val),
        other => Err(format!("Conversion = '{other}'")),
    }
}

fn truncate(spec: &Spec, text: String) -> String {
    match spec.precision {
        Some(p) => text.chars().take(p).collect(),
        None => text,
    }
}

/// Format `template` with `args`, as Java's `String.format`.
pub unsafe fn format(template: &str, args: &[*mut Value]) -> Result<String, String> {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::new();
    let mut next = 0;
    let mut at = 0;
    while at < chars.len() {
        if chars[at] != '%' {
            out.push(chars[at]);
            at += 1;
            continue;
        }
        at += 1;
        let spec = parse_spec(&chars, &mut at)?;
        match spec.conversion {
            '%' => out.push_str(&pad(&spec, "%".into())),
            'n' => out.push('\n'),
            _ => {
                let position = match spec.index {
                    Some(i) => i.checked_sub(1).ok_or_else(|| format!("Illegal format argument index = {i}"))?,
                    None => {
                        next += 1;
                        next - 1
                    }
                };
                let val = *args.get(position).ok_or_else(|| format!("format: no argument for {}", spec.text))?;
                out.push_str(&argument(&spec, val)?);
            }
        }
    }
    Ok(out)
}

/// `(format fmt & args)`: `args` is a vector (or nil). Borrows both.
#[no_mangle]
pub extern "C" fn clorus_format(template: *mut Value, args: *mut Value) -> *mut Value {
    unsafe {
        if template.is_null() || crate::value::tag_of(template) != ValueTag::String {
            return crate::protocols::cast_error(template, "java.lang.String");
        }
        let mut values = Vec::new();
        if !args.is_null() && crate::value::tag_of(args) == ValueTag::Vector {
            let vector = (*args).as_ptr() as *mut crate::vector::PersistentVector;
            for i in 0..(*vector).count() {
                values.push(crate::vector::PersistentVector::nth(vector, i));
            }
        }
        let result = format((*template).as_string(), &values);
        for v in values {
            crate::value::clorus_release(v);
        }
        match result {
            Ok(text) => Value::string(&text),
            Err(message) => crate::error::raise(crate::error::Kind::IllegalArgument, &message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(template: &str, args: Vec<*mut Value>) -> Result<String, String> {
        let result = unsafe { format(template, &args) };
        for a in args {
            crate::value::clorus_release(a);
        }
        result
    }

    #[test]
    fn formats_as_java() {
        let l = Value::long;
        let d = Value::double;
        assert_eq!(f("%d|%5d|%-5d|%05d|%+d|%,d", vec![l(42), l(42), l(42), l(42), l(42), l(1234567)]).unwrap(),
                   "42|   42|42   |00042|+42|1,234,567");
        assert_eq!(f("%f|%.2f|%8.3f|%-8.1f|%.0f", vec![d(1.23456), d(1.23456), d(1.23456), d(1.23456), d(2.5)]).unwrap(),
                   "1.234560|1.23|   1.235|1.2     |3");
        assert_eq!(f("%e|%.2e|%E", vec![d(12345.678), d(12345.678), d(0.00012)]).unwrap(),
                   "1.234568e+04|1.23e+04|1.200000E-04");
        assert_eq!(f("%x|%X|%o|%08x", vec![l(255), l(255), l(8), l(255)]).unwrap(), "ff|FF|10|000000ff");
        assert_eq!(f("%g|%.3g", vec![d(12345.678), d(0.000123)]).unwrap(), "12345.7|0.000123");
        assert_eq!(f("%.1f|%.2f|%.0f|%.0f", vec![d(0.15), d(0.125), d(0.5), d(9.5)]).unwrap(), "0.2|0.13|1|10");
        assert_eq!(f("%.3f|%f|%.2f", vec![d(0.0004), d(0.0), d(-1.005)]).unwrap(), "0.000|0.000000|-1.01");
        assert_eq!(f("%(d|%(.1f| %d", vec![l(-5), d(-2.25), l(3)]).unwrap(), "(5)|(2.3)| 3");
        assert_eq!(f("%x", vec![l(-1)]).unwrap(), "ffffffffffffffff");
        assert_eq!(f("%s %s", vec![Value::string("a")]).unwrap_err(), "format: no argument for %s");
        assert_eq!(f("%d", vec![Value::string("x")]).unwrap_err(), "format: %d needs an integer, got the string \"x\"");
        assert_eq!(f("%d", vec![d(1.5)]).unwrap_err(), "format: %d needs an integer, got the double 1.5");
        assert_eq!(f("%2$s %1$s%%%n", vec![Value::string("a"), Value::string("b")]).unwrap(), "b a%\n");
    }
}
