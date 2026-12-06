//! The engine's published state, read by `awake status` (over `agent.sock`) and by the
//! menu bar (in-process).

use awake_core::agent_proto::Message;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub active: bool,
    pub end_desc: String,
    /// `may-sleep | keep-on | off-now`
    pub display: String,
    /// `off | b | c`
    pub lid: String,
    pub remaining_secs: Option<u64>,
    pub end_wall: Option<u64>,
    /// `A`, `A+B`, `A+C`
    pub mechanism: String,
    pub warning: Option<String>,
    pub last_end: Option<String>,
    pub battery_pct: Option<u8>,
    /// `ac | battery | unknown`
    pub power_source: String,
    pub thermal: String,
    pub lid_closed: Option<bool>,
    pub desktop_mode: Option<bool>,
    pub b_asserted: bool,
    pub sleep_disabled_live: Option<bool>,
    /// `1 | 0 | ?`
    pub sleep_disabled_persisted: String,
    pub unexpected_sleeps: u32,
    pub lid_unreliable: bool,
    pub cooldown_secs: Option<u64>,
    pub b_unavailable: Option<String>,
    pub daemon_installed: bool,
    pub c_lease: Option<u64>,
    pub child_pid: Option<i32>,
    /// In-process only (not sent over agent.sock): the active session's request with
    /// relative deadlines made absolute, so the menu can re-apply toggles without
    /// changing the end condition or the guards.
    pub request: Option<awake_core::session::Request>,
    /// In-process only: the session's effective monotonic deadline, if any.
    pub request_deadline: Option<awake_core::MonoNs>,
}

fn ob(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "1",
        Some(false) => "0",
        None => "",
    }
}

fn pb(s: Option<&str>) -> Option<bool> {
    match s {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    }
}

impl Snapshot {
    pub fn to_message(&self) -> Message {
        let mut m = Message::new("OK");
        m.push("active", if self.active { "1" } else { "0" });
        m.push("end_desc", &self.end_desc);
        m.push("display", &self.display);
        m.push("lid", &self.lid);
        m.push(
            "remaining",
            self.remaining_secs
                .map(|v| v.to_string())
                .unwrap_or_default(),
        );
        m.push(
            "end_wall",
            self.end_wall.map(|v| v.to_string()).unwrap_or_default(),
        );
        m.push("mechanism", &self.mechanism);
        m.push("warning", self.warning.clone().unwrap_or_default());
        m.push("last_end", self.last_end.clone().unwrap_or_default());
        m.push(
            "battery",
            self.battery_pct.map(|v| v.to_string()).unwrap_or_default(),
        );
        m.push("power", &self.power_source);
        m.push("thermal", &self.thermal);
        m.push("lid_closed", ob(self.lid_closed));
        m.push("desktop_mode", ob(self.desktop_mode));
        m.push("b_asserted", if self.b_asserted { "1" } else { "0" });
        m.push("sd_live", ob(self.sleep_disabled_live));
        m.push("sd_persisted", &self.sleep_disabled_persisted);
        m.push("unexpected_sleeps", self.unexpected_sleeps);
        m.push(
            "lid_unreliable",
            if self.lid_unreliable { "1" } else { "0" },
        );
        m.push(
            "cooldown",
            self.cooldown_secs
                .map(|v| v.to_string())
                .unwrap_or_default(),
        );
        m.push(
            "b_unavailable",
            self.b_unavailable.clone().unwrap_or_default(),
        );
        m.push(
            "daemon_installed",
            if self.daemon_installed { "1" } else { "0" },
        );
        m.push(
            "c_lease",
            self.c_lease.map(|v| v.to_string()).unwrap_or_default(),
        );
        m
    }

    pub fn from_message(m: &Message) -> Snapshot {
        let s = |k: &str| m.get(k).unwrap_or("").to_string();
        let opt = |k: &str| m.get(k).filter(|v| !v.is_empty()).map(str::to_string);
        Snapshot {
            active: m.get("active") == Some("1"),
            end_desc: s("end_desc"),
            display: s("display"),
            lid: s("lid"),
            remaining_secs: m.get("remaining").and_then(|v| v.parse().ok()),
            end_wall: m.get("end_wall").and_then(|v| v.parse().ok()),
            mechanism: s("mechanism"),
            warning: opt("warning"),
            last_end: opt("last_end"),
            battery_pct: m.get("battery").and_then(|v| v.parse().ok()),
            power_source: s("power"),
            thermal: s("thermal"),
            lid_closed: pb(m.get("lid_closed")),
            desktop_mode: pb(m.get("desktop_mode")),
            b_asserted: m.get("b_asserted") == Some("1"),
            sleep_disabled_live: pb(m.get("sd_live")),
            sleep_disabled_persisted: s("sd_persisted"),
            unexpected_sleeps: m
                .get("unexpected_sleeps")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            lid_unreliable: m.get("lid_unreliable") == Some("1"),
            cooldown_secs: m.get("cooldown").and_then(|v| v.parse().ok()),
            b_unavailable: opt("b_unavailable"),
            daemon_installed: m.get("daemon_installed") == Some("1"),
            c_lease: m.get("c_lease").and_then(|v| v.parse().ok()),
            child_pid: None,
            request: None,
            request_deadline: None,
        }
    }

    /// `3h 12m left · display may sleep` (or `Idle`).
    pub fn status_line(&self) -> String {
        if !self.active {
            return match &self.last_end {
                Some(r) => format!("Idle (last session ended: {r})"),
                None => "Idle".to_string(),
            };
        }
        let disp = awake_core::session::DisplayPolicy::parse(&self.display)
            .map(|d| d.describe())
            .unwrap_or("display may sleep");
        let mut s = match self.remaining_secs {
            Some(r) => format!("{} left · {disp}", awake_core::time::format_duration(r)),
            None => format!("{} · {disp}", self.end_desc),
        };
        match self.lid.as_str() {
            "b" => s.push_str(" · lid: B"),
            "c" => s.push_str(" · lid: C"),
            _ => {}
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let s = Snapshot {
            active: true,
            end_desc: "for 4h".into(),
            display: "may-sleep".into(),
            lid: "b".into(),
            remaining_secs: Some(11_520),
            warning: Some("battery 24 % is close".into()),
            battery_pct: Some(64),
            power_source: "battery".into(),
            thermal: "nominal".into(),
            lid_closed: Some(false),
            sleep_disabled_live: Some(false),
            sleep_disabled_persisted: "0".into(),
            b_unavailable: Some("B not validated on this macOS; use `--lid --no-sleep`".into()),
            ..Default::default()
        };
        let line = s.to_message().to_line();
        let back = Snapshot::from_message(&Message::parse(&line).unwrap());
        assert_eq!(back, s);
        assert_eq!(
            back.status_line(),
            "3h 12m left · display may sleep · lid: B"
        );
    }
}
