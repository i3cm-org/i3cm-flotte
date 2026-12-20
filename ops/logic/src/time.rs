// SPDX-License-Identifier: Apache-2.0
//! Times as the kernel writes them (RFC 3339 in UTC) and as the rules count them (milliseconds
//! since 1970), without a date library.

/// Days since 1970-01-01 of a civil date (proleptic Gregorian calendar).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub const DAY_MS: i64 = 86_400_000;

/// `2026-12-07T18:00:00.000Z` for milliseconds since 1970.
pub fn iso(ms: i64) -> String {
    let days = ms.div_euclid(DAY_MS);
    let rest = ms.rem_euclid(DAY_MS);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

/// The UTC date `2026-12-07` of a time.
pub fn day(ms: i64) -> String {
    iso(ms)[..10].to_string()
}

/// Milliseconds until the next UTC midnight.
pub fn until_midnight(ms: i64) -> i64 {
    DAY_MS - ms.rem_euclid(DAY_MS)
}

/// Milliseconds since 1970 of an RFC 3339 time in UTC (`Z` or `+00:00`, fractions of a second
/// optional); `None` for anything else.
pub fn parse(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !(b[10] == b'T' || b[10] == b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = t.get(r)?;
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    let (y, m, d, hh, mm, ss) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut rest = &t[19..];
    let mut frac = 0i64;
    if let Some(r) = rest.strip_prefix('.') {
        let digits: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        let ms: String = digits.chars().chain("000".chars()).take(3).collect();
        frac = ms.parse().ok()?;
        rest = &r[digits.len()..];
    }
    if rest != "Z" && rest != "+00:00" {
        return None;
    }
    Some(days_from_civil(y, m, d) * DAY_MS + hh * 3_600_000 + mm * 60_000 + ss * 1000 + frac)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_known_dates() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        let t = parse("2026-12-07T18:30:05.250Z").unwrap();
        assert_eq!(iso(t), "2026-12-07T18:30:05.250Z");
        assert_eq!(day(t), "2026-12-07");
        assert_eq!(
            parse("2024-02-29T00:00:00Z").map(day).as_deref(),
            Some("2024-02-29")
        );
        assert_eq!(
            parse("2026-12-07T18:30:05+00:00"),
            parse("2026-12-07T18:30:05.000Z")
        );
        assert_eq!(
            until_midnight(parse("2026-12-07T23:59:59.000Z").unwrap()),
            1000
        );
        for bad in [
            "",
            "2026-12-07",
            "2026-13-01T00:00:00Z",
            "2026-12-07T18:30:05+01:00",
            "2026-12-07T18:30:05.Z",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
