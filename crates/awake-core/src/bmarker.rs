//! The B owner marker (`~/Library/Application Support/awake/b-owner`) and the orphan
//! recovery decision table (SPEC §7.1).

use crate::kv;
use crate::time::{MonoNs, NS_PER_SEC};

/// A held lock with a heartbeat older than this means the owner is hung or stopped.
pub const HEARTBEAT_STALE_NS: u64 = 60 * NS_PER_SEC;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BMarker {
    pub pid: i32,
    pub boot: String,
    pub started: MonoNs,
    pub heartbeat: MonoNs,
    pub generation: u64,
}

impl BMarker {
    /// Fixed-width numeric fields so the heartbeat can be rewritten in place without
    /// changing the file length.
    pub fn format(&self) -> String {
        format!(
            "v2 pid={} boot={} started={:020} heartbeat={:020} generation={:020}\n",
            self.pid, self.boot, self.started.0, self.heartbeat.0, self.generation
        )
    }
    pub fn parse(s: &str) -> Option<BMarker> {
        // v2: `heartbeat` is on the uptime clock (ADR-0008). A v1 marker (monotonic
        // heartbeat) does not parse, so its age is never misread.
        let kv = kv::parse_line(s.lines().next()?, Some("v2"))?;
        Some(BMarker {
            pid: kv::get_i64(&kv, "pid")? as i32,
            boot: kv::get(&kv, "boot")?.to_string(),
            started: MonoNs(kv::get_u64(&kv, "started")?),
            heartbeat: MonoNs(kv::get_u64(&kv, "heartbeat")?),
            generation: kv::get_u64(&kv, "generation")?,
        })
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OrphanAction {
    /// No marker, or a live owner with a fresh heartbeat.
    Nothing,
    /// Owner gone, same boot: clear the bit, then unlink the marker.
    ClearAndUnlink,
    /// Owner gone, other boot (or unreadable marker): the bit reset with the reboot;
    /// only unlink the marker (SPEC §7.1: never touch a bit we cannot prove is ours).
    UnlinkOnly,
    /// Lock held but heartbeat stale: clear the bit, keep the marker (the owner keeps
    /// its lock; if it resumes, its next tick re-asserts).
    ClearHung,
}

/// `lock_free`: we obtained `flock(LOCK_EX|LOCK_NB)` on the marker.
pub fn orphan_decision(
    marker_exists: bool,
    lock_free: bool,
    marker: Option<&BMarker>,
    boot_now: &str,
    mono_now: MonoNs,
) -> OrphanAction {
    if !marker_exists {
        return OrphanAction::Nothing;
    }
    match (lock_free, marker) {
        (true, Some(m)) if m.boot == boot_now => OrphanAction::ClearAndUnlink,
        (true, _) => OrphanAction::UnlinkOnly,
        (false, Some(m))
            if m.boot == boot_now && mono_now.since(m.heartbeat) > HEARTBEAT_STALE_NS =>
        {
            OrphanAction::ClearHung
        }
        (false, _) => OrphanAction::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(boot: &str, hb: u64) -> BMarker {
        BMarker {
            pid: 42,
            boot: boot.into(),
            started: MonoNs::from_secs(1),
            heartbeat: MonoNs::from_secs(hb),
            generation: 7,
        }
    }

    #[test]
    fn roundtrip_fixed_width() {
        let a = m("ABC", 5);
        let mut b = a.clone();
        b.heartbeat = MonoNs(u64::MAX / 3);
        assert_eq!(BMarker::parse(&a.format()), Some(a.clone()));
        assert_eq!(a.format().len(), b.format().len());
    }

    #[test]
    fn decision_table() {
        use OrphanAction::*;
        let now = MonoNs::from_secs(1000);
        // lock free/held × heartbeat fresh/stale × boot match/mismatch
        let cases = [
            (true, 990, "B", ClearAndUnlink),
            (true, 100, "B", ClearAndUnlink),
            (true, 990, "X", UnlinkOnly),
            (true, 100, "X", UnlinkOnly),
            (false, 990, "B", Nothing),
            (false, 100, "B", ClearHung),
            (false, 990, "X", Nothing),
            (false, 100, "X", Nothing),
        ];
        for (free, hb, boot, want) in cases {
            assert_eq!(
                orphan_decision(true, free, Some(&m(boot, hb)), "B", now),
                want,
                "{free} {hb} {boot}"
            );
        }
        assert_eq!(orphan_decision(false, true, None, "B", now), Nothing);
        assert_eq!(orphan_decision(true, true, None, "B", now), UnlinkOnly);
        assert_eq!(
            BMarker::parse("v1 pid=1 boot=B started=1 heartbeat=1 generation=1\n"),
            None
        );
        assert_eq!(orphan_decision(true, false, None, "B", now), Nothing);
    }
}
