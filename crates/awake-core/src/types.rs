//! Small shared value types.

use crate::time::MonoNs;
use std::fmt;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum AssertKind {
    PreventUserIdleSystemSleep,
    PreventUserIdleDisplaySleep,
}

impl AssertKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AssertKind::PreventUserIdleSystemSleep => "PreventUserIdleSystemSleep",
            AssertKind::PreventUserIdleDisplaySleep => "PreventUserIdleDisplaySleep",
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct AssertionId(pub u32);

/// Thermal pressure (macOS enum: Nominal=0 … Sleeping=4). `Unknown` for anything else
/// or when the notify call fails. `Unknown` is not ordered against the levels: use
/// [`Thermal::level`].
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Thermal {
    Nominal,
    Moderate,
    Heavy,
    Trapping,
    Sleeping,
    Unknown,
}

impl Thermal {
    pub fn from_raw(v: u64) -> Thermal {
        match v {
            0 => Thermal::Nominal,
            1 => Thermal::Moderate,
            2 => Thermal::Heavy,
            3 => Thermal::Trapping,
            4 => Thermal::Sleeping,
            _ => Thermal::Unknown,
        }
    }
    pub fn level(self) -> Option<u8> {
        match self {
            Thermal::Nominal => Some(0),
            Thermal::Moderate => Some(1),
            Thermal::Heavy => Some(2),
            Thermal::Trapping => Some(3),
            Thermal::Sleeping => Some(4),
            Thermal::Unknown => None,
        }
    }
    /// True if `self` is a known level at or above `cutoff`.
    pub fn at_least(self, cutoff: Thermal) -> bool {
        matches!((self.level(), cutoff.level()), (Some(a), Some(b)) if a >= b)
    }
    /// True if `self` is a known level above Moderate (blocks new lid sessions).
    pub fn above_moderate(self) -> bool {
        self.at_least(Thermal::Heavy)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Thermal::Nominal => "nominal",
            Thermal::Moderate => "moderate",
            Thermal::Heavy => "heavy",
            Thermal::Trapping => "trapping",
            Thermal::Sleeping => "sleeping",
            Thermal::Unknown => "unknown",
        }
    }
    pub fn parse(s: &str) -> Option<Thermal> {
        Some(match s {
            "nominal" => Thermal::Nominal,
            "moderate" => Thermal::Moderate,
            "heavy" => Thermal::Heavy,
            "trapping" => Thermal::Trapping,
            "sleeping" => Thermal::Sleeping,
            "unknown" => Thermal::Unknown,
            _ => return None,
        })
    }
}

impl fmt::Display for Thermal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum PowerSource {
    Ac,
    Battery,
    Unknown,
}

impl PowerSource {
    pub fn as_str(self) -> &'static str {
        match self {
            PowerSource::Ac => "ac",
            PowerSource::Battery => "battery",
            PowerSource::Unknown => "unknown",
        }
    }
    pub fn parse(s: &str) -> PowerSource {
        match s {
            "ac" => PowerSource::Ac,
            "battery" => PowerSource::Battery,
            _ => PowerSource::Unknown,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct PowerInfo {
    pub source: PowerSource,
    pub battery_pct: Option<u8>,
    pub sampled_at: MonoNs,
}

impl PowerInfo {
    /// SPEC §5.2 power telemetry rules: `Unknown` source is invalid; on battery a
    /// missing percentage is invalid; a desktop (`Ac`, no battery) is valid.
    pub fn is_valid(&self) -> bool {
        match self.source {
            PowerSource::Unknown => false,
            PowerSource::Battery => self.battery_pct.is_some(),
            PowerSource::Ac => true,
        }
    }
    pub fn describe(&self) -> String {
        match (self.source, self.battery_pct) {
            (PowerSource::Ac, Some(p)) => format!("Battery {p} % · on AC"),
            (PowerSource::Ac, None) => "on AC (no battery)".to_string(),
            (PowerSource::Battery, Some(p)) => format!("Battery {p} % · on battery"),
            (PowerSource::Battery, None) => "on battery (level unknown)".to_string(),
            (PowerSource::Unknown, _) => "power source unknown".to_string(),
        }
    }
}

/// Three-valued answer for `pmset -g` parsing.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

impl Tri {
    pub fn as_str(self) -> &'static str {
        match self {
            Tri::Yes => "1",
            Tri::No => "0",
            Tri::Unknown => "?",
        }
    }
}

/// Whether B (selector 12) has been seen to fail on this machine (SPEC §6.3).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum LidReliability {
    Ok,
    Unreliable,
}
