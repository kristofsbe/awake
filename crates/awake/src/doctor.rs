//! `awake doctor`: diagnoses mechanisms, the daemon, stuck flags and LaunchAgents, and
//! prints fix commands. It never fixes anything itself (SPEC §3.1 F10).

use crate::{agent, bowner, cclient, setup, state};
use awake_core::platform::{Platform, unix_secs};
use awake_core::types::{AssertKind, LidReliability, Thermal, Tri};
use awake_platform::{MacPlatform, paths};
use std::path::Path;

struct Report {
    problems: u32,
}

impl Report {
    fn ok(&self, what: &str, detail: &str) {
        println!("✓ {what}: {detail}");
    }
    fn warn(&mut self, what: &str, detail: &str, fix: Option<&str>) {
        println!("! {what}: {detail}");
        if let Some(f) = fix {
            println!("    fix: {f}");
        }
    }
    fn bad(&mut self, what: &str, detail: &str, fix: Option<&str>) {
        self.problems += 1;
        println!("✗ {what}: {detail}");
        if let Some(f) = fix {
            println!("    fix: {f}");
        }
    }
}

fn check_agent_plist(r: &mut Report, what: &str, plist: &Path, label: &str, required: bool) {
    if !plist.exists() {
        if required {
            r.bad(
                what,
                "not installed (lid mode B needs it)",
                Some("awake setup"),
            );
        } else {
            r.ok(what, "not installed");
        }
        return;
    }
    match setup::plist_program(plist) {
        Some(bin) if Path::new(&bin).exists() => {}
        Some(bin) => {
            r.bad(
                what,
                &format!("points at a missing binary: {bin}"),
                Some("awake setup   (re-run from the binary you want to use)"),
            );
            return;
        }
        None => r.warn(what, "could not read ProgramArguments", None),
    }
    let loaded = setup::job_loaded(&format!("{}/{label}", setup::gui_domain()));
    if loaded {
        r.ok(what, &format!("installed and loaded ({})", plist.display()));
    } else {
        r.bad(
            what,
            "installed but not loaded",
            Some(&format!(
                "launchctl bootstrap {} {}",
                setup::gui_domain(),
                plist.display()
            )),
        );
    }
}

pub fn run() -> i32 {
    let p = MacPlatform::new();
    let mut r = Report { problems: 0 };
    println!("awake {} doctor\n", env!("CARGO_PKG_VERSION"));

    // Mechanism A.
    match p.assertion_acquire(
        AssertKind::PreventUserIdleSystemSleep,
        "awake: doctor self-test",
        5,
    ) {
        Ok(id) => match p.assertion_release(id) {
            Ok(()) => r.ok("mechanism A (assertions)", "create + release works"),
            Err(e) => r.bad("mechanism A (assertions)", &e.msg, None),
        },
        Err(e) => r.bad("mechanism A (assertions)", &e.msg, None),
    }
    match p.thermal() {
        Thermal::Unknown => r.bad(
            "thermal telemetry",
            "unknown (lid modes will refuse to start)",
            None,
        ),
        t => r.ok("thermal telemetry", t.as_str()),
    }
    match p.power() {
        Ok(pi) if pi.is_valid() => r.ok("power telemetry", &pi.describe()),
        Ok(pi) => r.bad(
            "power telemetry",
            &format!("invalid: {}", pi.describe()),
            None,
        ),
        Err(e) => r.bad("power telemetry", &e.msg, None),
    }

    // Mechanism B.
    if bowner::compiled_in() {
        r.ok("mechanism B", "compiled in (B_SUPPORTED=1)");
    } else {
        r.warn(
            "mechanism B",
            "disabled in this build. For closed-lid use with awaked, try `awake --lid --no-sleep -t 1h`",
            None,
        );
    }
    check_agent_plist(
        &mut r,
        "user watchdog LaunchAgent",
        &paths::user_watchdog_plist(),
        paths::LABEL_USER_WATCHDOG,
        bowner::compiled_in(),
    );
    check_agent_plist(
        &mut r,
        "menubar login item",
        &paths::menubar_plist(),
        paths::LABEL_MENUBAR,
        false,
    );
    match bowner::marker_state() {
        None => r.ok("B owner marker", "none"),
        Some((true, m)) => r.ok(
            "B owner marker",
            &format!("held by pid {}", m.map(|m| m.pid).unwrap_or(0)),
        ),
        Some((false, _)) => r.bad(
            "B owner marker",
            "stale (owner gone); the bit may still be set",
            Some("awake watchdog   (or: awake probe clamshell --set 0)"),
        ),
    }
    let st = state::load_state();
    if st.lid_reliability == LidReliability::Unreliable {
        r.warn(
            "lid reliability",
            &format!("B was seen to fail: {}", st.reason),
            Some(&format!(
                "use `awake --lid --no-sleep -t 1h`; to reset: rm \"{}\"",
                paths::user_state().display()
            )),
        );
    }
    let wall = unix_secs(p.wall_now());
    let boot = p.boot_session_uuid().unwrap_or_default();
    if let Some(c) = state::load_cooldown().filter(|c| c.active(wall, &boot)) {
        r.warn(
            "thermal cooldown",
            &format!("lid sessions refused for {} s", c.until_unix - wall),
            None,
        );
    }

    // Agent.
    if agent::is_running() {
        r.ok("agent", "running (agent.sock answers)");
    } else {
        r.ok("agent", "not running (started on demand by `awake start`)");
    }

    // Daemon (C).
    let installed = Path::new(paths::DAEMON_PLIST).exists();
    let marker = Path::new(paths::C_MARKER).exists();
    if !installed {
        r.ok(
            "daemon (C)",
            "not installed (only needed for --lid --no-sleep)",
        );
        if Path::new(paths::DAEMON_BIN).exists() {
            r.bad(
                "daemon (C)",
                "binary present without plist (partial install)",
                Some("sudo \"$(command -v awake)\" daemon uninstall"),
            );
        }
    } else {
        for (label, what) in [
            (paths::LABEL_DAEMON, "awaked job"),
            (paths::LABEL_DAEMON_WATCHDOG, "awaked watchdog job"),
        ] {
            if setup::job_loaded(&format!("system/{label}")) {
                r.ok(what, "loaded");
            } else {
                r.bad(
                    what,
                    "not loaded (booted out, or disabled in System Settings › General › Login Items)",
                    Some("from the awake source folder: scripts/install-daemon.sh"),
                );
            }
        }
        match cclient::daemon_status() {
            Ok(kv) => {
                let g = |k: &str| {
                    kv.iter()
                        .find(|(kk, _)| kk == k)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                if g("recovering") == "1" {
                    r.bad(
                        "awaked",
                        "recovering: a disable did not verify yet; it retries every ≤60 s",
                        Some("sudo pmset -a disablesleep 0"),
                    );
                } else {
                    r.ok(
                        "awaked",
                        &format!(
                            "reachable · lease {} · last revoke {}",
                            g("lease"),
                            g("last_revoke")
                        ),
                    );
                }
            }
            Err(e) => r.bad(
                "awaked",
                &format!("unreachable: {e}"),
                Some("sudo launchctl kickstart -k system/local.awake.awaked"),
            ),
        }
    }

    // SleepDisabled.
    let live = p.sleep_disabled_live().ok();
    let persisted = p.sleep_disabled_persisted().unwrap_or(Tri::Unknown);
    let values = format!(
        "live {}, persisted {}",
        live.map_or("?", |v| if v { "1" } else { "0" }),
        persisted.as_str()
    );
    match (live, persisted, marker) {
        (Some(false), Tri::No, false) => r.ok("SleepDisabled", "0 (persisted 0)"),
        (_, _, true) => r.warn(
            "SleepDisabled",
            &format!("C marker present ({values}), awaked owns it"),
            Some("if no C session should be active: sudo launchctl kickstart -k system/local.awake.awaked"),
        ),
        (Some(true), _, false) | (_, Tri::Yes, false) => r.bad(
            "SleepDisabled",
            &format!("set without an awake marker ({values})"),
            Some("check which app or administrator set it before changing it"),
        ),
        _ => r.warn("SleepDisabled", &format!("could not verify sleep state ({values})"), None),
    }

    println!();
    if r.problems == 0 {
        println!("No problems found.");
        0
    } else {
        println!("{} problem(s) found.", r.problems);
        1
    }
}
