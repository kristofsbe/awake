//! Power sources via IOPowerSources (SPEC §5.1, §5.2).

use crate::cf::{self, CfOwned};
use awake_core::MonoNs;
use awake_core::types::{PowerInfo, PowerSource};
use awake_core::{Error, Result};
use awake_sys as sys;
use std::sync::atomic::{AtomicBool, Ordering};

/// Raw fields for `awake probe power`.
#[derive(Debug, Default, Clone)]
pub struct RawPower {
    pub providing: Option<String>,
    pub has_battery: bool,
    pub current_capacity: Option<i64>,
    pub max_capacity: Option<i64>,
    pub is_charging: Option<bool>,
    pub power_source_state: Option<String>,
}

pub fn raw() -> Result<RawPower> {
    // SAFETY: Copy functions return +1 objects wrapped in CfOwned; Get functions return
    // objects borrowed from `blob`, which outlives their use.
    unsafe {
        let blob = CfOwned::new(sys::IOPSCopyPowerSourcesInfo())
            .ok_or_else(|| Error::internal("IOPSCopyPowerSourcesInfo failed"))?;
        let mut out = RawPower {
            providing: cf::to_string(sys::IOPSGetProvidingPowerSourceType(blob.as_ptr())),
            ..Default::default()
        };
        // A failed list copy must not look like "no battery" (= a valid desktop on AC).
        let list = CfOwned::new(sys::IOPSCopyPowerSourcesList(blob.as_ptr()))
            .ok_or_else(|| Error::internal("IOPSCopyPowerSourcesList failed"))?;
        {
            let n = sys::CFArrayGetCount(list.as_ptr());
            for i in 0..n {
                let ps = sys::CFArrayGetValueAtIndex(list.as_ptr(), i);
                let desc = sys::IOPSGetPowerSourceDescription(blob.as_ptr(), ps);
                if cf::to_string(cf::dict_get(desc, "Type")).as_deref() != Some("InternalBattery") {
                    continue;
                }
                out.has_battery = true;
                out.current_capacity = cf::to_i64(cf::dict_get(desc, "Current Capacity"));
                out.max_capacity = cf::to_i64(cf::dict_get(desc, "Max Capacity"));
                out.is_charging = cf::to_bool(cf::dict_get(desc, "Is Charging"));
                out.power_source_state = cf::to_string(cf::dict_get(desc, "Power Source State"));
                break;
            }
        }
        if out.has_battery {
            SEEN_BATTERY.store(true, Ordering::Relaxed);
        }
        Ok(out)
    }
}

/// Set once this process has seen an internal battery: from then on a missing battery
/// entry is a telemetry failure (powerd restarting, an empty list), not a desktop.
static SEEN_BATTERY: AtomicBool = AtomicBool::new(false);

pub fn interpret(r: &RawPower, now: MonoNs) -> PowerInfo {
    interpret_with(r, now, SEEN_BATTERY.load(Ordering::Relaxed))
}

fn interpret_with(r: &RawPower, now: MonoNs, seen_battery: bool) -> PowerInfo {
    if !r.has_battery {
        // A desktop reports AC with no battery (valid). Anything else (battery power
        // claimed without a battery entry, no providing type, or a battery seen earlier)
        // is invalid telemetry, which the guards treat as such.
        let source = match r.providing.as_deref() {
            Some("AC Power") if !seen_battery => PowerSource::Ac,
            _ => PowerSource::Unknown,
        };
        return PowerInfo {
            source,
            battery_pct: None,
            sampled_at: now,
        };
    }
    let source = match r.providing.as_deref().or(r.power_source_state.as_deref()) {
        Some("AC Power") => PowerSource::Ac,
        Some("Battery Power") => PowerSource::Battery,
        _ => PowerSource::Unknown,
    };
    let battery_pct = match (r.current_capacity, r.max_capacity) {
        (Some(c), Some(m)) if m > 0 && c >= 0 => Some(((c * 100) / m).min(100) as u8),
        _ => None,
    };
    PowerInfo {
        source,
        battery_pct,
        sampled_at: now,
    }
}

pub fn sample(now: MonoNs) -> Result<PowerInfo> {
    Ok(interpret(&raw()?, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(providing: Option<&str>, has_battery: bool, cur: Option<i64>) -> RawPower {
        RawPower {
            providing: providing.map(str::to_string),
            has_battery,
            current_capacity: cur,
            max_capacity: cur.map(|_| 100),
            ..Default::default()
        }
    }

    #[test]
    fn desktop_on_ac_is_valid() {
        let p = interpret_with(&raw(Some("AC Power"), false, None), MonoNs(1), false);
        assert_eq!(p.source, PowerSource::Ac);
        assert!(p.is_valid());
    }

    #[test]
    fn missing_battery_entry_on_battery_power_is_invalid() {
        let p = interpret_with(&raw(Some("Battery Power"), false, None), MonoNs(1), false);
        assert_eq!(p.source, PowerSource::Unknown);
        assert!(!p.is_valid());
        assert!(!interpret_with(&raw(None, false, None), MonoNs(1), false).is_valid());
    }

    #[test]
    fn battery_disappearing_is_invalid() {
        let p = interpret_with(&raw(Some("AC Power"), false, None), MonoNs(1), true);
        assert!(!p.is_valid());
    }

    #[test]
    fn laptop_on_battery() {
        let p = interpret_with(&raw(Some("Battery Power"), true, Some(42)), MonoNs(1), true);
        assert_eq!(p.source, PowerSource::Battery);
        assert_eq!(p.battery_pct, Some(42));
    }
}
