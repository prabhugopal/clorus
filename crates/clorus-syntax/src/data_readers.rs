//! Clojure's default data readers, `#uuid` and `#inst`: the text of each
//! literal as the value it stands for, read alike in code (the compiler),
//! by `read-string` and by `clojure.edn` (the runtime), and printed back.
//!
//! A UUID is its 128 bits, as `java.util.UUID` holds them (the most
//! significant 64 first). An instant is milliseconds since 1970-01-01T00:00Z,
//! as the `java.util.Date` Clojure's `#inst` reads holds it.

/// The tags Clojure's `default-data-readers` reads, in code as in data.
pub const DEFAULT_TAGS: [&str; 2] = ["uuid", "inst"];

/// The UUID `text` names, as Java's `UUID.fromString` reads it: five
/// groups of hex digits joined by `-`, each group masked to its width
/// (8-4-4-4-12 digits), so `1-2-3-4-5` is
/// `00000001-0002-0003-0004-000000000005`. None when it is not one.
pub fn uuid(text: &str) -> Result<u128, String> {
    if text.len() > 36 {
        return Err("UUID string too large".to_string());
    }
    let invalid = || format!("Invalid UUID string: {text}");
    let groups: Vec<&str> = text.split('-').collect();
    if groups.len() != 5 {
        return Err(invalid());
    }
    let mut parts = [0u64; 5];
    for (part, group) in parts.iter_mut().zip(&groups) {
        if group.is_empty() || group.len() > 16 || !group.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        *part = u64::from_str_radix(group, 16).map_err(|_| invalid())?;
    }
    let most = (parts[0] & 0xffff_ffff) << 32 | (parts[1] & 0xffff) << 16 | (parts[2] & 0xffff);
    let least = (parts[3] & 0xffff) << 48 | (parts[4] & 0xffff_ffff_ffff);
    Ok((most as u128) << 64 | least as u128)
}

/// A UUID as Java's `toString` writes it: lower-case, 8-4-4-4-12.
pub fn format_uuid(bits: u128) -> String {
    let hex = format!("{bits:032x}");
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

/// The instant `text` names, as Clojure's `#inst` reads an RFC 3339
/// timestamp: `yyyy[-MM[-dd[Thh[:mm[:ss[.fff]]]]]]` then `Z` or `±hh:mm`,
/// every part after the year optional. Milliseconds since the epoch; the
/// error is Clojure's: the syntax, or the check a field failed.
pub fn instant(text: &str) -> Result<i64, String> {
    let fields = timestamp_fields(text).ok_or_else(|| format!("Unrecognized date/time syntax: {text}"))?;
    let Fields { years, months, days, hours, minutes, seconds, millis, offset_sign, offset_hours, offset_minutes } =
        fields;
    let leap = years % 4 == 0 && (years % 100 != 0 || years % 400 == 0);
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let checks = [
        (1 <= months && months <= 12, "(<= 1 months 12)"),
        (
            1 <= days && months >= 1 && months <= 12 && days <= month_days[(months - 1).clamp(0, 11) as usize],
            "(<= 1 days (days-in-month months leap-year?))",
        ),
        ((0..=23).contains(&hours), "(<= 0 hours 23)"),
        ((0..=59).contains(&minutes), "(<= 0 minutes 59)"),
        (0 <= seconds && seconds <= if minutes == 59 { 60 } else { 59 }, "(<= 0 seconds (if (= minutes 59) 60 59))"),
        ((0..=23).contains(&offset_hours), "(<= 0 offset-hours 23)"),
        ((0..=59).contains(&offset_minutes), "(<= 0 offset-minutes 59)"),
    ];
    if let Some((_, check)) = checks.iter().find(|(ok, _)| !ok) {
        return Err(format!("failed: {check}"));
    }
    let days_since_epoch = days_from_civil(years, months, days);
    let seconds_of_day = hours * 3600 + minutes * 60 + seconds;
    let offset = offset_sign * (offset_hours * 3600 + offset_minutes * 60);
    Ok((days_since_epoch * 86_400 + seconds_of_day - offset) * 1000 + millis)
}

/// An instant as Clojure prints a `java.util.Date`: in UTC, to the
/// millisecond, with the offset written `-00:00`.
pub fn format_instant(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    let of_day = millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let (hours, minutes) = (of_day / 3_600_000, of_day / 60_000 % 60);
    let (seconds, ms) = (of_day / 1000 % 60, of_day % 1000);
    format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{ms:03}-00:00")
}

struct Fields {
    years: i64,
    months: i64,
    days: i64,
    hours: i64,
    minutes: i64,
    seconds: i64,
    millis: i64,
    offset_sign: i64,
    offset_hours: i64,
    offset_minutes: i64,
}

/// The fields of an RFC 3339 timestamp, as Clojure's `parse-timestamp`
/// matches them; None when `text` does not match.
fn timestamp_fields(text: &str) -> Option<Fields> {
    let bytes = text.as_bytes();
    let mut at = 0;
    let digits = |at: &mut usize, n: usize| -> Option<i64> {
        let part = bytes.get(*at..*at + n)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        *at += n;
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let starts = |at: usize, c: u8| bytes.get(at) == Some(&c);
    let years = digits(&mut at, 4)?;
    let mut fields = Fields {
        years,
        months: 1,
        days: 1,
        hours: 0,
        minutes: 0,
        seconds: 0,
        millis: 0,
        offset_sign: 1,
        offset_hours: 0,
        offset_minutes: 0,
    };
    // Each part after the year is there only when the one before it is.
    'parts: {
        if !starts(at, b'-') || !bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
            break 'parts;
        }
        at += 1;
        fields.months = digits(&mut at, 2)?;
        if !starts(at, b'-') || !bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
            break 'parts;
        }
        at += 1;
        fields.days = digits(&mut at, 2)?;
        if !starts(at, b'T') {
            break 'parts;
        }
        at += 1;
        fields.hours = digits(&mut at, 2)?;
        if !starts(at, b':') || !bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
            break 'parts;
        }
        at += 1;
        fields.minutes = digits(&mut at, 2)?;
        if !starts(at, b':') || !bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
            break 'parts;
        }
        at += 1;
        fields.seconds = digits(&mut at, 2)?;
        if !starts(at, b'.') {
            break 'parts;
        }
        at += 1;
        let start = at;
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        if at == start {
            return None;
        }
        // To the millisecond, as a Date keeps it.
        let fraction = &text[start..at];
        let first_three: String = fraction.chars().chain(std::iter::repeat('0')).take(3).collect();
        fields.millis = first_three.parse().ok()?;
    }
    match bytes.get(at) {
        None => {}
        Some(b'Z') => at += 1,
        Some(sign @ (b'+' | b'-')) => {
            fields.offset_sign = if *sign == b'-' { -1 } else { 1 };
            at += 1;
            fields.offset_hours = digits(&mut at, 2)?;
            if !starts(at, b':') {
                return None;
            }
            at += 1;
            fields.offset_minutes = digits(&mut at, 2)?;
        }
        Some(_) => return None,
    }
    (at == bytes.len()).then_some(fields)
}

/// Days since 1970-01-01 of a date in the proleptic Gregorian calendar
/// (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The date of a day since 1970-01-01 (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_uuids_as_java_does() {
        let bits = uuid("b6883c0a-0342-4007-9966-bc2dfa6b109e").unwrap();
        assert_eq!(format_uuid(bits), "b6883c0a-0342-4007-9966-bc2dfa6b109e");
        assert_eq!(format_uuid(uuid("B6883C0A-0342-4007-9966-BC2DFA6B109E").unwrap()), "b6883c0a-0342-4007-9966-bc2dfa6b109e");
        assert_eq!(format_uuid(uuid("1-2-3-4-5").unwrap()), "00000001-0002-0003-0004-000000000005");
        assert_eq!(uuid("nope"), Err("Invalid UUID string: nope".to_string()));
        assert!(uuid("1-2-3-4").is_err());
        assert!(uuid("1-2-3-4-g").is_err());
    }

    #[test]
    fn reads_instants_as_clojure_does() {
        assert_eq!(instant("2020-01-02T03:04:05.678Z"), Ok(1_577_934_245_678));
        assert_eq!(instant("1970-01-01T00:00:00.000Z"), Ok(0));
        assert_eq!(instant("1969-12-31T23:59:59.999Z"), Ok(-1));
        assert_eq!(instant("2020-01-02T05:04:05.678+02:00"), Ok(1_577_934_245_678));
        assert_eq!(format_instant(instant("2020").unwrap()), "2020-01-01T00:00:00.000-00:00");
        assert_eq!(format_instant(instant("2020-01-02").unwrap()), "2020-01-02T00:00:00.000-00:00");
        assert_eq!(format_instant(-1), "1969-12-31T23:59:59.999-00:00");
        assert_eq!(instant("nope"), Err("Unrecognized date/time syntax: nope".to_string()));
        assert_eq!(instant("2020-13-01"), Err("failed: (<= 1 months 12)".to_string()));
        assert_eq!(instant("2021-02-29").map_err(|e| e.starts_with("failed: (<= 1 days")), Err(true));
        assert_eq!(instant("2020-02-29").is_ok(), true);
    }
}
