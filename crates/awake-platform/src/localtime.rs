//! Local time via `localtime_r` / `mktime` (SPEC §5.1). `mktime` with `tm_isdst = -1`
//! resolves DST gaps and overlaps.

use awake_core::{Error, Result};
use awake_sys::libc;

fn local_tm(unix: i64) -> Option<libc::tm> {
    let t: libc::time_t = unix;
    // SAFETY: localtime_r writes into our tm.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            None
        } else {
            Some(tm)
        }
    }
}

/// Next occurrence of local `h:m:00` strictly after `after_unix`.
pub fn resolve_local_hm(h: u8, m: u8, after_unix: i64) -> Result<i64> {
    let base = local_tm(after_unix).ok_or_else(|| Error::internal("localtime_r failed"))?;
    for add_days in 0..3 {
        let mut tm = base;
        tm.tm_mday += add_days;
        tm.tm_hour = h as i32;
        tm.tm_min = m as i32;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        // SAFETY: mktime normalises our local tm.
        let t = unsafe { libc::mktime(&mut tm) };
        if t == -1 {
            return Err(Error::internal("mktime failed"));
        }
        if t > after_unix {
            return Ok(t);
        }
    }
    Err(Error::internal("could not resolve local time"))
}

/// `HH:MM` local.
pub fn hm_string(unix: i64) -> String {
    match local_tm(unix) {
        Some(tm) => format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
        None => "??:??".to_string(),
    }
}

/// Local UTC offset in seconds at `unix`.
pub fn utc_offset(unix: i64) -> i64 {
    local_tm(unix).map(|tm| tm.tm_gmtoff).unwrap_or(0)
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn rfc3339_now() -> String {
    let now = now_unix();
    awake_core::time::format_rfc3339(now, utc_offset(now))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn next_occurrence() {
        let now = now_unix();
        let t = resolve_local_hm(0, 0, now).unwrap();
        assert!(t > now && t - now <= 25 * 3600);
        assert_eq!(hm_string(t), "00:00");
    }
}
