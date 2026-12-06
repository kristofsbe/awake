//! The OS boundary (SPEC §5.2). Implemented by `awake-platform::MacPlatform`; a
//! `FakePlatform` drives the unit tests (`cfg(test)` only).

use crate::Result;
use crate::time::MonoNs;
use crate::types::{AssertKind, AssertionId, PowerInfo, Thermal, Tri};
use std::time::SystemTime;

pub trait Platform: Send + Sync {
    /// `CLOCK_MONOTONIC_RAW`: includes sleep.
    fn mono_now(&self) -> MonoNs;
    /// `CLOCK_UPTIME_RAW`: excludes sleep (sleep detector).
    fn uptime_now(&self) -> MonoNs;
    fn wall_now(&self) -> SystemTime;
    /// Next occurrence of local `h:m` strictly after `after`; DST-safe via `mktime`.
    fn resolve_local_hm(&self, h: u8, m: u8, after: SystemTime) -> Result<SystemTime>;
    fn assertion_acquire(
        &self,
        kind: AssertKind,
        reason: &str,
        timeout_s: u32,
    ) -> Result<AssertionId>;
    fn assertion_renew(&self, id: AssertionId, timeout_s: u32) -> Result<()>;
    fn assertion_release(&self, id: AssertionId) -> Result<()>;
    /// B: `Ok` iff `kern_return == KERN_SUCCESS`.
    fn clamshell_bit_set(&self, disable_sleep: bool) -> Result<()>;
    /// `AppleClamshellState`; `None` on desktops.
    fn lid_closed(&self) -> Option<bool>;
    /// `DesktopMode`; `None` if not published.
    fn desktop_mode(&self) -> Option<bool>;
    /// IORegistry `IOPMrootDomain` → `SleepDisabled`.
    fn sleep_disabled_live(&self) -> Result<bool>;
    /// `pmset -g` token parse.
    fn sleep_disabled_persisted(&self) -> Result<Tri>;
    /// Root only; `pmset -a disablesleep 0|1`, bounded.
    fn set_sleep_disabled(&self, on: bool) -> Result<()>;
    /// `pmset sleepnow`, bounded.
    fn sleep_now(&self) -> Result<()>;
    /// `pmset displaysleepnow`, bounded.
    fn display_sleep_now(&self) -> Result<()>;
    fn power(&self) -> Result<PowerInfo>;
    fn thermal(&self) -> Thermal;
    fn process_alive(&self, pid: i32) -> bool;
    fn find_process(&self, name: &str) -> Vec<i32>;
    fn boot_session_uuid(&self) -> Result<String>;
}

/// Seconds since the Unix epoch (0 for times before it).
pub fn unix_secs(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn from_unix_secs(s: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(s)
}
