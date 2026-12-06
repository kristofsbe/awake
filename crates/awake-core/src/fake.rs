//! `FakePlatform` for unit tests (`cfg(test)` only; never in a release build, SPEC §12.1).

use crate::platform::Platform;
use crate::time::MonoNs;
use crate::types::{AssertKind, AssertionId, PowerInfo, PowerSource, Thermal, Tri};
use crate::{Error, Result};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

#[derive(Debug)]
pub struct FakeState {
    pub mono: MonoNs,
    pub uptime: MonoNs,
    pub wall_unix: u64,
    pub assertions: Vec<(u32, AssertKind, u32)>,
    pub next_id: u32,
    pub clamshell: Option<bool>,
    pub clamshell_fails: bool,
    pub lid_closed: Option<bool>,
    pub desktop_mode: Option<bool>,
    pub sleep_disabled: bool,
    pub power: PowerInfo,
    pub thermal: Thermal,
    pub alive: Vec<i32>,
    pub procs: Vec<(String, i32)>,
    pub boot: String,
    pub sleepnow_calls: u32,
    pub display_off_calls: u32,
}

pub struct FakePlatform(pub Mutex<FakeState>);

impl Default for FakePlatform {
    fn default() -> Self {
        FakePlatform(Mutex::new(FakeState {
            mono: MonoNs::from_secs(1000),
            uptime: MonoNs::from_secs(900),
            wall_unix: 1_800_000_000,
            assertions: vec![],
            next_id: 1,
            clamshell: None,
            clamshell_fails: false,
            lid_closed: Some(false),
            desktop_mode: Some(false),
            sleep_disabled: false,
            power: PowerInfo {
                source: PowerSource::Battery,
                battery_pct: Some(80),
                sampled_at: MonoNs(0),
            },
            thermal: Thermal::Nominal,
            alive: vec![],
            procs: vec![],
            boot: "BOOT-1".into(),
            sleepnow_calls: 0,
            display_off_calls: 0,
        }))
    }
}

impl FakePlatform {
    pub fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }
    /// Advances awake time (both clocks).
    pub fn advance(&self, secs: u64) {
        self.with(|s| {
            s.mono = s.mono.plus_secs(secs);
            s.uptime = s.uptime.plus_secs(secs);
            s.wall_unix += secs;
        });
    }
    /// Simulates sleeping for `secs` (monotonic advances, uptime does not).
    pub fn sleep_for(&self, secs: u64) {
        self.with(|s| {
            s.mono = s.mono.plus_secs(secs);
            s.wall_unix += secs;
        });
    }
}

impl Platform for FakePlatform {
    fn mono_now(&self) -> MonoNs {
        self.with(|s| s.mono)
    }
    fn uptime_now(&self) -> MonoNs {
        self.with(|s| s.uptime)
    }
    fn wall_now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(self.with(|s| s.wall_unix))
    }
    fn resolve_local_hm(&self, h: u8, m: u8, after: SystemTime) -> Result<SystemTime> {
        // UTC "local time" with no DST: enough for logic tests.
        let a = crate::platform::unix_secs(after);
        let day = a - a % 86_400;
        let mut t = day + h as u64 * 3600 + m as u64 * 60;
        if t <= a {
            t += 86_400;
        }
        Ok(crate::platform::from_unix_secs(t))
    }
    fn assertion_acquire(
        &self,
        kind: AssertKind,
        _reason: &str,
        timeout_s: u32,
    ) -> Result<AssertionId> {
        self.with(|s| {
            let id = s.next_id;
            s.next_id += 1;
            s.assertions.push((id, kind, timeout_s));
            Ok(AssertionId(id))
        })
    }
    fn assertion_renew(&self, id: AssertionId, timeout_s: u32) -> Result<()> {
        self.with(|s| match s.assertions.iter_mut().find(|a| a.0 == id.0) {
            Some(a) => {
                a.2 = timeout_s;
                Ok(())
            }
            None => Err(Error::internal("no such assertion")),
        })
    }
    fn assertion_release(&self, id: AssertionId) -> Result<()> {
        self.with(|s| {
            s.assertions.retain(|a| a.0 != id.0);
            Ok(())
        })
    }
    fn clamshell_bit_set(&self, disable_sleep: bool) -> Result<()> {
        self.with(|s| {
            if s.clamshell_fails {
                return Err(Error::unavailable("kern_return 0xe00002c1"));
            }
            s.clamshell = Some(disable_sleep);
            Ok(())
        })
    }
    fn lid_closed(&self) -> Option<bool> {
        self.with(|s| s.lid_closed)
    }
    fn desktop_mode(&self) -> Option<bool> {
        self.with(|s| s.desktop_mode)
    }
    fn sleep_disabled_live(&self) -> Result<bool> {
        Ok(self.with(|s| s.sleep_disabled))
    }
    fn sleep_disabled_persisted(&self) -> Result<Tri> {
        Ok(if self.with(|s| s.sleep_disabled) {
            Tri::Yes
        } else {
            Tri::No
        })
    }
    fn set_sleep_disabled(&self, on: bool) -> Result<()> {
        self.with(|s| s.sleep_disabled = on);
        Ok(())
    }
    fn sleep_now(&self) -> Result<()> {
        self.with(|s| s.sleepnow_calls += 1);
        Ok(())
    }
    fn display_sleep_now(&self) -> Result<()> {
        self.with(|s| s.display_off_calls += 1);
        Ok(())
    }
    fn power(&self) -> Result<PowerInfo> {
        Ok(self.with(|s| PowerInfo {
            sampled_at: s.mono,
            ..s.power
        }))
    }
    fn thermal(&self) -> Thermal {
        self.with(|s| s.thermal)
    }
    fn process_alive(&self, pid: i32) -> bool {
        self.with(|s| s.alive.contains(&pid))
    }
    fn find_process(&self, name: &str) -> Vec<i32> {
        self.with(|s| {
            s.procs
                .iter()
                .filter(|p| p.0 == name)
                .map(|p| p.1)
                .collect()
        })
    }
    fn boot_session_uuid(&self) -> Result<String> {
        Ok(self.with(|s| s.boot.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sleepdet::SleepDetector;

    #[test]
    fn fake_clock_drives_sleep_detector_and_until() {
        let p = FakePlatform::default();
        let mut d = SleepDetector::new(p.mono_now(), p.uptime_now());
        p.advance(30);
        assert!(d.check(p.mono_now(), p.uptime_now()).is_none());
        p.sleep_for(120);
        assert!(d.check(p.mono_now(), p.uptime_now()).is_some());
        // --until with a time already passed today resolves to tomorrow.
        let now = p.wall_now();
        let t = p.resolve_local_hm(0, 0, now).unwrap();
        assert!(t > now);
        assert!(crate::platform::unix_secs(t) - crate::platform::unix_secs(now) <= 86_400);
    }
}
