//! `MacPlatform`: the real [`Platform`].

use crate::{clock, exec, iokit, localtime, power, procs};
use awake_core::platform::{Platform, from_unix_secs, unix_secs};
use awake_core::pmset::parse_sleep_disabled;
use awake_core::types::{AssertKind, AssertionId, PowerInfo, Thermal, Tri};
use awake_core::{Error, MonoNs, Result};
use awake_sys as sys;
use std::sync::OnceLock;
use std::time::SystemTime;

#[derive(Default)]
pub struct MacPlatform;

impl MacPlatform {
    pub fn new() -> Self {
        MacPlatform
    }
}

fn pmset_ok(args: &[&str]) -> Result<()> {
    let out = exec::pmset(args, false)
        .map_err(|e| Error::internal(format!("pmset {}: {e}", args.join(" "))))?;
    if !out.success() {
        return Err(Error::internal(format!(
            "pmset {} exited with {:?}",
            args.join(" "),
            out.exit_code()
        )));
    }
    Ok(())
}

/// Raw thermal notify state (`None` if the notify calls fail).
pub fn thermal_raw() -> Option<u64> {
    // Only a successful registration is cached: an early failure (e.g. at boot) is
    // retried on the next call instead of reporting Unknown for the process lifetime.
    static TOKEN: OnceLock<i32> = OnceLock::new();
    let token = match TOKEN.get() {
        Some(t) => *t,
        None => {
            let mut t: i32 = 0;
            // SAFETY: valid NUL-terminated name and out pointer.
            let r = unsafe {
                sys::notify_register_check(sys::THERMAL_PRESSURE_NOTIFY_NAME.as_ptr(), &mut t)
            };
            if r != sys::NOTIFY_STATUS_OK {
                return None;
            }
            *TOKEN.get_or_init(|| t)
        }
    };
    let mut state: u64 = 0;
    // SAFETY: valid token and out pointer.
    let r = unsafe { sys::notify_get_state(token, &mut state) };
    (r == sys::NOTIFY_STATUS_OK).then_some(state)
}

/// `kern_return` of the clamshell call, for probes and diagnostics.
pub fn clamshell_raw(disable_sleep: bool) -> Result<i32> {
    iokit::clamshell_call(disable_sleep)
}

impl Platform for MacPlatform {
    fn mono_now(&self) -> MonoNs {
        clock::mono_now()
    }
    fn uptime_now(&self) -> MonoNs {
        clock::uptime_now()
    }
    fn wall_now(&self) -> SystemTime {
        SystemTime::now()
    }
    fn resolve_local_hm(&self, h: u8, m: u8, after: SystemTime) -> Result<SystemTime> {
        let t = localtime::resolve_local_hm(h, m, unix_secs(after) as i64)?;
        Ok(from_unix_secs(t.max(0) as u64))
    }
    fn assertion_acquire(
        &self,
        kind: AssertKind,
        reason: &str,
        timeout_s: u32,
    ) -> Result<AssertionId> {
        iokit::assertion_create(kind, reason, timeout_s)
    }
    fn assertion_renew(&self, id: AssertionId, timeout_s: u32) -> Result<()> {
        iokit::assertion_renew(id, timeout_s)
    }
    fn assertion_release(&self, id: AssertionId) -> Result<()> {
        iokit::assertion_release(id)
    }
    fn clamshell_bit_set(&self, disable_sleep: bool) -> Result<()> {
        let kr = iokit::clamshell_call(disable_sleep)?;
        if kr != sys::KERN_SUCCESS {
            return Err(Error::unavailable(format!(
                "clamshell selector 12 returned 0x{:08x}",
                kr as u32
            )));
        }
        Ok(())
    }
    fn lid_closed(&self) -> Option<bool> {
        iokit::root_bool("AppleClamshellState")
    }
    fn desktop_mode(&self) -> Option<bool> {
        iokit::root_bool("DesktopMode")
    }
    fn sleep_disabled_live(&self) -> Result<bool> {
        // A missing property means "not disabled"; a failed lookup is an error (the
        // writer must not read it as "cleared").
        Ok(iokit::root_bool_checked("SleepDisabled")?.unwrap_or(false))
    }
    fn sleep_disabled_persisted(&self) -> Result<Tri> {
        let out =
            exec::pmset(&["-g"], true).map_err(|e| Error::internal(format!("pmset -g: {e}")))?;
        if !out.success() {
            return Ok(Tri::Unknown);
        }
        Ok(parse_sleep_disabled(&out.stdout))
    }
    fn set_sleep_disabled(&self, on: bool) -> Result<()> {
        pmset_ok(&["-a", "disablesleep", if on { "1" } else { "0" }])
    }
    fn sleep_now(&self) -> Result<()> {
        pmset_ok(&["sleepnow"])
    }
    fn display_sleep_now(&self) -> Result<()> {
        pmset_ok(&["displaysleepnow"])
    }
    fn power(&self) -> Result<PowerInfo> {
        power::sample(clock::mono_now())
    }
    fn thermal(&self) -> Thermal {
        thermal_raw()
            .map(Thermal::from_raw)
            .unwrap_or(Thermal::Unknown)
    }
    fn process_alive(&self, pid: i32) -> bool {
        procs::process_alive(pid)
    }
    fn find_process(&self, name: &str) -> Vec<i32> {
        procs::find_process(name)
    }
    fn boot_session_uuid(&self) -> Result<String> {
        procs::boot_session_uuid()
    }
}
