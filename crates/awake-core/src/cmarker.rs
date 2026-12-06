//! The C recovery marker (`/Library/Application Support/awake/c-active`, SPEC §8.3).
//! Written and fsynced before `SleepDisabled` is set; removed only after the disable is
//! verified. Its presence at daemon start triggers the recovery path.

use crate::kv;
use crate::time::MonoNs;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CMarker {
    pub lease: u64,
    pub boot: String,
    pub uid: u32,
    pub pid: i32,
    pub granted_wall: u64,
    pub deadline_mono: MonoNs,
}

impl CMarker {
    pub fn format(&self) -> String {
        format!(
            "v1 lease={} boot={} uid={} pid={} granted_wall={} deadline_mono={}\n",
            self.lease, self.boot, self.uid, self.pid, self.granted_wall, self.deadline_mono.0
        )
    }
    pub fn parse(s: &str) -> Option<CMarker> {
        let kv = kv::parse_line(s.lines().next()?, Some("v1"))?;
        Some(CMarker {
            lease: kv::get_u64(&kv, "lease")?,
            boot: kv::get(&kv, "boot")?.to_string(),
            uid: kv::get_u64(&kv, "uid")? as u32,
            pid: kv::get_i64(&kv, "pid")? as i32,
            granted_wall: kv::get_u64(&kv, "granted_wall")?,
            deadline_mono: MonoNs(kv::get_u64(&kv, "deadline_mono")?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let m = CMarker {
            lease: 9,
            boot: "U".into(),
            uid: 501,
            pid: 77,
            granted_wall: 123,
            deadline_mono: MonoNs(456),
        };
        assert_eq!(CMarker::parse(&m.format()), Some(m));
        assert_eq!(CMarker::parse("v1 lease=x"), None);
    }
}
