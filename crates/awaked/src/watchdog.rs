//! `awaked --watchdog` (root LaunchDaemon, every 30 s, SPEC §8.4). Does nothing unless
//! `c-active` exists. If the daemon answers, done. If it is loaded but hung, kickstart it
//! (launchd kills its process group; the fresh instance recovers). Only if the job is not
//! loaded at all does the watchdog run the disable path itself.

use crate::dpaths;
use crate::realio;
use awake_platform::{exec, log, paths};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

fn daemon_answers() -> bool {
    let start = Instant::now();
    let Ok(mut s) = UnixStream::connect(dpaths::sock()) else {
        return false;
    };
    let left = Duration::from_secs(3).saturating_sub(start.elapsed());
    let _ = s.set_read_timeout(Some(left.max(Duration::from_millis(100))));
    let _ = s.set_write_timeout(Some(left.max(Duration::from_millis(100))));
    if s.write_all(b"HELLO 1\nSTATUS\n").is_err() {
        return false;
    }
    let mut r = BufReader::new(s);
    let mut ok = 0;
    for _ in 0..2 {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 || start.elapsed() > Duration::from_secs(3) {
            return false;
        }
        if line.starts_with("OK") {
            ok += 1;
        } else if !line.starts_with("EVENT") {
            return false;
        }
    }
    ok == 2
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Loaded,
    NotLoaded,
    /// `launchctl` failed or timed out: treat as possibly loaded (never write).
    Unknown,
}

/// `launchctl print` exits 113 ("Could not find service") only when the job is
/// definitely not loaded.
pub fn job_state() -> Job {
    match exec::launchctl(&["print", &format!("system/{}", paths::LABEL_DAEMON)]) {
        Ok(o) if o.success() => Job::Loaded,
        Ok(o) if o.exit_code() == Some(113) => Job::NotLoaded,
        _ => Job::Unknown,
    }
}

pub fn run() -> i32 {
    if !Path::new(&dpaths::marker()).exists() {
        return 0;
    }
    if daemon_answers() {
        return 0;
    }
    // At boot both jobs start together: give a daemon that is still starting (and
    // running recovery) one more chance before killing it.
    std::thread::sleep(Duration::from_secs(5));
    if daemon_answers() {
        return 0;
    }
    let job = job_state();
    if job != Job::NotLoaded {
        log::warn(
            "watchdog_kickstart",
            &format!("reason=no_status_reply job={job:?}"),
        );
        match exec::launchctl(&[
            "kickstart",
            "-k",
            &format!("system/{}", paths::LABEL_DAEMON),
        ]) {
            Ok(o) if o.success() => 0,
            Ok(o) => {
                log::error(
                    "watchdog_kickstart_failed",
                    &format!("code={:?}", o.exit_code()),
                );
                1
            }
            Err(e) => {
                log::error("watchdog_kickstart_failed", &log::field(&e.to_string()));
                1
            }
        }
    } else {
        log::warn("watchdog_disable", "reason=daemon_not_loaded");
        match realio::sync_disable() {
            Ok(()) => 0,
            Err(e) => {
                log::error("watchdog_disable_failed", &log::field(&e.msg));
                1
            }
        }
    }
}

/// `awaked --recover`: the installer's recovery path after bootout. Refuses while the
/// daemon job is loaded (single writer).
pub fn recover() -> i32 {
    if !Path::new(&dpaths::marker()).exists() {
        return 0;
    }
    if job_state() != Job::NotLoaded {
        eprintln!(
            "awaked: refusing --recover while system/{} is loaded (or its state is unknown)",
            paths::LABEL_DAEMON
        );
        return 1;
    }
    match realio::sync_disable() {
        Ok(()) => {
            eprintln!("awaked: SleepDisabled cleared and verified; marker removed");
            0
        }
        Err(e) => {
            eprintln!("awaked: {e}; manual fix: sudo pmset -a disablesleep 0");
            1
        }
    }
}
