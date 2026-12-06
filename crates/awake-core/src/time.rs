//! Time: the monotonic clock type, duration and clock-time parsing, human formatting and
//! RFC 3339 rendering.
//!
//! Deadlines MUST use [`MonoNs`] (`CLOCK_MONOTONIC_RAW`, which keeps counting during
//! sleep on Darwin). `std::time::Instant` pauses during sleep and MUST NOT be used for
//! deadlines (SPEC §5.1).

use crate::{Error, Result};

pub const NS_PER_SEC: u64 = 1_000_000_000;
pub const MINUTE: u64 = 60;
pub const HOUR: u64 = 3600;
pub const DAY: u64 = 86_400;

/// Nanoseconds on `CLOCK_MONOTONIC_RAW` (includes sleep). Also used for
/// `CLOCK_UPTIME_RAW` readings (which exclude sleep) in the sleep detector.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash, Default)]
pub struct MonoNs(pub u64);

impl MonoNs {
    pub const ZERO: MonoNs = MonoNs(0);

    pub fn from_secs(s: u64) -> MonoNs {
        MonoNs(s.saturating_mul(NS_PER_SEC))
    }
    pub fn plus_secs(self, s: u64) -> MonoNs {
        MonoNs(self.0.saturating_add(s.saturating_mul(NS_PER_SEC)))
    }
    pub fn plus_ms(self, ms: u64) -> MonoNs {
        MonoNs(self.0.saturating_add(ms.saturating_mul(1_000_000)))
    }
    /// `self - earlier` in nanoseconds, 0 if `earlier` is later.
    pub fn since(self, earlier: MonoNs) -> u64 {
        self.0.saturating_sub(earlier.0)
    }
    /// Whole seconds from `self` until `later` (0 if already past), rounded up so a
    /// deadline 0.4 s away still reads as 1 s.
    pub fn secs_until(self, later: MonoNs) -> u64 {
        later.0.saturating_sub(self.0).div_ceil(NS_PER_SEC)
    }
    pub fn secs_since(self, earlier: MonoNs) -> u64 {
        self.since(earlier) / NS_PER_SEC
    }
}

/// Parses `90s`, `45m`, `4h`, `1h30m`, `2d`, `1d12h` into seconds.
///
/// Units must appear in decreasing order (d, h, m, s), each at most once. Zero is
/// rejected. A bare number is rejected (ambiguous: `caffeinate` uses seconds, Amphetamine
/// minutes).
pub fn parse_duration(s: &str) -> Result<u64> {
    let bad = || {
        Error::usage(format!(
            "invalid duration '{s}' (examples: 90s, 45m, 4h, 1h30m, 2d)"
        ))
    };
    let s = s.trim();
    if s.is_empty() {
        return Err(bad());
    }
    let mut total: u64 = 0;
    let mut num: Option<u64> = None;
    let mut last_rank = u8::MAX;
    for c in s.chars() {
        if let Some(d) = c.to_digit(10) {
            let n = num.unwrap_or(0);
            num = Some(
                n.checked_mul(10)
                    .and_then(|n| n.checked_add(d as u64))
                    .ok_or_else(bad)?,
            );
            continue;
        }
        let (rank, mult) = match c.to_ascii_lowercase() {
            'd' => (3, DAY),
            'h' => (2, HOUR),
            'm' => (1, MINUTE),
            's' => (0, 1),
            _ => return Err(bad()),
        };
        let n = num.take().ok_or_else(bad)?;
        if rank >= last_rank {
            return Err(bad());
        }
        last_rank = rank;
        total = n
            .checked_mul(mult)
            .and_then(|v| total.checked_add(v))
            .ok_or_else(bad)?;
    }
    if num.is_some() {
        return Err(Error::usage(format!(
            "invalid duration '{s}': missing unit (examples: 90s, 45m, 4h, 1h30m)"
        )));
    }
    if total == 0 {
        return Err(Error::usage("duration must be greater than zero"));
    }
    Ok(total)
}

/// Parses `HH:MM` (24-hour clock, `H:MM` allowed).
pub fn parse_hhmm(s: &str) -> Result<(u8, u8)> {
    let bad = || {
        Error::usage(format!(
            "invalid time '{s}' (expected HH:MM, 24-hour clock)"
        ))
    };
    let (h, m) = s.trim().split_once(':').ok_or_else(bad)?;
    if h.is_empty() || h.len() > 2 || m.len() != 2 {
        return Err(bad());
    }
    let h: u8 = h.parse().map_err(|_| bad())?;
    let m: u8 = m.parse().map_err(|_| bad())?;
    if h > 23 || m > 59 {
        return Err(bad());
    }
    Ok((h, m))
}

/// Human duration: `2d 3h`, `3h 12m`, `45m`, `1m 30s`, `30s`. Shows at most two units.
pub fn format_duration(secs: u64) -> String {
    let d = secs / DAY;
    let h = (secs % DAY) / HOUR;
    let m = (secs % HOUR) / MINUTE;
    let s = secs % MINUTE;
    match (d, h, m, s) {
        (0, 0, 0, s) => format!("{s}s"),
        (0, 0, m, 0) => format!("{m}m"),
        (0, 0, m, s) => format!("{m}m {s}s"),
        (0, h, 0, _) => format!("{h}h"),
        (0, h, m, _) => format!("{h}h {m}m"),
        (d, 0, _, _) => format!("{d}d"),
        (d, h, _, _) => format!("{d}d {h}h"),
    }
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// RFC 3339 with a numeric offset: `2026-12-05T23:12:01+01:00`.
pub fn format_rfc3339(unix_secs: i64, utc_offset_secs: i64) -> String {
    let local = unix_secs + utc_offset_secs;
    let days = local.div_euclid(DAY as i64);
    let rem = local.rem_euclid(DAY as i64);
    let (y, mo, d) = civil_from_days(days);
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    if utc_offset_secs == 0 {
        return format!("{y:04}-{mo:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z");
    }
    let sign = if utc_offset_secs < 0 { '-' } else { '+' };
    let off = utc_offset_secs.abs();
    format!(
        "{y:04}-{mo:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}{sign}{:02}:{:02}",
        off / 3600,
        (off % 3600) / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        let ok = [
            ("90s", 90),
            ("45m", 2700),
            ("4h", 14_400),
            ("1h30m", 5400),
            ("2d", 172_800),
            ("1d12h", 129_600),
            ("1H30M", 5400),
        ];
        for (s, want) in ok {
            assert_eq!(parse_duration(s).unwrap(), want, "{s}");
        }
        for s in [
            "",
            "0m",
            "90",
            "m",
            "1m1h",
            "1h1h",
            "1x",
            "-5m",
            "99999999999999999999d",
        ] {
            assert!(parse_duration(s).is_err(), "{s}");
        }
    }

    #[test]
    fn hhmm() {
        assert_eq!(parse_hhmm("23:30").unwrap(), (23, 30));
        assert_eq!(parse_hhmm("7:05").unwrap(), (7, 5));
        for s in ["24:00", "12:60", "1230", "12:5", ":30", "123:00"] {
            assert!(parse_hhmm(s).is_err(), "{s}");
        }
    }

    #[test]
    fn formatting() {
        assert_eq!(format_duration(30), "30s");
        assert_eq!(format_duration(90), "1m 30s");
        assert_eq!(format_duration(2700), "45m");
        assert_eq!(format_duration(11_520), "3h 12m");
        assert_eq!(format_duration(14_400), "4h");
        assert_eq!(format_duration(183_600), "2d 3h");
        assert_eq!(format_rfc3339(0, 0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_rfc3339(1_796_512_321, 3600),
            "2026-12-06T00:12:01+01:00"
        );
        assert_eq!(
            format_rfc3339(1_796_512_321, -16_200),
            "2026-12-05T18:42:01-04:30"
        );
    }

    #[test]
    fn mono() {
        let t = MonoNs::from_secs(10);
        assert_eq!(t.secs_until(t.plus_ms(400)), 1);
        assert_eq!(t.plus_secs(5).secs_since(t), 5);
        assert_eq!(t.since(t.plus_secs(1)), 0);
    }
}
