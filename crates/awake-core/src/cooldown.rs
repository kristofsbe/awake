//! Thermal cooldown (SPEC §6.2). Not a session state: a persisted `cooldown_until`
//! (wall clock + boot UUID). While active, or while thermal is above Moderate, new lid
//! sessions are refused. A-only sessions are unaffected.

use crate::kv;
use crate::types::Thermal;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cooldown {
    pub until_unix: u64,
    pub boot: String,
}

impl Cooldown {
    pub fn format(&self) -> String {
        format!("v1 until={} boot={}\n", self.until_unix, self.boot)
    }
    pub fn parse(s: &str) -> Option<Cooldown> {
        let kv = kv::parse_line(s.lines().next()?, Some("v1"))?;
        Some(Cooldown {
            until_unix: kv::get_u64(&kv, "until")?,
            boot: kv::get(&kv, "boot")?.to_string(),
        })
    }
    /// A cooldown from an earlier boot no longer applies.
    pub fn active(&self, now_unix: u64, boot: &str) -> bool {
        self.boot == boot && now_unix < self.until_unix
    }
}

/// Why a new lid session is refused, if it is.
pub fn lid_block_reason(
    cd: Option<&Cooldown>,
    now_unix: u64,
    boot: &str,
    thermal: Thermal,
) -> Option<String> {
    if let Some(c) = cd
        && c.active(now_unix, boot)
    {
        return Some(format!(
            "thermal cooldown: lid sessions are refused for {} more s",
            c.until_unix - now_unix
        ));
    }
    if thermal.above_moderate() {
        return Some(format!(
            "thermal pressure is {thermal}; lid sessions need moderate or lower"
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistence_and_expiry() {
        let c = Cooldown {
            until_unix: 1000,
            boot: "B1".into(),
        };
        assert_eq!(Cooldown::parse(&c.format()), Some(c.clone()));
        assert!(c.active(999, "B1"));
        assert!(!c.active(1000, "B1"));
        assert!(!c.active(999, "B2"));
        assert!(lid_block_reason(Some(&c), 500, "B1", Thermal::Nominal).is_some());
        assert!(lid_block_reason(Some(&c), 1500, "B1", Thermal::Nominal).is_none());
        assert!(lid_block_reason(None, 0, "B1", Thermal::Heavy).is_some());
        assert!(lid_block_reason(None, 0, "B1", Thermal::Moderate).is_none());
        assert!(Cooldown::parse("garbage").is_none());
    }
}
