//! Sleep detector (SPEC §5.2): `slept = mono − uptime` grows by the time spent asleep.
//! Any increase above 2 s since the last check means the system slept.

use crate::time::{MonoNs, NS_PER_SEC};

pub const THRESHOLD_NS: u64 = 2 * NS_PER_SEC;

#[derive(Debug, Clone, Copy)]
pub struct SleepDetector {
    base: u64,
    /// Total sleep observed since construction, in ns.
    pub total_slept_ns: u64,
    pub events: u32,
}

impl SleepDetector {
    pub fn new(mono: MonoNs, uptime: MonoNs) -> Self {
        SleepDetector {
            base: mono.0.saturating_sub(uptime.0),
            total_slept_ns: 0,
            events: 0,
        }
    }

    /// Returns `Some(slept_ns)` if the system slept since the previous call.
    pub fn check(&mut self, mono: MonoNs, uptime: MonoNs) -> Option<u64> {
        let now = mono.0.saturating_sub(uptime.0);
        let delta = now.saturating_sub(self.base);
        if delta > THRESHOLD_NS {
            self.base = now;
            self.total_slept_ns += delta;
            self.events += 1;
            Some(delta)
        } else {
            None
        }
    }

    /// Like [`check`](Self::check) but does not rebase; used to ask "has the system slept
    /// since this detector was created".
    pub fn slept_since_start(&self, mono: MonoNs, uptime: MonoNs) -> bool {
        mono.0.saturating_sub(uptime.0).saturating_sub(self.base) > THRESHOLD_NS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_sleep_only_above_threshold() {
        let s = MonoNs::from_secs;
        let mut d = SleepDetector::new(s(100), s(90));
        assert_eq!(d.check(s(110), s(100)), None); // no drift
        assert_eq!(d.check(s(112), s(101)), None); // 1 s drift: noise
        assert!(d.check(s(200), s(110)).is_some()); // slept ~80 s
        assert_eq!(d.events, 1);
        assert_eq!(d.check(s(201), s(111)), None); // rebased
        let d2 = SleepDetector::new(s(0), s(0));
        assert!(d2.slept_since_start(s(10), s(5)));
        assert!(!d2.slept_since_start(s(10), s(9)));
    }
}
