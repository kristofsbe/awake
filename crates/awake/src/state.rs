//! Persisted per-user state: thermal cooldown and B reliability (SPEC §6.2, §6.3).

use awake_core::cooldown::Cooldown;
use awake_core::kv;
use awake_core::types::LidReliability;
use awake_platform::{files, paths};

/// The later of the user's cooldown and the daemon's (`/Library/Application
/// Support/awake/cooldown`, world-readable): a C guard trip whose client died before the
/// revoke event still shows up in status and doctor.
pub fn load_cooldown() -> Option<Cooldown> {
    let user = files::read_small(&paths::user_cooldown())
        .ok()
        .and_then(|s| Cooldown::parse(&s));
    let daemon = files::read_small(std::path::Path::new(paths::DAEMON_COOLDOWN))
        .ok()
        .and_then(|s| Cooldown::parse(&s));
    match (user, daemon) {
        (Some(a), Some(b)) => Some(if b.until_unix > a.until_unix { b } else { a }),
        (a, b) => a.or(b),
    }
}

pub fn save_cooldown(c: &Cooldown) {
    if files::ensure_private_dir(&paths::user_support_dir()).is_ok() {
        let _ = files::write_durable(&paths::user_cooldown(), &c.format(), 0o600);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserState {
    pub lid_reliability: LidReliability,
    pub reason: String,
}

impl Default for UserState {
    fn default() -> Self {
        UserState {
            lid_reliability: LidReliability::Ok,
            reason: String::new(),
        }
    }
}

pub fn load_state() -> UserState {
    let Ok(s) = files::read_small(&paths::user_state()) else {
        return UserState::default();
    };
    let Some(kv) = s.lines().next().and_then(|l| kv::parse_line(l, Some("v1"))) else {
        return UserState::default();
    };
    UserState {
        lid_reliability: if kv::get(&kv, "lid_reliability") == Some("unreliable") {
            LidReliability::Unreliable
        } else {
            LidReliability::Ok
        },
        reason: kv::get(&kv, "reason")
            .and_then(awake_core::agent_proto::decode)
            .unwrap_or_default(),
    }
}

pub fn save_state(st: &UserState) {
    let line = format!(
        "v1 lid_reliability={} reason={}\n",
        match st.lid_reliability {
            LidReliability::Ok => "ok",
            LidReliability::Unreliable => "unreliable",
        },
        awake_core::agent_proto::encode(&st.reason)
    );
    if files::ensure_private_dir(&paths::user_support_dir()).is_ok() {
        let _ = files::write_durable(&paths::user_state(), &line, 0o600);
    }
}

pub fn mark_unreliable(reason: &str) {
    save_state(&UserState {
        lid_reliability: LidReliability::Unreliable,
        reason: reason.to_string(),
    });
}
