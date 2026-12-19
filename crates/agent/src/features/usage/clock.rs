//! Times of the usage records: Unix milliseconds, ISO 8601 timestamps of the transcripts, and the
//! local day ("today" starts at local midnight).

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// `2026-12-18T23:35:29.418Z` (or with an offset, `+01:00`) in Unix milliseconds; `None` for
/// anything else.
pub fn parse_iso_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    // Byte offsets below: anything but ASCII is no timestamp (and never sliced inside a character).
    if !s.is_ascii() {
        return None;
    }
    let num = |a: usize, b: usize| -> Option<i64> { s.get(a..b).filter(|p| p.bytes().all(|c| c.is_ascii_digit())).and_then(|p| p.parse().ok()) };
    if s.len() < 19 || s.as_bytes()[4] != b'-' || s.as_bytes()[7] != b'-' || !matches!(s.as_bytes()[10], b'T' | b' ') {
        return None;
    }
    let (y, mo, d, h, mi, se) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut rest = &s[19..];
    let mut ms = 0i64;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        let part = &frac[..digits];
        ms = part.chars().chain(std::iter::repeat('0')).take(3).collect::<String>().parse().ok()?;
        rest = &frac[digits..];
    }
    let offset_secs = match rest {
        "Z" | "z" | "" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && &o[3..4] == ":" => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            sign * (o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60)
        }
        _ => return None,
    };
    let secs = days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + se - offset_secs;
    u64::try_from(secs * 1000 + ms).ok()
}

/// The local time zone's offset from UTC at `ms`, in seconds (0 when unknown).
fn local_offset_secs(ms: u64) -> i64 {
    let t = (ms / 1000) as libc::time_t;
    // SAFETY: `localtime_r` writes only into the `tm` given, which lives on this stack.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff
    }
}

/// The local day of `ms`: its date (`YYYY-MM-DD`) and when it started (Unix ms).
pub fn local_day(ms: u64) -> (String, u64) {
    day_in_zone(ms, local_offset_secs)
}

/// The day of `ms` in a zone whose offset at a time is `offset_at`: midnight takes the offset it had
/// then (a day that changes the clock starts at its real midnight).
pub fn day_in_zone(ms: u64, offset_at: impl Fn(u64) -> i64) -> (String, u64) {
    let (date, start) = day_with_offset(ms, offset_at(ms));
    let (now, then) = (offset_at(ms), offset_at(start));
    if now == then {
        return (date, start);
    }
    (date, (start as i64 + (now - then) * 1000).max(0) as u64)
}

/// The day of `ms` in a zone `offset` seconds east of UTC.
pub fn day_with_offset(ms: u64, offset: i64) -> (String, u64) {
    let local = (ms / 1000) as i64 + offset;
    let days = local.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let start = (days * 86_400 - offset).max(0) as u64 * 1000;
    (format!("{y:04}-{m:02}-{d:02}"), start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_times_read_as_unix_milliseconds() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_ms("2026-12-18T23:35:29.418Z"), Some(1_797_636_929_418));
        assert_eq!(parse_iso_ms("2026-12-18T23:35:29.4Z"), Some(1_797_636_929_400));
        assert_eq!(parse_iso_ms("2026-12-19T00:35:29.418+01:00"), Some(1_797_636_929_418));
        assert_eq!(parse_iso_ms("2024-02-29T12:00:00Z"), Some(1_709_208_000_000), "a leap day");
        for bad in ["", "yesterday", "2026-13-01T00:00:00Z", "2026-12-18", "2026-12-18T23:35:29+0100", "2026-12-18T2x:35:29Z", "2026-12-18T23:35:29+1\u{e9}00", "\u{e9}026-12-18T23:35:29Z"] {
            assert_eq!(parse_iso_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_day_starts_at_local_midnight() {
        let ms = parse_iso_ms("2026-12-18T23:35:29Z").unwrap();
        assert_eq!(day_with_offset(ms, 0), ("2026-12-18".to_string(), parse_iso_ms("2026-12-18T00:00:00Z").unwrap()));
        // Five hours west of UTC: still the 18th there, since 05:00 UTC.
        assert_eq!(day_with_offset(ms, -5 * 3600), ("2026-12-18".to_string(), parse_iso_ms("2026-12-18T05:00:00Z").unwrap()));
        // One hour east: already the 19th.
        assert_eq!(day_with_offset(ms, 3600), ("2026-12-19".to_string(), parse_iso_ms("2026-12-18T23:00:00Z").unwrap()));
        // The clock moved back an hour at 2:00 (UTC-4, then UTC-5): the day started at UTC-4's
        // midnight, 04:00 UTC.
        let change = parse_iso_ms("2026-11-01T06:00:00Z").unwrap();
        let zone = |t: u64| if t < change { -4 * 3600 } else { -5 * 3600 };
        let ms = parse_iso_ms("2026-11-01T15:00:00Z").unwrap();
        assert_eq!(day_in_zone(ms, zone), ("2026-11-01".to_string(), parse_iso_ms("2026-11-01T04:00:00Z").unwrap()));
        assert_eq!(day_in_zone(ms, |_| 0), day_with_offset(ms, 0));
        let (date, start) = local_day(now_ms());
        assert_eq!(date.len(), 10);
        assert!(start <= now_ms() && now_ms() - start <= 25 * 3600 * 1000);
    }
}
