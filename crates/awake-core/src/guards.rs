//! Guard evaluation (SPEC §8.5, §9). Arming uses a strict `pct > floor`; ticking trips
//! at `pct <= floor`, so a session armed just above the floor is not revoked on its first
//! tick.

use crate::session::GuardConfig;
use crate::time::{MonoNs, NS_PER_SEC};
use crate::types::{PowerInfo, PowerSource, Thermal};

/// Telemetry older than this ends strict (lid) sessions.
pub const STALE_NS: u64 = 30 * NS_PER_SEC;
/// Arming requires telemetry fresher than this.
pub const ARM_FRESH_NS: u64 = 10 * NS_PER_SEC;
/// Warn when the battery is within this many points of the floor.
pub const WARN_MARGIN_PCT: u8 = 5;
/// Thermal cooldown after a thermal trip.
pub const COOLDOWN_SECS: u64 = 5 * 60;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GuardTrip {
    Battery,
    Thermal,
    Telemetry,
    AcLoss,
}

impl GuardTrip {
    pub fn reason(self) -> &'static str {
        match self {
            GuardTrip::Battery => "guard_battery",
            GuardTrip::Thermal => "guard_thermal",
            GuardTrip::Telemetry => "guard_telemetry",
            GuardTrip::AcLoss => "not_allowed_on_battery",
        }
    }
    pub fn describe(self) -> &'static str {
        match self {
            GuardTrip::Battery => "battery at or below the floor",
            GuardTrip::Thermal => "thermal pressure at or above the cutoff",
            GuardTrip::Telemetry => "power or thermal telemetry invalid or stale",
            GuardTrip::AcLoss => "not allowed on battery",
        }
    }
}

/// Arm-time check. `power` is a fresh sample (or `None` if sampling failed).
pub fn arm_check(
    cfg: &GuardConfig,
    power: Option<&PowerInfo>,
    thermal: Thermal,
    now: MonoNs,
) -> Result<(), GuardTrip> {
    if thermal.at_least(cfg.thermal_cutoff) {
        return Err(GuardTrip::Thermal);
    }
    if cfg.strict_telemetry {
        if thermal == Thermal::Unknown {
            return Err(GuardTrip::Telemetry);
        }
        match power {
            Some(p) if p.is_valid() && now.since(p.sampled_at) < ARM_FRESH_NS => {}
            _ => return Err(GuardTrip::Telemetry),
        }
    }
    if let (Some(floor), Some(p)) = (cfg.min_battery_pct, power)
        && p.source == PowerSource::Battery
    {
        match p.battery_pct {
            Some(pct) if pct > floor => {}
            Some(_) => return Err(GuardTrip::Battery),
            None if cfg.strict_telemetry => return Err(GuardTrip::Telemetry),
            None => {}
        }
    }
    Ok(())
}

/// Periodic power check. `last_valid` is the newest *valid* sample (or `None` if none was
/// ever taken); `latest_invalid` says whether the newest sample was invalid.
pub fn tick_power(
    cfg: &GuardConfig,
    last_valid: Option<&PowerInfo>,
    latest_invalid: bool,
    now: MonoNs,
) -> Option<GuardTrip> {
    if cfg.strict_telemetry {
        if latest_invalid {
            return Some(GuardTrip::Telemetry);
        }
        match last_valid {
            Some(p) if now.since(p.sampled_at) <= STALE_NS => {}
            _ => return Some(GuardTrip::Telemetry),
        }
    }
    if let (Some(floor), Some(p)) = (cfg.min_battery_pct, last_valid)
        && p.source == PowerSource::Battery
        && let Some(pct) = p.battery_pct
        && pct <= floor
    {
        return Some(GuardTrip::Battery);
    }
    None
}

/// Periodic thermal check. `unknown_since` is when thermal first read `Unknown` in the
/// current run of unknown readings.
pub fn tick_thermal(
    cfg: &GuardConfig,
    thermal: Thermal,
    unknown_since: Option<MonoNs>,
    now: MonoNs,
) -> Option<GuardTrip> {
    if thermal.at_least(cfg.thermal_cutoff) {
        return Some(GuardTrip::Thermal);
    }
    if cfg.strict_telemetry
        && thermal == Thermal::Unknown
        && let Some(t) = unknown_since
        && now.since(t) > STALE_NS
    {
        return Some(GuardTrip::Telemetry);
    }
    None
}

/// Non-fatal warning text (battery near the floor, thermal moderate).
pub fn warning(cfg: &GuardConfig, power: Option<&PowerInfo>, thermal: Thermal) -> Option<String> {
    if let (Some(floor), Some(p)) = (cfg.min_battery_pct, power)
        && p.source == PowerSource::Battery
        && let Some(pct) = p.battery_pct
        && pct <= floor.saturating_add(WARN_MARGIN_PCT)
    {
        return Some(format!("battery {pct} % is close to the {floor} % floor"));
    }
    if thermal == Thermal::Moderate {
        return Some("thermal pressure is moderate".to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{LidMode, default_guards};

    fn batt(pct: u8, at: u64) -> PowerInfo {
        PowerInfo {
            source: PowerSource::Battery,
            battery_pct: Some(pct),
            sampled_at: MonoNs::from_secs(at),
        }
    }
    fn ac(at: u64) -> PowerInfo {
        PowerInfo {
            source: PowerSource::Ac,
            battery_pct: None,
            sampled_at: MonoNs::from_secs(at),
        }
    }
    const NOW: u64 = 100;
    fn now() -> MonoNs {
        MonoNs::from_secs(NOW)
    }

    #[test]
    fn arm_boundary_is_strict() {
        let b = default_guards(LidMode::Clamshell); // floor 20
        assert_eq!(
            arm_check(&b, Some(&batt(21, NOW)), Thermal::Nominal, now()),
            Ok(())
        );
        assert_eq!(
            arm_check(&b, Some(&batt(20, NOW)), Thermal::Nominal, now()),
            Err(GuardTrip::Battery)
        );
        assert_eq!(
            arm_check(&b, Some(&ac(NOW)), Thermal::Nominal, now()),
            Ok(())
        );
    }

    #[test]
    fn tick_boundary_is_inclusive() {
        let b = default_guards(LidMode::Clamshell);
        assert_eq!(tick_power(&b, Some(&batt(21, NOW)), false, now()), None);
        assert_eq!(
            tick_power(&b, Some(&batt(20, NOW)), false, now()),
            Some(GuardTrip::Battery)
        );
    }

    #[test]
    fn telemetry_rules() {
        let b = default_guards(LidMode::Clamshell);
        let off = default_guards(LidMode::Off);
        // stale
        assert_eq!(
            tick_power(&b, Some(&batt(80, NOW - 31)), false, now()),
            Some(GuardTrip::Telemetry)
        );
        assert_eq!(
            tick_power(&off, Some(&batt(80, NOW - 31)), false, now()),
            None
        );
        // invalid newest sample
        assert_eq!(
            tick_power(&b, Some(&batt(80, NOW)), true, now()),
            Some(GuardTrip::Telemetry)
        );
        // never sampled
        assert_eq!(
            tick_power(&b, None, false, now()),
            Some(GuardTrip::Telemetry)
        );
        // arm needs fresh (<10 s) valid telemetry
        assert_eq!(
            arm_check(&b, Some(&batt(80, NOW - 11)), Thermal::Nominal, now()),
            Err(GuardTrip::Telemetry)
        );
        let unknown = PowerInfo {
            source: PowerSource::Unknown,
            battery_pct: None,
            sampled_at: now(),
        };
        assert_eq!(
            arm_check(&b, Some(&unknown), Thermal::Nominal, now()),
            Err(GuardTrip::Telemetry)
        );
        assert_eq!(
            arm_check(&off, Some(&unknown), Thermal::Nominal, now()),
            Ok(())
        );
        // thermal unknown
        assert_eq!(
            arm_check(&b, Some(&ac(NOW)), Thermal::Unknown, now()),
            Err(GuardTrip::Telemetry)
        );
        assert_eq!(
            tick_thermal(
                &b,
                Thermal::Unknown,
                Some(MonoNs::from_secs(NOW - 10)),
                now()
            ),
            None
        );
        assert_eq!(
            tick_thermal(
                &b,
                Thermal::Unknown,
                Some(MonoNs::from_secs(NOW - 31)),
                now()
            ),
            Some(GuardTrip::Telemetry)
        );
        assert_eq!(
            tick_thermal(&off, Thermal::Unknown, Some(MonoNs::from_secs(0)), now()),
            None
        );
    }

    #[test]
    fn thermal_cutoffs() {
        let b = default_guards(LidMode::Clamshell);
        let off = default_guards(LidMode::Off);
        assert_eq!(tick_thermal(&b, Thermal::Moderate, None, now()), None);
        assert_eq!(
            tick_thermal(&b, Thermal::Heavy, None, now()),
            Some(GuardTrip::Thermal)
        );
        assert_eq!(tick_thermal(&off, Thermal::Heavy, None, now()), None);
        assert_eq!(
            tick_thermal(&off, Thermal::Trapping, None, now()),
            Some(GuardTrip::Thermal)
        );
    }

    #[test]
    fn warnings() {
        let b = default_guards(LidMode::Clamshell);
        assert!(warning(&b, Some(&batt(25, NOW)), Thermal::Nominal).is_some());
        assert!(warning(&b, Some(&batt(26, NOW)), Thermal::Nominal).is_none());
        assert!(warning(&b, Some(&ac(NOW)), Thermal::Moderate).is_some());
    }
}
