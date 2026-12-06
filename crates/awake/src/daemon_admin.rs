//! `sudo awake daemon install [--uid N] | uninstall | status` (SPEC §8.1).

use crate::cclient;
use crate::cli::DaemonCmd;
use awake_core::conf::DaemonConf;
use awake_platform::{exec, files, paths};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const AWAKED_PLIST: &str = include_str!("../../../launchd/local.awake.awaked.plist");
pub const AWAKED_WATCHDOG_PLIST: &str =
    include_str!("../../../launchd/local.awake.awaked-watchdog.plist");

fn is_root() -> bool {
    // SAFETY: geteuid never fails.
    unsafe { libc::geteuid() == 0 }
}

fn chown_root(path: &Path) -> std::io::Result<()> {
    std::os::unix::fs::chown(path, Some(0), Some(0))
}

/// `install -d -o root -g wheel -m 0755`.
fn install_dir(path: &Path) -> Result<(), String> {
    if !path.exists() {
        std::fs::create_dir_all(path).map_err(|e| format!("mkdir {}: {e}", path.display()))?;
        chown_root(path).map_err(|e| format!("chown {}: {e}", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Copies to a temp file in the destination directory, sets owner and mode, renames.
fn install_file(src_bytes: &[u8], dest: &Path, mode: u32) -> Result<(), String> {
    let tmp = dest.with_extension("tmp-install");
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(&tmp, src_bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    chown_root(&tmp).map_err(|e| format!("chown {}: {e}", tmp.display()))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))
        .map_err(|e| format!("chmod: {e}"))?;
    std::fs::rename(&tmp, dest).map_err(|e| format!("rename to {}: {e}", dest.display()))?;
    Ok(())
}

/// `Some(true)` loaded, `Some(false)` definitely not loaded (`launchctl print` exits
/// 113), `None` unknown (launchctl failed): callers treat unknown as loaded.
fn job_state(label: &str) -> Option<bool> {
    match exec::launchctl(&["print", &format!("system/{label}")]) {
        Ok(o) if o.success() => Some(true),
        Ok(o) if o.exit_code() == Some(113) => Some(false),
        _ => None,
    }
}

fn job_loaded(label: &str) -> bool {
    job_state(label) == Some(true)
}

/// Boots the job out and waits until launchd says it is gone. Errors if it is still
/// loaded (or its state is unknown) after 15 s: the caller must not touch the daemon's
/// files or `SleepDisabled` while it may still be running.
fn bootout_and_wait(label: &str) -> Result<(), String> {
    if job_state(label) == Some(false) {
        return Ok(());
    }
    let _ = exec::launchctl(&["bootout", &format!("system/{label}")]);
    let start = Instant::now();
    loop {
        match job_state(label) {
            Some(false) => return Ok(()),
            _ if start.elapsed() >= Duration::from_secs(15) => {
                return Err(format!(
                    "system/{label} is still loaded (or launchctl fails) 15 s after bootout; stopping here"
                ));
            }
            _ => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// Stops the watchdog, then the daemon. If the daemon cannot be stopped, the watchdog is
/// loaded again before returning the error: a live daemon must never be left without it.
fn stop_both() -> Result<(), String> {
    bootout_and_wait(paths::LABEL_DAEMON_WATCHDOG)?;
    if let Err(e) = bootout_and_wait(paths::LABEL_DAEMON) {
        if Path::new(paths::DAEMON_WATCHDOG_PLIST).exists() {
            let _ = exec::launchctl(&["bootstrap", "system", paths::DAEMON_WATCHDOG_PLIST]);
        }
        return Err(e);
    }
    Ok(())
}

fn run_recover(bin: &Path) -> Result<(), String> {
    let c = std::ffi::CString::new(bin.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
    let r = match exec::run_bounded(&c, &["--recover"], true, Duration::from_secs(40)) {
        Ok(out) if out.success() => return Ok(()),
        Ok(out) => format!("{} --recover exited {:?}", bin.display(), out.exit_code()),
        Err(e) => format!("{} --recover: {e}", bin.display()),
    };
    // Both jobs are stopped at this point: put the watchdog back (its fallback keeps
    // retrying the disable every 30 s while the daemon is not loaded) and tell the user.
    if Path::new(paths::DAEMON_WATCHDOG_PLIST).exists() {
        let _ = exec::launchctl(&["bootstrap", "system", paths::DAEMON_WATCHDOG_PLIST]);
    }
    let live = awake_platform::iokit::root_bool("SleepDisabled")
        .map_or("unknown", |b| if b { "1" } else { "0" });
    Err(format!(
        "{r}; SleepDisabled is {live} and the C marker is kept. Clear it by hand: sudo pmset -a disablesleep 0 (then rm \"{}\")",
        paths::C_MARKER
    ))
}

fn awaked_beside_me() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let bin = me.with_file_name("awaked");
    if bin.exists() {
        Ok(bin)
    } else {
        Err(format!(
            "awaked not found next to {} (build it: cargo build --release)",
            me.display()
        ))
    }
}

fn install(uid: Option<u32>) -> Result<(), String> {
    let uid = match uid {
        Some(u) => u,
        None => std::env::var("SUDO_UID")
            .ok()
            .and_then(|v| v.parse().ok())
            .ok_or("cannot determine the user: pass --uid N or run via sudo")?,
    };
    if uid == 0 {
        return Err("refusing allowed_uid = 0; pass --uid of the user who will run awake".into());
    }
    let src = awaked_beside_me()?;
    let bytes = std::fs::read(&src).map_err(|e| format!("read {}: {e}", src.display()))?;

    // 2. Directories.
    for d in [
        "/Library/PrivilegedHelperTools",
        paths::DAEMON_SUPPORT_DIR,
        paths::DAEMON_LOG_DIR,
        paths::DAEMON_RUN_DIR,
    ] {
        install_dir(Path::new(d))?;
    }
    // 3. Ancestors.
    // The socket itself is the daemon's (owned by allowed_uid, 0600): check its directory.
    for p in [
        paths::DAEMON_BIN,
        paths::DAEMON_PLIST,
        paths::DAEMON_WATCHDOG_PLIST,
        paths::DAEMON_CONF,
        paths::DAEMON_RUN_DIR,
    ] {
        files::verify_root_ancestors(Path::new(p))?;
    }
    // 4. Existing install: bootout, then recovery with the new binary.
    let had =
        Path::new(paths::DAEMON_PLIST).exists() || job_state(paths::LABEL_DAEMON) != Some(false);
    if had {
        println!("… existing install found: stopping it");
    }
    // Always: a watchdog-only leftover, or a job whose state launchctl cannot report,
    // must be stopped too (stop_both returns at once for jobs that are not loaded).
    stop_both()?;
    if Path::new(paths::C_MARKER).exists() {
        println!("… C marker present: running the recovery path");
        run_recover(&src)?;
    }
    // 5. Files.
    install_file(&bytes, Path::new(paths::DAEMON_BIN), 0o755)?;
    let cs = exec::run_bounded(
        exec::CODESIGN,
        &["-s", "-", "-f", paths::DAEMON_BIN],
        true,
        Duration::from_secs(60),
    )
    .map_err(|e| format!("codesign: {e}"))?;
    if !cs.success() {
        return Err(format!("codesign -s - -f failed ({:?})", cs.exit_code()));
    }
    install_file(
        AWAKED_PLIST.as_bytes(),
        Path::new(paths::DAEMON_PLIST),
        0o644,
    )?;
    install_file(
        AWAKED_WATCHDOG_PLIST.as_bytes(),
        Path::new(paths::DAEMON_WATCHDOG_PLIST),
        0o644,
    )?;
    let conf = match std::fs::read_to_string(paths::DAEMON_CONF) {
        Ok(text) => {
            let mut c = DaemonConf::parse(&text)
                .map_err(|e| format!("{}: {e} (fix or delete it)", paths::DAEMON_CONF))?;
            if c.allowed_uid != uid {
                println!("… updating allowed_uid {} → {uid}", c.allowed_uid);
                c.allowed_uid = uid;
                Some(c)
            } else {
                None
            }
        }
        Err(_) => Some(DaemonConf::with_uid(uid)),
    };
    if let Some(c) = conf {
        install_file(c.format().as_bytes(), Path::new(paths::DAEMON_CONF), 0o644)?;
    }
    // The watchdog first: the daemon must never serve grants without it. If the daemon
    // then fails to load, the watchdog alone is harmless (it only acts on a marker).
    for (plist, label) in [
        (paths::DAEMON_WATCHDOG_PLIST, paths::LABEL_DAEMON_WATCHDOG),
        (paths::DAEMON_PLIST, paths::LABEL_DAEMON),
    ] {
        let ok = match exec::launchctl(&["bootstrap", "system", plist]) {
            Ok(out) if out.success() => Ok(()),
            Ok(out) => Err(format!(
                "launchctl bootstrap system {plist} failed ({:?}) {}",
                out.exit_code(),
                out.stdout.trim()
            )),
            Err(e) => Err(format!("launchctl bootstrap system {plist}: {e}")),
        };
        if let Err(e) = ok {
            if label == paths::LABEL_DAEMON {
                // Leave nothing half-loaded.
                let _ = bootout_and_wait(paths::LABEL_DAEMON_WATCHDOG);
            }
            return Err(e);
        }
    }
    // Wait for the socket.
    let start = Instant::now();
    while !Path::new(paths::DAEMON_SOCK).exists() && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("✓ awaked installed (allowed_uid = {uid}) and loaded");
    match cclient::daemon_status() {
        Ok(kv) => println!(
            "✓ awaked answers: {}",
            kv.iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        Err(e) => println!("! awaked does not answer yet: {e}"),
    }
    println!("Next: run `awake doctor` as your user.");
    Ok(())
}

fn uninstall() -> Result<(), String> {
    stop_both()?;
    if Path::new(paths::C_MARKER).exists() {
        println!("… C marker present: running the disable path");
        let bin = if Path::new(paths::DAEMON_BIN).exists() {
            PathBuf::from(paths::DAEMON_BIN)
        } else {
            awaked_beside_me()?
        };
        run_recover(&bin)?;
    } else if awake_platform::iokit::root_bool("SleepDisabled") == Some(true) {
        println!(
            "! SleepDisabled is 1 but awake did not set it (no marker); leaving it. To clear: sudo pmset -a disablesleep 0"
        );
    }
    for f in [
        paths::DAEMON_PLIST,
        paths::DAEMON_WATCHDOG_PLIST,
        paths::DAEMON_BIN,
    ] {
        match std::fs::remove_file(f) {
            Ok(()) => println!("✓ removed {f}"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("remove {f}: {e}")),
        }
    }
    for d in [
        paths::DAEMON_SUPPORT_DIR,
        paths::DAEMON_LOG_DIR,
        paths::DAEMON_RUN_DIR,
    ] {
        match std::fs::remove_dir_all(d) {
            Ok(()) => println!("✓ removed {d}"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("remove {d}: {e}")),
        }
    }
    println!("✓ awaked uninstalled");
    Ok(())
}

fn status() -> i32 {
    println!(
        "installed:      {}",
        Path::new(paths::DAEMON_PLIST).exists()
    );
    println!(
        "awaked job:     {}",
        if job_loaded(paths::LABEL_DAEMON) {
            "loaded"
        } else {
            "not loaded"
        }
    );
    println!(
        "watchdog job:   {}",
        if job_loaded(paths::LABEL_DAEMON_WATCHDOG) {
            "loaded"
        } else {
            "not loaded"
        }
    );
    println!(
        "C marker:       {}",
        if Path::new(paths::C_MARKER).exists() {
            "present"
        } else {
            "absent"
        }
    );
    match cclient::daemon_status() {
        Ok(kv) => {
            for (k, v) in kv {
                println!("{k:<15} {v}");
            }
            0
        }
        Err(e) => {
            println!("status:         {e}");
            4
        }
    }
}

pub fn run(cmd: DaemonCmd) -> i32 {
    match cmd {
        DaemonCmd::Status => status(),
        DaemonCmd::Install { .. } | DaemonCmd::Uninstall if !is_root() => {
            eprintln!(
                "awake: this needs root: sudo awake daemon {}",
                if matches!(cmd, DaemonCmd::Uninstall) {
                    "uninstall"
                } else {
                    "install"
                }
            );
            1
        }
        DaemonCmd::Install { uid } => match install(uid) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("awake: install failed: {e}");
                1
            }
        },
        DaemonCmd::Uninstall => match uninstall() {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("awake: uninstall failed: {e}");
                1
            }
        },
    }
}
