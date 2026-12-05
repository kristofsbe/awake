//! Power sources via IOPowerSources (SPEC §5.1, §5.2).

use crate::cf::{self, CfOwned};
use awake_core::MonoNs;
use awake_core::types::{PowerInfo, PowerSource};
use awake_core::{Error, Result};
use awake_sys as sys;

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
        let blob = CfOwned::new(sys::IOPSCopyPowerSourcesInfo()).ok_or_else(|| Error::internal("IOPSCopyPowerSourcesInfo failed"))?;
        let mut out = RawPower { providing: cf::to_string(sys::IOPSGetProvidingPowerSourceType(blob.as_ptr())), ..Default::default() };
        if let Some(list) = CfOwned::new(sys::IOPSCopyPowerSourcesList(blob.as_ptr())) {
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
        Ok(out)
    }
}

pub fn interpret(r: &RawPower, now: MonoNs) -> PowerInfo {
    if !r.has_battery {
        // Desktop: AC, no battery (valid).
        return PowerInfo { source: PowerSource::Ac, battery_pct: None, sampled_at: now };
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
    PowerInfo { source, battery_pct, sampled_at: now }
}

pub fn sample(now: MonoNs) -> Result<PowerInfo> {
    Ok(interpret(&raw()?, now))
}
