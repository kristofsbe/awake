//! The real [`WriterIo`]: `pmset` children via bounded non-blocking spawn, the durable
//! `c-active` marker, IORegistry reads.

use crate::dpaths;
use awake_core::cmarker::CMarker;
use awake_core::platform::Platform;
use awake_core::writer::{ChildOutcome, PmsetCmd, WriterIo};
use awake_core::{Error, MonoNs, Result};
use awake_platform::{MacPlatform, clock, exec, files, log};
use std::collections::HashMap;
use std::path::Path;

pub struct RealIo {
    pub p: MacPlatform,
    children: HashMap<u32, exec::Child>,
    next: u32,
}

impl RealIo {
    pub fn new() -> Self {
        RealIo {
            p: MacPlatform::new(),
            children: HashMap::new(),
            next: 1,
        }
    }
}

pub fn pmset_args(cmd: PmsetCmd) -> (&'static [&'static str], bool) {
    match cmd {
        PmsetCmd::DisableSleep(true) => (&["-a", "disablesleep", "1"], false),
        PmsetCmd::DisableSleep(false) => (&["-a", "disablesleep", "0"], false),
        PmsetCmd::Get => (&["-g"], true),
        PmsetCmd::SleepNow => (&["sleepnow"], false),
    }
}

/// The pmset binary. Debug builds with `AWAKED_DEV_PREFIX` may point `AWAKED_DEV_PMSET`
/// at a fake script; release builds always use `/usr/bin/pmset`.
fn pmset_path() -> std::ffi::CString {
    #[cfg(debug_assertions)]
    if dpaths::dev()
        && let Ok(fake) = std::env::var("AWAKED_DEV_PMSET")
        && let Ok(c) = std::ffi::CString::new(fake)
    {
        return c;
    }
    exec::PMSET.to_owned()
}

pub fn pmset_path_pub() -> std::ffi::CString {
    pmset_path()
}

/// Live `SleepDisabled`. Debug dev mode with a fake pmset reads `<prefix>/sleepdisabled`.
pub fn live_sleep_disabled(p: &MacPlatform) -> Result<bool> {
    #[cfg(debug_assertions)]
    if dpaths::dev() && std::env::var("AWAKED_DEV_PMSET").is_ok() {
        let f = format!("{}/sleepdisabled", dpaths::prefix());
        return Ok(std::fs::read_to_string(f)
            .map(|s| s.trim() == "1")
            .unwrap_or(false));
    }
    p.sleep_disabled_live()
}

impl WriterIo for RealIo {
    type Child = u32;

    fn now(&self) -> MonoNs {
        clock::mono_now()
    }
    fn sleep_disabled_live(&mut self) -> Result<bool> {
        live_sleep_disabled(&self.p)
    }
    fn write_marker(&mut self, m: &CMarker) -> Result<()> {
        files::write_durable(Path::new(&dpaths::marker()), &m.format(), 0o600)
            .map_err(|e| Error::internal(e.to_string()))
    }
    fn remove_marker(&mut self) -> Result<()> {
        files::remove_durable(Path::new(&dpaths::marker()))
            .map_err(|e| Error::internal(e.to_string()))
    }
    fn spawn(&mut self, cmd: PmsetCmd) -> Result<u32> {
        let (args, capture) = pmset_args(cmd);
        let child = exec::spawn(&pmset_path(), args, capture)
            .map_err(|e| Error::internal(format!("spawn pmset: {e}")))?;
        log::info(
            "pmset_spawn",
            &format!("args={} pid={}", log::field(&args.join(" ")), child.pid()),
        );
        let id = self.next;
        self.next += 1;
        self.children.insert(id, child);
        Ok(id)
    }
    fn poll_child(&mut self, c: u32) -> Option<ChildOutcome> {
        let child = self.children.get_mut(&c)?;
        match child.try_wait() {
            Ok(Some(_)) => {
                let out = child.output()?;
                self.children.remove(&c);
                Some(ChildOutcome {
                    success: out.success(),
                    stdout: out.stdout,
                })
            }
            Ok(None) => None,
            Err(e) => {
                log::error("pmset_wait", &log::field(&e.to_string()));
                self.children.remove(&c);
                Some(ChildOutcome {
                    success: false,
                    stdout: String::new(),
                })
            }
        }
    }
    fn kill_child(&mut self, c: u32) {
        if let Some(mut child) = self.children.remove(&c) {
            log::warn("pmset_kill", &format!("pid={}", child.pid()));
            child.kill();
        }
    }
    fn lid_should_sleep(&mut self) -> bool {
        self.p.lid_closed() == Some(true) && self.p.desktop_mode() != Some(true)
    }
    fn log(&mut self, level: &str, msg: &str) {
        log::log(level, "writer", &format!("msg={}", log::field(msg)));
    }
}

/// Takes the single-instance lock without blocking. `Ok(None)`: another `awaked`
/// (daemon or synchronous disable) holds it.
pub fn try_instance_lock() -> std::io::Result<Option<std::fs::File>> {
    files::ensure_dir_mode(Path::new(&dpaths::run_dir()), 0o755)?;
    let f = files::open_nofollow(
        Path::new(&dpaths::instance_lock()),
        true,
        true,
        false,
        0o600,
    )?;
    Ok(if files::try_lock_exclusive(&f)? {
        Some(f)
    } else {
        None
    })
}

/// Blocking disable path for `--watchdog` (daemon not loaded) and `--recover`. Never
/// used while the daemon job is loaded (single writer); refuses if another instance
/// holds the lock.
pub fn sync_disable() -> Result<()> {
    match try_instance_lock() {
        Ok(Some(_lock)) => sync_disable_locked(),
        Ok(None) => Err(Error::internal(
            "another awaked instance is running; not writing SleepDisabled",
        )),
        // An unusable lock file must never block clearing SleepDisabled.
        Err(e) => {
            log::error(
                "instance_lock_unusable",
                &format!(
                    "err={} action=continue_unlocked",
                    log::field(&e.to_string())
                ),
            );
            sync_disable_locked()
        }
    }
}

/// [`sync_disable`] for a caller that already holds the instance lock.
pub fn sync_disable_locked() -> Result<()> {
    let p = MacPlatform::new();
    let pm = pmset_path();
    let run =
        |args: &[&str], capture: bool| exec::run_bounded(&pm, args, capture, exec::DEFAULT_TIMEOUT);
    for attempt in 1..=3 {
        if let Err(e) = run(&["-a", "disablesleep", "0"], false) {
            log::error(
                "sync_disable",
                &format!("attempt={attempt} spawn={}", log::field(&e.to_string())),
            );
        }
        let start = std::time::Instant::now();
        while live_sleep_disabled(&p).unwrap_or(true)
            && start.elapsed() < std::time::Duration::from_secs(2)
        {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let live = live_sleep_disabled(&p).unwrap_or(true);
        let persisted = match run(&["-g"], true) {
            Ok(o) if o.success() => awake_core::pmset::parse_sleep_disabled(&o.stdout),
            _ => awake_core::types::Tri::Unknown,
        };
        if !live && persisted == awake_core::types::Tri::No {
            files::remove_durable(Path::new(&dpaths::marker()))
                .map_err(|e| Error::internal(e.to_string()))?;
            log::info("sync_disable_done", &format!("attempt={attempt}"));
            // The owner is gone: clearing SleepDisabled does not re-evaluate clamshell
            // sleep, so ask for it with the lid closed.
            for n in 1..=3 {
                if p.lid_closed() != Some(true) || p.desktop_mode() == Some(true) {
                    break;
                }
                log::info(
                    "sync_disable_sleepnow",
                    &format!("reason=lid_closed attempt={n}"),
                );
                if run(&["sleepnow"], false).is_ok_and(|o| o.success()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            return Ok(());
        }
        log::error(
            "sync_disable",
            &format!(
                "attempt={attempt} live={live} persisted={}",
                persisted.as_str()
            ),
        );
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    Err(Error::internal(
        "SleepDisabled could not be cleared and verified",
    ))
}
