//! `awaked.conf` (SPEC §8.1): `key = value`, `#` comments, unknown keys rejected,
//! ranges enforced.

use crate::types::Thermal;
use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonConf {
    pub allowed_uid: u32,
    pub max_session_hours: u32,
    pub hard_min_battery_pct: u8,
    pub default_min_battery_pct: u8,
    pub thermal_cutoff: Thermal,
    pub lease_ttl_secs: u32,
    pub allow_battery: bool,
}

impl DaemonConf {
    pub fn with_uid(uid: u32) -> Self {
        DaemonConf {
            allowed_uid: uid,
            max_session_hours: 12,
            hard_min_battery_pct: 10,
            default_min_battery_pct: 25,
            thermal_cutoff: Thermal::Heavy,
            lease_ttl_secs: 20,
            allow_battery: true,
        }
    }

    pub fn max_session_secs(&self) -> u64 {
        self.max_session_hours as u64 * 3600
    }

    /// The effective battery floor for a grant: `max(hard, given or default)`.
    pub fn floor_for(&self, given: Option<u8>) -> u8 {
        self.hard_min_battery_pct
            .max(given.unwrap_or(self.default_min_battery_pct))
    }

    pub fn parse(text: &str) -> Result<DaemonConf> {
        let mut c = DaemonConf::with_uid(0);
        let mut have_uid = false;
        for (i, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let err = |m: &str| Error::usage(format!("awaked.conf line {}: {m}", i + 1));
            let (k, v) = line
                .split_once('=')
                .ok_or_else(|| err("expected key = value"))?;
            let (k, v) = (k.trim(), v.trim());
            let num = |lo: u64, hi: u64| -> Result<u64> {
                let n: u64 = v
                    .parse()
                    .map_err(|_| err(&format!("{k} must be a number")))?;
                if n < lo || n > hi {
                    return Err(err(&format!("{k} must be in {lo}..={hi}")));
                }
                Ok(n)
            };
            match k {
                "allowed_uid" => {
                    let n = num(1, u32::MAX as u64)?;
                    c.allowed_uid = n as u32;
                    have_uid = true;
                }
                "max_session_hours" => c.max_session_hours = num(1, 24)? as u32,
                "hard_min_battery_pct" => c.hard_min_battery_pct = num(5, 50)? as u8,
                "default_min_battery_pct" => c.default_min_battery_pct = num(5, 95)? as u8,
                "thermal_cutoff" => {
                    c.thermal_cutoff = match v {
                        "heavy" => Thermal::Heavy,
                        "trapping" => Thermal::Trapping,
                        _ => return Err(err("thermal_cutoff must be heavy or trapping")),
                    }
                }
                "lease_ttl_secs" => c.lease_ttl_secs = num(10, 120)? as u32,
                "allow_battery" => {
                    c.allow_battery = match v {
                        "true" | "yes" | "1" => true,
                        "false" | "no" | "0" => false,
                        _ => return Err(err("allow_battery must be true or false")),
                    }
                }
                _ => return Err(err(&format!("unknown key '{k}'"))),
            }
        }
        if !have_uid {
            return Err(Error::usage("awaked.conf: allowed_uid is required"));
        }
        if c.default_min_battery_pct < c.hard_min_battery_pct {
            c.default_min_battery_pct = c.hard_min_battery_pct;
        }
        Ok(c)
    }

    pub fn format(&self) -> String {
        format!(
            "# awaked configuration. Unknown keys are rejected. See SPEC §8.1.\n\
             allowed_uid = {}\n\
             max_session_hours = {}          # 1..24\n\
             hard_min_battery_pct = {}       # non-overridable floor, 5..50\n\
             default_min_battery_pct = {}    # used when the client omits it\n\
             thermal_cutoff = {}             # heavy | trapping\n\
             lease_ttl_secs = {}             # client renews every 5 s\n\
             allow_battery = {}              # false => C only while on AC; AC loss revokes\n",
            self.allowed_uid,
            self.max_session_hours,
            self.hard_min_battery_pct,
            self.default_min_battery_pct,
            self.thermal_cutoff.as_str(),
            self.lease_ttl_secs,
            self.allow_battery
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_example_parses() {
        let text = "allowed_uid = 501\nmax_session_hours = 12          # 1..24\nhard_min_battery_pct = 10\ndefault_min_battery_pct = 25\nthermal_cutoff = heavy\nlease_ttl_secs = 20\nallow_battery = true\n";
        let c = DaemonConf::parse(text).unwrap();
        assert_eq!(c, DaemonConf::with_uid(501));
        assert_eq!(DaemonConf::parse(&c.format()).unwrap(), c);
        assert_eq!(c.floor_for(None), 25);
        assert_eq!(c.floor_for(Some(5)), 10);
        assert_eq!(c.floor_for(Some(40)), 40);
    }

    #[test]
    fn rejects() {
        for bad in [
            "allowed_uid = 501\nbogus = 1",
            "allowed_uid = 0",
            "max_session_hours = 12",
            "allowed_uid = 501\nmax_session_hours = 25",
            "allowed_uid = 501\nhard_min_battery_pct = 4",
            "allowed_uid = 501\nthermal_cutoff = moderate",
            "allowed_uid = 501\nallow_battery = maybe",
            "allowed_uid 501",
        ] {
            assert!(DaemonConf::parse(bad).is_err(), "{bad}");
        }
    }
}
