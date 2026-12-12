//! Session model (SPEC §6): what the user asked for, normalised into an armed spec with
//! absolute monotonic deadlines and per-mode guard defaults.

use crate::time::{DAY, HOUR, MINUTE, MonoNs, format_duration};
use crate::types::Thermal;
use crate::{Error, Result};
use std::ffi::OsString;

/// Lid-off sessions with `-t` may last at most 7 days.
pub const MAX_LID_OFF_SECS: u64 = 7 * DAY;
/// Default cap for lid sessions (B and C).
pub const DEFAULT_LID_CAP_SECS: u64 = 12 * HOUR;
/// Largest cap a user may pick with `--max` in lid modes.
pub const MAX_LID_CAP_SECS: u64 = 24 * HOUR;
/// Daemon grants are at least 60 s.
pub const MIN_C_SECS: u64 = MINUTE;

pub const DEFAULT_B_MIN_BATTERY: u8 = 20;
pub const DEFAULT_C_MIN_BATTERY: u8 = 25;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndCondition {
    Indefinite,
    Deadline(MonoNs),
    Pid(i32),
    AppName(String),
    Command(Vec<OsString>),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DisplayPolicy {
    MaySleep,
    KeepOn,
    OffNow,
}

impl DisplayPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            DisplayPolicy::MaySleep => "may-sleep",
            DisplayPolicy::KeepOn => "keep-on",
            DisplayPolicy::OffNow => "off-now",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "may-sleep" => DisplayPolicy::MaySleep,
            "keep-on" => DisplayPolicy::KeepOn,
            "off-now" => DisplayPolicy::OffNow,
            _ => return None,
        })
    }
    pub fn describe(self) -> &'static str {
        match self {
            DisplayPolicy::MaySleep => "display may sleep",
            DisplayPolicy::KeepOn => "display kept on",
            DisplayPolicy::OffNow => "display off",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LidMode {
    Off,
    /// Mechanism B.
    Clamshell,
    /// Mechanism C (via `awaked`).
    NoSleep,
}

impl LidMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LidMode::Off => "off",
            LidMode::Clamshell => "b",
            LidMode::NoSleep => "c",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "off" => LidMode::Off,
            "b" => LidMode::Clamshell,
            "c" => LidMode::NoSleep,
            _ => return None,
        })
    }
    pub fn is_lid(self) -> bool {
        self != LidMode::Off
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardConfig {
    /// Battery floor while on battery. `None` disables the battery guard.
    pub min_battery_pct: Option<u8>,
    /// Thermal level at which the session ends.
    pub thermal_cutoff: Thermal,
    /// Cap in seconds (lid modes always have one).
    pub max_secs: Option<u64>,
    /// Lid modes: invalid or stale telemetry ends the session.
    pub strict_telemetry: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSpec {
    pub end: EndCondition,
    pub display: DisplayPolicy,
    pub lid: LidMode,
    pub guards: GuardConfig,
    /// The absolute cap (lid modes, or `--max`). Whichever of `end` and this comes first
    /// ends the session.
    pub hard_deadline: Option<MonoNs>,
    /// Wall-clock end, for display only (`ends 01:12`).
    pub end_wall_unix: Option<u64>,
    /// Human description of the end condition: `for 4h`, `until 23:30`, `while PID 42 runs`.
    pub end_desc: String,
}

impl SessionSpec {
    /// The earliest monotonic deadline (end deadline or cap), if any.
    pub fn effective_deadline(&self) -> Option<MonoNs> {
        let end = match self.end {
            EndCondition::Deadline(d) => Some(d),
            _ => None,
        };
        match (end, self.hard_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

/// The end condition as the user expressed it (before resolution).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndRequest {
    Indefinite,
    /// `-t`: seconds from now.
    For(u64),
    /// `--until` (or a `-t` relayed through the agent): a wall-clock unix time resolved
    /// by the client, plus the human description (`until 23:30`, `for 4h`).
    Until {
        wall_unix: u64,
        desc: String,
    },
    Pid(i32),
    App(String),
    Command(Vec<OsString>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub end: EndRequest,
    /// A deadline (`For` or `Until`) combined with a process end (`Pid`, `App`,
    /// `Command`): whichever comes first ends the session (SPEC §6.1; this is what lets
    /// `--lid --no-sleep` watch a process).
    pub deadline: Option<EndRequest>,
    pub display: DisplayPolicy,
    pub lid: LidMode,
    pub min_battery: Option<u8>,
    pub thermal_cutoff: Option<Thermal>,
    pub max_secs: Option<u64>,
}

impl Default for Request {
    fn default() -> Self {
        Request {
            end: EndRequest::Indefinite,
            deadline: None,
            display: DisplayPolicy::MaySleep,
            lid: LidMode::Off,
            min_battery: None,
            thermal_cutoff: None,
            max_secs: None,
        }
    }
}

/// Default guards per mode (SPEC §9).
pub fn default_guards(lid: LidMode) -> GuardConfig {
    match lid {
        LidMode::Off => GuardConfig {
            min_battery_pct: None,
            thermal_cutoff: Thermal::Trapping,
            max_secs: None,
            strict_telemetry: false,
        },
        LidMode::Clamshell => GuardConfig {
            min_battery_pct: Some(DEFAULT_B_MIN_BATTERY),
            thermal_cutoff: Thermal::Heavy,
            max_secs: Some(DEFAULT_LID_CAP_SECS),
            strict_telemetry: true,
        },
        LidMode::NoSleep => GuardConfig {
            min_battery_pct: Some(DEFAULT_C_MIN_BATTERY),
            thermal_cutoff: Thermal::Heavy,
            max_secs: Some(DEFAULT_LID_CAP_SECS),
            strict_telemetry: true,
        },
    }
}

/// Seconds left from a wall-clock target (0 if it is in the past).
fn secs_to_wall(target_unix: u64, now_unix: u64) -> u64 {
    target_unix.saturating_sub(now_unix)
}

/// Turns a [`Request`] into an armed [`SessionSpec`] (SPEC §6.1).
pub fn build_spec(req: &Request, now: MonoNs, now_wall_unix: u64) -> Result<SessionSpec> {
    let mut guards = default_guards(req.lid);
    if let Some(p) = req.min_battery {
        if p > 95 {
            return Err(Error::usage("--min-battery must be between 0 and 95"));
        }
        guards.min_battery_pct = Some(p);
    }
    if let Some(t) = req.thermal_cutoff {
        if !matches!(t, Thermal::Heavy | Thermal::Trapping) {
            return Err(Error::usage("--thermal-cutoff must be heavy or trapping"));
        }
        guards.thermal_cutoff = t;
    }
    if let Some(m) = req.max_secs {
        if m < MINUTE {
            return Err(Error::usage("--max must be at least 1m"));
        }
        if req.lid.is_lid() && m > MAX_LID_CAP_SECS {
            return Err(Error::usage(format!(
                "--max for lid modes is at most {}",
                format_duration(MAX_LID_CAP_SECS)
            )));
        }
        guards.max_secs = Some(m);
    }

    let deadline_secs = |e: &EndRequest| match e {
        EndRequest::For(s) => Some(*s),
        EndRequest::Until { wall_unix, .. } => Some(secs_to_wall(*wall_unix, now_wall_unix).max(1)),
        _ => None,
    };
    if let Some(d) = &req.deadline {
        if deadline_secs(d).is_none() {
            return Err(Error::usage("the combined deadline must be -t or --until"));
        }
        if !matches!(
            req.end,
            EndRequest::Pid(_) | EndRequest::App(_) | EndRequest::Command(_)
        ) {
            return Err(Error::usage(
                "a deadline can only be combined with -w, --app or --",
            ));
        }
    }
    // Requested length (the deadline-style end, or the combined deadline) in seconds.
    let requested: Option<u64> =
        deadline_secs(&req.end).or_else(|| req.deadline.as_ref().and_then(deadline_secs));

    if req.lid == LidMode::NoSleep && requested.is_none() {
        return Err(Error::usage(
            "--lid --no-sleep needs an explicit end: add -t DURATION or --until HH:MM",
        ));
    }
    if let Some(r) = requested {
        if !req.lid.is_lid() && r > MAX_LID_OFF_SECS {
            return Err(Error::usage(format!(
                "duration is at most {}",
                format_duration(MAX_LID_OFF_SECS)
            )));
        }
        if let Some(cap) = guards.max_secs
            && req.lid.is_lid()
            && r > cap
        {
            return Err(Error::usage(format!(
                "lid sessions are capped at {}; use --max (up to {}) for longer",
                format_duration(cap),
                format_duration(MAX_LID_CAP_SECS)
            )));
        }
        if req.lid == LidMode::NoSleep && r < MIN_C_SECS {
            return Err(Error::usage("--lid --no-sleep sessions last at least 1m"));
        }
    }

    let (end, end_desc, end_wall_unix) = match &req.end {
        EndRequest::Indefinite => (EndCondition::Indefinite, "indefinitely".to_string(), None),
        EndRequest::For(s) => (
            EndCondition::Deadline(now.plus_secs(*s)),
            format!("for {}", format_duration(*s)),
            Some(now_wall_unix + s),
        ),
        EndRequest::Until { wall_unix, desc } => {
            let s = requested.unwrap_or(1);
            (
                EndCondition::Deadline(now.plus_secs(s)),
                desc.clone(),
                Some(*wall_unix),
            )
        }
        EndRequest::Pid(p) => (EndCondition::Pid(*p), format!("while PID {p} runs"), None),
        EndRequest::App(a) => (
            EndCondition::AppName(a.clone()),
            format!("while {a} runs"),
            None,
        ),
        EndRequest::Command(argv) => {
            let name = argv
                .first()
                .map(|a| {
                    std::path::Path::new(a)
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            (
                EndCondition::Command(argv.clone()),
                format!("while {name} runs"),
                None,
            )
        }
    };
    if let EndCondition::AppName(a) = &end
        && a.is_empty()
    {
        return Err(Error::usage("--app needs a name"));
    }
    if let EndCondition::Command(argv) = &end
        && argv.is_empty()
    {
        return Err(Error::usage("-- needs a command"));
    }

    let mut hard_deadline = guards.max_secs.map(|m| now.plus_secs(m));
    let mut end_desc = end_desc;
    let mut end_wall_unix = end_wall_unix;
    // When --max wins, report it instead of a later process deadline.
    if let Some(m) = req.max_secs
        && requested.is_none_or(|r| m < r)
    {
        end_wall_unix = Some(now_wall_unix.saturating_add(m));
        end_desc = match &end {
            EndCondition::Indefinite => format!("for {} (cap)", format_duration(m)),
            EndCondition::Deadline(_) => format!("{end_desc} (capped at {})", format_duration(m)),
            _ => format!("{end_desc}, at most {}", format_duration(m)),
        };
    } else if let (Some(d), Some(r)) = (&req.deadline, requested) {
        let at = now.plus_secs(r);
        hard_deadline = Some(hard_deadline.map_or(at, |h| h.min(at)));
        end_wall_unix = Some(match d {
            EndRequest::Until { wall_unix, .. } => *wall_unix,
            _ => now_wall_unix + r,
        });
        let dd = match d {
            EndRequest::Until { desc, .. } => desc.clone(),
            _ => format!("at most {}", format_duration(r)),
        };
        end_desc = format!("{end_desc}, {dd}");
    }
    let mut spec = SessionSpec {
        end,
        display: req.display,
        lid: req.lid,
        guards,
        hard_deadline,
        end_wall_unix,
        end_desc,
    };
    // An indefinite lid session is really "until the cap".
    if spec.lid.is_lid()
        && spec.end == EndCondition::Indefinite
        && let Some(m) = spec.guards.max_secs
    {
        spec.end = EndCondition::Deadline(now.plus_secs(m));
        spec.end_desc = format!("for {} (lid cap)", format_duration(m));
        spec.end_wall_unix = Some(now_wall_unix + m);
    }
    if spec.end_wall_unix.is_none()
        && let Some(m) = spec.guards.max_secs
        && spec.lid.is_lid()
    {
        spec.end_wall_unix = Some(now_wall_unix + m);
    }
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(end: EndRequest, lid: LidMode) -> Request {
        Request {
            end,
            lid,
            ..Request::default()
        }
    }

    #[test]
    fn lid_off_indefinite_has_no_deadline() {
        let s = build_spec(&req(EndRequest::Indefinite, LidMode::Off), MonoNs(0), 1000).unwrap();
        assert_eq!(s.end, EndCondition::Indefinite);
        assert_eq!(s.effective_deadline(), None);
        assert_eq!(s.guards.min_battery_pct, None);
        assert_eq!(s.guards.thermal_cutoff, Thermal::Trapping);
    }

    #[test]
    fn lid_indefinite_becomes_cap() {
        let s = build_spec(
            &req(EndRequest::Indefinite, LidMode::Clamshell),
            MonoNs(0),
            1000,
        )
        .unwrap();
        assert_eq!(s.end, EndCondition::Deadline(MonoNs::from_secs(12 * HOUR)));
        assert_eq!(s.guards.min_battery_pct, Some(20));
    }

    #[test]
    fn no_sleep_requires_explicit_end() {
        assert!(build_spec(&req(EndRequest::Indefinite, LidMode::NoSleep), MonoNs(0), 0).is_err());
        assert!(build_spec(&req(EndRequest::Pid(1), LidMode::NoSleep), MonoNs(0), 0).is_err());
        let s = build_spec(&req(EndRequest::For(3600), LidMode::NoSleep), MonoNs(0), 0).unwrap();
        assert_eq!(s.guards.min_battery_pct, Some(25));
        assert!(build_spec(&req(EndRequest::For(30), LidMode::NoSleep), MonoNs(0), 0).is_err());
    }

    #[test]
    fn caps_and_limits() {
        assert!(
            build_spec(
                &req(EndRequest::For(13 * HOUR), LidMode::Clamshell),
                MonoNs(0),
                0
            )
            .is_err()
        );
        let mut r = req(EndRequest::For(13 * HOUR), LidMode::Clamshell);
        r.max_secs = Some(20 * HOUR);
        assert!(build_spec(&r, MonoNs(0), 0).is_ok());
        r.max_secs = Some(25 * HOUR);
        assert!(build_spec(&r, MonoNs(0), 0).is_err());
        assert!(build_spec(&req(EndRequest::For(8 * DAY), LidMode::Off), MonoNs(0), 0).is_err());
        // PID sessions in lid mode get the cap.
        let s = build_spec(&req(EndRequest::Pid(42), LidMode::Clamshell), MonoNs(0), 0).unwrap();
        assert_eq!(s.end, EndCondition::Pid(42));
        assert_eq!(s.effective_deadline(), Some(MonoNs::from_secs(12 * HOUR)));
    }

    #[test]
    fn max_reports_the_actual_deadline_even_while_watching_an_app() {
        let now = MonoNs::from_secs(10);
        let mut r = req(EndRequest::App("Safari".into()), LidMode::Off);
        r.max_secs = Some(1800);
        for (limit, expected, desc) in [
            (None, 1800, "while Safari runs, at most 30m"),
            (Some(3600), 1800, "while Safari runs, at most 30m"),
            (Some(900), 900, "while Safari runs, at most 15m"),
        ] {
            r.deadline = limit.map(EndRequest::For);
            let s = build_spec(&r, now, 1000).unwrap();
            assert_eq!(s.effective_deadline(), Some(now.plus_secs(expected)));
            assert_eq!(s.end_wall_unix, Some(1000 + expected));
            assert_eq!(s.end_desc, desc);
        }
        let s = build_spec(
            &Request {
                max_secs: Some(600),
                ..Default::default()
            },
            now,
            1000,
        )
        .unwrap();
        assert_eq!(s.end_wall_unix, Some(1600));
        assert_eq!(s.end_desc, "for 10m (cap)");
    }

    #[test]
    fn until_uses_wall_difference() {
        let r = req(
            EndRequest::Until {
                wall_unix: 1600,
                desc: "until 23:30".into(),
            },
            LidMode::Off,
        );
        let s = build_spec(&r, MonoNs::from_secs(50), 1000).unwrap();
        assert_eq!(s.end, EndCondition::Deadline(MonoNs::from_secs(650)));
        assert_eq!(s.end_desc, "until 23:30");
    }

    #[test]
    fn guard_overrides_validated() {
        let mut r = req(EndRequest::For(60), LidMode::Off);
        r.thermal_cutoff = Some(Thermal::Moderate);
        assert!(build_spec(&r, MonoNs(0), 0).is_err());
        r.thermal_cutoff = Some(Thermal::Heavy);
        r.min_battery = Some(30);
        let s = build_spec(&r, MonoNs(0), 0).unwrap();
        assert_eq!(s.guards.min_battery_pct, Some(30));
        assert_eq!(s.guards.thermal_cutoff, Thermal::Heavy);
    }

    #[test]
    fn c_with_process_end_needs_and_uses_the_deadline() {
        let now = MonoNs::from_secs(1000);
        let mut r = req(EndRequest::Pid(42), LidMode::NoSleep);
        assert!(build_spec(&r, now, 0).is_err(), "C + -w without a deadline");
        r.deadline = Some(EndRequest::For(3 * HOUR));
        let s = build_spec(&r, now, 0).unwrap();
        assert_eq!(s.end, EndCondition::Pid(42));
        assert_eq!(s.effective_deadline(), Some(now.plus_secs(3 * HOUR)));
        assert_eq!(s.end_wall_unix, Some(3 * HOUR));
        assert_eq!(s.end_desc, "while PID 42 runs, at most 3h");
        r.deadline = Some(EndRequest::For(30));
        assert!(build_spec(&r, now, 0).is_err(), "C deadline under 1 min");
        r.deadline = Some(EndRequest::For(13 * HOUR));
        assert!(build_spec(&r, now, 0).is_err(), "over the lid cap");
    }

    #[test]
    fn deadline_only_combines_with_process_ends() {
        let now = MonoNs::from_secs(1000);
        let mut r = req(EndRequest::For(60), LidMode::Off);
        r.deadline = Some(EndRequest::For(120));
        assert!(build_spec(&r, now, 0).is_err());
        let mut r = req(EndRequest::App("Safari".into()), LidMode::Off);
        r.deadline = Some(EndRequest::Pid(3));
        assert!(build_spec(&r, now, 0).is_err());
        r.deadline = Some(EndRequest::Until {
            wall_unix: 3600,
            desc: "until 01:00".into(),
        });
        let s = build_spec(&r, now, 0).unwrap();
        assert_eq!(s.hard_deadline, Some(now.plus_secs(3600)));
        assert_eq!(s.end_desc, "while Safari runs, until 01:00");
    }
}
