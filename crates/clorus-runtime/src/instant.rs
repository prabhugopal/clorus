//! UUIDs and instants, the values Clojure's default data readers make:
//! `#uuid "…"` reads as a UUID and `#inst "…"` as an instant, in code, by
//! `read-string` and by `clojure.edn`; `random-uuid`, `parse-uuid` and
//! `inst-ms` work on them. The text of each is read and written by
//! `clorus_syntax::data_readers`, which the compiler shares.

use crate::error::{self, Kind};
use crate::value::{Value, ValueTag};
use clorus_syntax::data_readers;

/// The value of `#tag value` for a tag of `default-data-readers`, owned
/// (an exception value when `value` is not one); None for any other tag.
/// Borrows `value`.
pub(crate) fn default_reader(tag: &str, value: *mut Value) -> Option<*mut Value> {
    match tag {
        "uuid" => Some(unsafe { clorus_read_uuid(value) }),
        "inst" => Some(unsafe { clorus_read_inst(value) }),
        _ => None,
    }
}

/// The text of a UUID or instant as its tagged literal reads it (`#uuid
/// "…"`): the tag and the string. None for any other value.
pub(crate) fn literal(value: *mut Value) -> Option<(&'static str, String)> {
    unsafe {
        match crate::value::tag_of(value) {
            ValueTag::Uuid => Some(("uuid", data_readers::format_uuid((*value).as_uuid()))),
            ValueTag::Inst => Some(("inst", data_readers::format_instant((*value).as_inst()))),
            _ => None,
        }
    }
}

/// The string `value` holds, or the error Clojure's readers give for
/// another value: nil is a null, anything else a cast.
fn text_of(value: *mut Value) -> Result<String, *mut Value> {
    unsafe {
        match crate::value::tag_of(value) {
            ValueTag::String => Ok((*value).as_string().to_string()),
            ValueTag::Nil => Err(error::raise(Kind::Nil, "expected a string, got nil")),
            _ => Err(crate::protocols::cast_error(value, "java.lang.String")),
        }
    }
}

/// `#uuid s`: the UUID the string `s` names, as Java's `UUID.fromString`
/// reads it; an illegal-argument error when it names none. Borrows `s`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_read_uuid(s: *mut Value) -> *mut Value {
    match text_of(s) {
        Ok(text) => match data_readers::uuid(&text) {
            Ok(bits) => Value::uuid(bits),
            Err(message) => error::raise(Kind::IllegalArgument, &message),
        },
        Err(e) => e,
    }
}

/// `#inst s`: the instant the RFC 3339 timestamp `s` names; Clojure's
/// error (a plain RuntimeException there) when it names none. Borrows `s`.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_read_inst(s: *mut Value) -> *mut Value {
    match text_of(s) {
        Ok(text) => match data_readers::instant(&text) {
            Ok(millis) => Value::inst(millis),
            Err(message) => error::raise(Kind::Read, &message),
        },
        Err(e) => e,
    }
}

/// `(random-uuid)`: a version 4 (random) UUID, as Java's
/// `UUID.randomUUID`: 122 random bits, the version nibble 4 and the
/// variant bits `10`.
#[no_mangle]
pub extern "C" fn clorus_random_uuid() -> *mut Value {
    let bits = (crate::arithmetic::random_u64() as u128) << 64 | crate::arithmetic::random_u64() as u128;
    let version = bits & !(0xf << 76) | 0x4 << 76;
    let variant = version & !(0x3 << 62) | 0x2 << 62;
    Value::uuid(variant)
}

/// Whether `x` is a UUID.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_uuid_p(x: *mut Value) -> *mut Value {
    Value::boolean(!x.is_null() && unsafe { crate::value::tag_of(x) } == ValueTag::Uuid)
}

/// The milliseconds since the epoch of the instant `x` (Clojure's
/// `inst-ms*` for a `java.util.Date`). Borrows `x`.
///
/// # Safety
///
/// `x` is a live value (`x` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_inst_millis(x: *mut Value) -> *mut Value {
    unsafe {
        if !x.is_null() && crate::value::tag_of(x) == ValueTag::Inst {
            Value::long((*x).as_inst())
        } else {
            crate::protocols::cast_error(x, "java.util.Date")
        }
    }
}

/// Java's `UUID.hashCode`: the two halves of the bits folded to 32.
pub fn uuid_hash(bits: u128) -> i32 {
    let folded = (bits >> 64) as u64 ^ bits as u64;
    (folded >> 32) as i32 ^ folded as i32
}

/// Java's `Date.hashCode`: the milliseconds folded to 32 bits.
pub fn inst_hash(millis: i64) -> i32 {
    (millis >> 32) as i32 ^ millis as i32
}

/// Java's `UUID.compareTo`: the most significant half, then the least,
/// each as a signed long.
pub fn compare_uuids(a: u128, b: u128) -> i64 {
    let halves = |bits: u128| ((bits >> 64) as u64 as i64, bits as u64 as i64);
    match halves(a).cmp(&halves(b)) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// An instant as `str` gives it, Java's `Date.toString`: in the local
/// time zone, `Wed Jan 01 21:04:05 CST 2020`.
pub fn instant_string(millis: i64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let local = local_time(millis.div_euclid(1000));
    format!(
        "{} {} {:02} {:02}:{:02}:{:02} {} {}",
        DAYS[local.weekday as usize % 7],
        MONTHS[local.month as usize % 12],
        local.day,
        local.hour,
        local.minute,
        local.second,
        local.zone,
        local.year
    )
}

struct LocalTime {
    year: i64,
    /// 0 to 11.
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    /// 0 is Sunday.
    weekday: i64,
    zone: String,
}

/// `seconds` since the epoch in the local time zone, as the C library's
/// `localtime_r` gives it; in UTC where it gives none.
#[cfg(unix)]
fn local_time(seconds: i64) -> LocalTime {
    use std::ffi::{c_char, c_int, c_long, CStr};
    #[repr(C)]
    struct Tm {
        tm_sec: c_int,
        tm_min: c_int,
        tm_hour: c_int,
        tm_mday: c_int,
        tm_mon: c_int,
        tm_year: c_int,
        tm_wday: c_int,
        tm_yday: c_int,
        tm_isdst: c_int,
        tm_gmtoff: c_long,
        tm_zone: *const c_char,
    }
    extern "C" {
        fn localtime_r(time: *const i64, result: *mut Tm) -> *mut Tm;
    }
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    if unsafe { localtime_r(&seconds, &mut tm) }.is_null() {
        return utc_time(seconds);
    }
    let zone = if tm.tm_zone.is_null() {
        "UTC".to_string()
    } else {
        unsafe { CStr::from_ptr(tm.tm_zone) }.to_string_lossy().into_owned()
    };
    LocalTime {
        year: tm.tm_year as i64 + 1900,
        month: tm.tm_mon as i64,
        day: tm.tm_mday as i64,
        hour: tm.tm_hour as i64,
        minute: tm.tm_min as i64,
        second: tm.tm_sec as i64,
        weekday: tm.tm_wday as i64,
        zone,
    }
}

#[cfg(not(unix))]
fn local_time(seconds: i64) -> LocalTime {
    utc_time(seconds)
}

/// `seconds` since the epoch in UTC.
fn utc_time(seconds: i64) -> LocalTime {
    let text = data_readers::format_instant(seconds * 1000);
    let field = |range: std::ops::Range<usize>| text[range].parse::<i64>().unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    LocalTime {
        year: field(0..4),
        month: field(5..7) - 1,
        day: field(8..10),
        hour: field(11..13),
        minute: field(14..16),
        second: field(17..19),
        // 1970-01-01 was a Thursday.
        weekday: (days + 4).rem_euclid(7),
        zone: "UTC".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_orders_as_java_does() {
        let bits = data_readers::uuid("b6883c0a-0342-4007-9966-bc2dfa6b109e").unwrap();
        assert_eq!(uuid_hash(bits), -691_547_970);
        let one = data_readers::uuid("00000000-0000-0000-0000-000000000001").unwrap();
        let two = data_readers::uuid("00000000-0000-0000-0000-000000000002").unwrap();
        let high = data_readers::uuid("80000000-0000-0000-0000-000000000001").unwrap();
        assert_eq!(compare_uuids(one, two), -1);
        assert_eq!(compare_uuids(high, two), -1);
    }

    #[test]
    fn random_uuids_are_version_4() {
        let value = clorus_random_uuid();
        let text = literal(value).unwrap().1;
        assert_eq!(&text[14..15], "4");
        assert!("89ab".contains(&text[19..20]));
        unsafe { crate::value::clorus_release(value) };
    }
}
