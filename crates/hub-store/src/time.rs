//! RFC 3339 UTC timestamp formatting and parsing.
//!
//! Timestamps are stored in canonical `YYYY-MM-DDTHH:MM:SSZ` form so SQL
//! string comparison matches chronological order.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::StoreError;

const SECONDS_PER_DAY: u64 = 86_400;
const SECONDS_PER_HOUR: u64 = 3_600;
const SECONDS_PER_MINUTE: u64 = 60;

/// Formats `time` as a canonical RFC 3339 UTC timestamp.
///
/// Times before the Unix epoch are clamped to `1970-01-01T00:00:00Z`; this is
/// only used for clock values and never panics.
pub fn format_rfc3339_utc(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (seconds / SECONDS_PER_DAY) as i64;
    let day_seconds = seconds % SECONDS_PER_DAY;
    let (year, month, day) = civil_from_days(days);
    let hour = day_seconds / SECONDS_PER_HOUR;
    let minute = (day_seconds % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE;
    let second = day_seconds % SECONDS_PER_MINUTE;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Parses an RFC 3339 timestamp with an explicit offset or `Z` into UTC.
pub fn parse_rfc3339_utc(text: &str) -> Result<SystemTime, StoreError> {
    let invalid = || StoreError::InvalidTimestamp(text.to_owned());
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return Err(invalid());
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
        return Err(invalid());
    }
    if !matches!(bytes[10], b'T' | b't' | b' ') {
        return Err(invalid());
    }
    let year = parse_digits(bytes, 0, 4).ok_or_else(invalid)? as i64;
    let month = parse_digits(bytes, 5, 2).ok_or_else(invalid)?;
    let day = parse_digits(bytes, 8, 2).ok_or_else(invalid)?;
    let hour = parse_digits(bytes, 11, 2).ok_or_else(invalid)?;
    let minute = parse_digits(bytes, 14, 2).ok_or_else(invalid)?;
    let second = parse_digits(bytes, 17, 2).ok_or_else(invalid)?;
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(invalid());
    }
    let (nanos, offset_start) = parse_fraction(bytes).ok_or_else(invalid)?;
    let offset_seconds = parse_offset(bytes, offset_start).ok_or_else(invalid)?;
    let local_seconds = days_from_civil(year, month, day)
        .checked_mul(86_400)
        .and_then(|v| v.checked_add(hour as i64 * 3_600))
        .and_then(|v| v.checked_add(minute as i64 * 60))
        .and_then(|v| v.checked_add(second as i64))
        .ok_or_else(invalid)?;
    let utc_seconds = local_seconds
        .checked_sub(offset_seconds)
        .ok_or_else(invalid)?;
    let utc_seconds = u64::try_from(utc_seconds).map_err(|_| invalid())?;
    UNIX_EPOCH
        .checked_add(Duration::new(utc_seconds, nanos))
        .ok_or_else(invalid)
}

fn parse_digits(bytes: &[u8], start: usize, len: usize) -> Option<u32> {
    let slice = bytes.get(start..start + len)?;
    let mut value = 0_u32;
    for byte in slice {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u32::from(byte - b'0');
    }
    Some(value)
}

fn parse_fraction(bytes: &[u8]) -> Option<(u32, usize)> {
    if bytes.get(19) != Some(&b'.') {
        return Some((0, 19));
    }
    let mut index = 20;
    let mut nanos = 0_u32;
    let mut digits = 0_u32;
    while let Some(byte) = bytes.get(index) {
        if !byte.is_ascii_digit() {
            break;
        }
        if digits < 9 {
            nanos = nanos * 10 + u32::from(byte - b'0');
            digits += 1;
        }
        index += 1;
    }
    if index == 20 {
        return None;
    }
    while digits < 9 {
        nanos *= 10;
        digits += 1;
    }
    Some((nanos, index))
}

fn parse_offset(bytes: &[u8], start: usize) -> Option<i64> {
    match *bytes.get(start)? {
        b'Z' | b'z' if bytes.len() == start + 1 => Some(0),
        sign @ (b'+' | b'-') if bytes.len() == start + 6 && bytes.get(start + 3) == Some(&b':') => {
            let hours = parse_digits(bytes, start + 1, 2)?;
            let minutes = parse_digits(bytes, start + 4, 2)?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let total = i64::from(hours) * 3_600 + i64::from(minutes) * 60;
            Some(if sign == b'+' { total } else { -total })
        }
        _ => None,
    }
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = if month > 2 { month - 3 } else { month + 9 } as i64;
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}
