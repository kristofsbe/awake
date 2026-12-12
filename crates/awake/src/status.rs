//! `awake status`: the agent's session plus the real system state (SPEC §3.1 F11). The
//! system state is always read directly, never taken from intent.

use crate::{agent, bowner, cclient, state};
use awake_core::platform::{Platform, unix_secs};
use awake_core::pmset;
use awake_core::time::format_duration;
use awake_core::types::LidReliability;
use awake_platform::{MacPlatform, exec, localtime, paths};

fn yn(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "yes",
        Some(false) => "no",
        None => "n/a",
    }
}

pub fn run() -> i32 {
    let p = MacPlatform::new();
    // Session.
    match agent::status() {
        Some(s) if s.active => {
            let mut line = format!(
                "active — {} · {}",
                s.end_desc,
                awake_core::session::DisplayPolicy::parse(&s.display)
                    .map(|d| d.describe())
                    .unwrap_or("")
            );
            if let Some(r) = s.remaining_secs {
                line.push_str(&format!(" · {} left", format_duration(r)));
            }
            if let Some(w) = s.end_wall {
                line.push_str(&format!(" (ends {})", localtime::hm_string(w as i64)));
            }
            println!("Session:              {line}");
            println!("Mechanism:            {}", s.mechanism);
            if let Some(w) = &s.warning {
                println!("Warning:              {w}");
            }
            println!("Unexpected sleeps:    {}", s.unexpected_sleeps);
        }
        Some(s) => {
            println!(
                "Session:              none (agent idle{})",
                s.last_end
                    .map(|r| format!("; last ended: {r}"))
                    .unwrap_or_default()
            );
        }
        None => println!(
            "Session:              none (no agent running; foreground `awake run` sessions are not listed)"
        ),
    }

    // Real state.
    match p.power() {
        Ok(pi) => println!(
            "Power:                {}{}",
            pi.describe(),
            if pi.is_valid() {
                ""
            } else {
                " (telemetry invalid)"
            }
        ),
        Err(e) => println!("Power:                unknown ({e})"),
    }
    println!("Thermal:              {}", p.thermal());
    println!(
        "Lid closed:           {} · desktop mode: {}",
        yn(p.lid_closed()),
        yn(p.desktop_mode())
    );
    match exec::pmset(&["-g", "assertions"], true) {
        Ok(out) => {
            let sum = pmset::parse_assertion_summary(&out.stdout);
            let get = |k: &str| {
                sum.iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| *v)
                    .unwrap_or(0)
            };
            let ours = pmset::assertions_named(&out.stdout, "awake:").len();
            println!(
                "Assertions:           PreventUserIdleSystemSleep={} PreventUserIdleDisplaySleep={} (awake-owned: {ours})",
                get("PreventUserIdleSystemSleep"),
                get("PreventUserIdleDisplaySleep")
            );
        }
        Err(e) => println!("Assertions:           unknown ({e})"),
    }
    let b = match bowner::marker_state() {
        Some((true, Some(m))) => format!("yes (pid {})", m.pid),
        Some((true, None)) => "yes".to_string(),
        Some((false, _)) => "no (stale marker; the watchdog will remove it)".to_string(),
        None => "no".to_string(),
    };
    println!("B asserted by awake:  {b}");
    let live = p
        .sleep_disabled_live()
        .map(|v| if v { "1" } else { "0" })
        .unwrap_or("?");
    let persisted = p
        .sleep_disabled_persisted()
        .map(|t| t.as_str())
        .unwrap_or("?");
    println!("SleepDisabled:        {live} (persisted {persisted})");

    // Daemon.
    let installed = std::path::Path::new(paths::DAEMON_PLIST).exists();
    if !installed {
        println!("Daemon (C):           not installed");
    } else {
        match cclient::daemon_status() {
            Ok(kv) => {
                let g = |k: &str| {
                    kv.iter()
                        .find(|(kk, _)| kk == k)
                        .map(|(_, v)| v.as_str())
                        .unwrap_or("?")
                };
                println!(
                    "Daemon (C):           running · lease {} · remaining {} · recovering {} · last revoke {}",
                    g("lease"),
                    g("remaining"),
                    g("recovering"),
                    g("last_revoke")
                );
            }
            Err(e) => println!("Daemon (C):           installed but unreachable ({e})"),
        }
    }

    // Policy state.
    let wall = unix_secs(p.wall_now());
    let boot = p.boot_session_uuid().unwrap_or_default();
    match state::load_cooldown().filter(|c| c.active(wall, &boot)) {
        Some(c) => println!(
            "Cooldown:             lid sessions refused for {} more",
            format_duration(c.until_unix - wall)
        ),
        None => println!("Cooldown:             none"),
    }
    let st = state::load_state();
    let b_reason = bowner::unavailable_reason().map(|(_, m)| m);
    if st.lid_reliability == LidReliability::Unreliable || b_reason.is_some() {
        println!(
            "Lid mode:             Lid mode unreliable. Use `awake --lid --no-sleep -t 1h` (needs awaked)."
        );
        if let Some(r) = b_reason {
            println!("                      reason: {r}");
        }
        if st.lid_reliability == LidReliability::Unreliable {
            println!("                      reason: {}", st.reason);
        }
    } else {
        println!("Lid mode:             B available");
    }
    0
}
