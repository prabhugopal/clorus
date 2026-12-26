//! The static methods of `java.lang`'s Character, Integer, Long, Double
//! and Boolean that Clojure code calls (`Character/isDigit`,
//! `Integer/parseInt`), as Java's. Each `Class/method` symbol stands for
//! a core function (see `clorus_syntax::protocols::host_static_method`)
//! that calls one of these.

use crate::error::{self, Kind};
use crate::host::{int_arg, string_arg};
use crate::value::{Value, ValueTag};

/// A character argument: a character, or a code point.
unsafe fn char_arg(val: *mut Value) -> Option<char> {
    match crate::value::tag_of(val) {
        ValueTag::Char => Some((*val).as_char()),
        ValueTag::Long => char::from_u32(crate::value::long_of(val) as u32),
        _ => None,
    }
}

/// `(Character/op c)`: `op` a keyword naming one of Character's one
/// argument methods. The case conversions give back what they were
/// given: a character for a character, a code point for a code point.
/// Borrows its arguments.
///
/// # Safety
///
/// `op` and `c` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_character(op: *mut Value, c: *mut Value) -> *mut Value {
    unsafe {
        let op = (*op).as_keyword();
        let Some(ch) = char_arg(c) else {
            return error::cast(c, "java.lang.Character");
        };
        let same_kind = |out: char| {
            if crate::value::tag_of(c) == ValueTag::Char {
                Value::char(out)
            } else {
                Value::long(out as i64)
            }
        };
        match op {
            "isDigit" => Value::boolean(ch.is_numeric() && ch.is_ascii_digit() || is_unicode_digit(ch)),
            "isLetter" | "isAlphabetic" => Value::boolean(ch.is_alphabetic()),
            "isLetterOrDigit" => Value::boolean(ch.is_alphanumeric()),
            // Java's isWhitespace: Unicode spaces but the no-break ones,
            // and the ASCII controls \t \n \u000B \f \r \u001C-\u001F.
            "isWhitespace" => Value::boolean(
                (ch.is_whitespace() && !matches!(ch, '\u{00A0}' | '\u{2007}' | '\u{202F}' | '\u{0085}'))
                    || ('\u{1C}'..='\u{1F}').contains(&ch),
            ),
            "isSpaceChar" => Value::boolean(matches!(ch, ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}')),
            "isUpperCase" => Value::boolean(ch.is_uppercase()),
            "isLowerCase" => Value::boolean(ch.is_lowercase()),
            "isISOControl" => Value::boolean(ch.is_control()),
            "toUpperCase" => same_kind(single(ch.to_uppercase()).unwrap_or(ch)),
            "toLowerCase" => same_kind(single(ch.to_lowercase()).unwrap_or(ch)),
            "toString" | "valueOf" if op == "toString" => Value::string(&ch.to_string()),
            "valueOf" => Value::char(ch),
            "getNumericValue" => Value::long(ch.to_digit(36).map_or(-1, |d| d as i64)),
            _ => error::raise(Kind::IllegalArgument, &format!("no method Character/{op}")),
        }
    }
}

/// A case mapping that is one character (Java's char methods map those
/// with longer ones to themselves).
fn single(mut chars: impl Iterator<Item = char>) -> Option<char> {
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

/// A decimal digit of any script, as Java's isDigit (Unicode class Nd).
fn is_unicode_digit(ch: char) -> bool {
    ch.is_numeric() && !ch.is_ascii() && ch.to_digit(10).is_none() && char::is_alphanumeric(ch) && {
        // Nd digits come in runs of ten starting at a zero.
        let code = ch as u32;
        (0..10).any(|offset| code >= offset && char::from_u32(code - offset).is_some_and(|zero| zero.is_numeric()))
    }
}

/// `(Character/digit c radix)`: the value of the digit `c` in `radix`,
/// or -1. Borrows its arguments.
///
/// # Safety
///
/// `c` and `radix` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_character_digit(c: *mut Value, radix: *mut Value) -> *mut Value {
    unsafe {
        match (char_arg(c), int_arg(radix)) {
            (Some(ch), Some(radix)) if (2..=36).contains(&radix) => {
                Value::long(ch.to_digit(radix as u32).map_or(-1, |d| d as i64))
            }
            (Some(_), Some(_)) => Value::long(-1),
            (None, _) => error::cast(c, "java.lang.Character"),
            (_, None) => error::cast(radix, "java.lang.Number"),
        }
    }
}

/// `(Character/forDigit d radix)`: the character of the digit `d` in
/// `radix`, lower case, or the null character. Borrows its arguments.
///
/// # Safety
///
/// `d` and `radix` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_character_for_digit(d: *mut Value, radix: *mut Value) -> *mut Value {
    unsafe {
        match (int_arg(d), int_arg(radix)) {
            (Some(d), Some(radix)) => Value::char(
                ((2..=36).contains(&radix) && d >= 0 && d < radix)
                    .then(|| char::from_digit(d as u32, radix as u32))
                    .flatten()
                    .unwrap_or('\0'),
            ),
            (None, _) => error::cast(d, "java.lang.Number"),
            (_, None) => error::cast(radix, "java.lang.Number"),
        }
    }
}

/// `(Integer/parseInt s radix)` and `Long/parseLong`: `s` read as an
/// integer in `radix`, in the range of an integer of `bits` bits; a
/// NumberFormatException for anything else. Borrows its arguments.
///
/// # Safety
///
/// `s`, `radix` and `bits` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_parse_integer(s: *mut Value, radix: *mut Value, bits: *mut Value) -> *mut Value {
    unsafe {
        let Some(text) = string_arg(s) else {
            return error::cast(s, "java.lang.String");
        };
        let (Some(radix), Some(bits)) = (int_arg(radix), int_arg(bits)) else {
            return error::cast(radix, "java.lang.Number");
        };
        let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
        let valid = (2..=36).contains(&radix)
            && !digits.is_empty()
            && digits.chars().all(|c| c.is_digit(radix as u32));
        let parsed = valid.then(|| i128::from_str_radix(text, radix as u32).ok()).flatten();
        let (min, max) = (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1);
        match parsed {
            Some(n) if n >= min && n <= max => match crate::value::Narrow::of_bits(bits) {
                Some(narrow) => Value::narrowed(n as i64, narrow),
                None => Value::long(n as i64),
            },
            _ => error::raise_class(
                "NumberFormatException",
                &format!("can't read {text:?} as an integer{}", if radix == 10 { String::new() } else { format!(" in base {radix}") }),
            ),
        }
    }
}

/// `(Integer/toString n radix)`, `(Long/toHexString n)` and the like: `n`
/// written in `radix`, signed (`signed` true) or, for the binary, octal
/// and hexadecimal strings, as the unsigned integer of `bits` bits whose
/// two's complement it is. Borrows its arguments.
///
/// # Safety
///
/// `n`, `radix`, `bits` and `signed` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_integer_string(n: *mut Value, radix: *mut Value, bits: *mut Value, signed: *mut Value) -> *mut Value {
    unsafe {
        let (Some(n), Some(radix), Some(bits)) = (int_arg(n), int_arg(radix), int_arg(bits)) else {
            return error::cast(n, "java.lang.Number");
        };
        let radix = if (2..=36).contains(&radix) { radix as u32 } else { 10 };
        let signed = !signed.is_null() && crate::value::tag_of(signed) == ValueTag::Bool && (*signed).as_bool();
        let n = if bits == 32 { n as i32 as i64 } else { n };
        let text = if signed {
            let digits = to_radix(n.unsigned_abs() as u128, radix);
            if n < 0 { format!("-{digits}") } else { digits }
        } else {
            let unsigned = if bits == 32 { n as u32 as u128 } else { n as u64 as u128 };
            to_radix(unsigned, radix)
        };
        Value::string(&text)
    }
}

fn to_radix(mut n: u128, radix: u32) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % radix as u128) as u32, radix).expect("a digit"));
        n /= radix as u128;
    }
    digits.iter().rev().collect()
}

/// `(Double/parseDouble s)`'s error: a NumberFormatException, as Java's,
/// for the string `s` that is not a double. Borrows its argument.
///
/// # Safety
///
/// `message` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_number_format(message: *mut Value) -> *mut Value {
    unsafe {
        match string_arg(message) {
            Some(message) => error::raise_class("NumberFormatException", message),
            None => error::cast(message, "java.lang.String"),
        }
    }
}
