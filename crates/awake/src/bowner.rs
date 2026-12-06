//! Mechanism B ownership (SPEC §7.1): one owner system-wide via `flock` on
//! `~/Library/Application Support/awake/b-owner`, a heartbeat rewritten in place, and the
//! orphan recovery run by `awake watchdog` and at every `awake` start.

use awake_core::bmarker::{BMarker, OrphanAction, orphan_decision};
use awake_core::platform::Platform;
use awake_core::{Error, MonoNs, Result};
use awake_platform::{clock, files, log, paths};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, MetadataExt};

pub struct BOwner {
    file: File,
    marker: BMarker,
    last_heartbeat: MonoNs,
}

/// Was this binary built with B validated (P0 `B_SUPPORTED=1`) or forced for a test build?
pub fn compiled_in() -> bool {
    cfg!(b_supported)
}

/// Is the user watchdog LaunchAgent loaded (`gui/<uid>/local.awake.watchdog`)?
pub fn user_watchdog_loaded() -> bool {
    // SAFETY: getuid never fails.
    let uid = unsafe { libc::getuid() };
    awake_platform::exec::launchctl(&[
        "print",
        &format!("gui/{uid}/{}", paths::LABEL_USER_WATCHDOG),
    ])
    .map(|o| o.success())
    .unwrap_or(false)
}

/// Why B cannot be used right now, if it cannot.
pub fn unavailable_reason() -> Option<(i32, String)> {
    if !compiled_in() {
        return Some((
            2,
            "B not validated on this macOS; use `--lid --no-sleep`".to_string(),
        ));
    }
    if !user_watchdog_loaded() {
        return Some((
            2,
            "the user watchdog LaunchAgent is not loaded; run `awake setup` first".to_string(),
        ));
    }
    None
}

fn same_inode(f: &File, path: &std::path::Path) -> bool {
    match (f.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(a), Ok(b)) => a.ino() == b.ino() && a.dev() == b.dev(),
        _ => false,
    }
}

impl BOwner {
    /// Arm steps 2–4 (step 1, acquiring A, is the engine's). On any failure everything
    /// done here is rolled back.
    pub fn arm(p: &dyn Platform) -> Result<BOwner> {
        let dir = paths::user_support_dir();
        files::ensure_private_dir(&dir)
            .map_err(|e| Error::internal(format!("{}: {e}", dir.display())))?;
        let path = paths::b_owner_marker();
        let mut file = None;
        // `awake watchdog`, status and doctor take the lock for a few milliseconds when
        // there is no owner: only a lock held for ~500 ms means a real owner.
        let mut busy_tries = 0;
        let mut inode_tries = 0;
        while inode_tries < 3 {
            let f = files::open_nofollow(&path, true, true, false, 0o600)
                .map_err(|e| Error::internal(format!("{}: {e}", path.display())))?;
            if !files::try_lock_exclusive(&f)? {
                busy_tries += 1;
                if busy_tries >= 25 {
                    return Err(Error::busy("another process owns lid mode B (exit 5)"));
                }
                drop(f);
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            // The watchdog may have unlinked a stale marker between our open and lock.
            if same_inode(&f, &path) {
                file = Some(f);
                break;
            }
            inode_tries += 1;
        }
        let mut file = file.ok_or_else(|| Error::internal("b-owner marker kept changing"))?;
        let now = p.mono_now();
        // The heartbeat is on the uptime clock (stops during sleep): after a long system
        // sleep the owner has not had a chance to beat, and must not look hung. ADR-0008.
        let hb = p.uptime_now();
        let marker = BMarker {
            pid: std::process::id() as i32,
            boot: p.boot_session_uuid().unwrap_or_else(|_| "unknown".into()),
            started: now,
            heartbeat: hb,
            generation: clock::random_u64(),
        };
        let write = |f: &mut File| -> std::io::Result<()> {
            f.set_len(0)?;
            f.seek(SeekFrom::Start(0))?;
            f.write_all(marker.format().as_bytes())?;
            f.sync_all()
        };
        if let Err(e) = write(&mut file) {
            let _ = std::fs::remove_file(&path);
            return Err(Error::internal(format!("writing b-owner marker: {e}")));
        }
        if let Err(e) = p.clamshell_bit_set(true) {
            let _ = file.set_len(0);
            let _ = std::fs::remove_file(&path);
            files::unlock(&file);
            return Err(e);
        }
        log::info("b_armed", &format!("generation={}", marker.generation));
        if let Some(c) = awake_platform::iokit::root_bool("AppleClamshellCausesSleep") {
            log::info("b_diag", &format!("AppleClamshellCausesSleep={c}"));
        }
        Ok(BOwner {
            file,
            marker,
            last_heartbeat: hb,
        })
    }

    /// Every tick: re-assert unconditionally (idempotent).
    pub fn reassert(&self, p: &dyn Platform) -> Result<()> {
        p.clamshell_bit_set(true)
    }

    /// Every 5 s: rewrite the heartbeat in place (same length). `now` is
    /// `Platform::uptime_now()`.
    pub fn heartbeat(&mut self, now: MonoNs) {
        if now.since(self.last_heartbeat) < 5 * awake_core::time::NS_PER_SEC {
            return;
        }
        self.marker.heartbeat = now;
        self.last_heartbeat = now;
        let _ = self.file.write_at(self.marker.format().as_bytes(), 0);
    }

    /// Release steps 1–2 (clear the bit, remove the marker, unlock). The engine then
    /// releases A and runs the sleep-now check.
    pub fn release(self, p: &dyn Platform) {
        if let Err(e) = p.clamshell_bit_set(false) {
            // Keep the marker: once our lock is gone the watchdog sees an ownerless marker
            // from this boot and retries the clear (ClearAndUnlink).
            log::error(
                "b_clear_failed",
                &format!("{} marker=kept", log::field(&e.msg)),
            );
            files::unlock(&self.file);
            return;
        }
        let path = paths::b_owner_marker();
        let _ = self.file.set_len(0);
        if same_inode(&self.file, &path) {
            let _ = std::fs::remove_file(&path);
        }
        files::unlock(&self.file);
        log::info(
            "b_released",
            &format!("generation={}", self.marker.generation),
        );
    }
}

/// Orphan recovery (watchdog every 10 s, and at the start of every `awake` process).
pub fn recover_orphans(p: &dyn Platform) -> OrphanAction {
    let path = paths::b_owner_marker();
    let mut f = match files::open_nofollow(&path, true, false, false, 0) {
        Ok(f) => f,
        Err(_) => return OrphanAction::Nothing,
    };
    let lock_free = files::try_lock_exclusive(&f).unwrap_or(false);
    // The marker we locked may have been unlinked and replaced by a new owner's marker
    // between our open and lock: never act on a path that is no longer our inode.
    if lock_free && !same_inode(&f, &path) {
        files::unlock(&f);
        return OrphanAction::Nothing;
    }
    let mut content = String::new();
    let _ = f.read_to_string(&mut content);
    let marker = BMarker::parse(&content);
    let boot = p.boot_session_uuid().unwrap_or_default();
    let action = orphan_decision(true, lock_free, marker.as_ref(), &boot, p.uptime_now());
    match action {
        OrphanAction::Nothing => {}
        OrphanAction::ClearAndUnlink => {
            let r = p.clamshell_bit_set(false);
            // Keep the marker if the clear failed, so the next run retries it.
            if r.is_ok() {
                let _ = std::fs::remove_file(&path);
            }
            log::warn(
                "b_orphan_cleared",
                &format!(
                    "pid={} ok={}",
                    marker.as_ref().map(|m| m.pid).unwrap_or(0),
                    r.is_ok()
                ),
            );
        }
        OrphanAction::UnlinkOnly => {
            let _ = std::fs::remove_file(&path);
            log::info("b_orphan_marker_removed", "reason=other_boot_or_unreadable");
        }
        OrphanAction::ClearHung => {
            let r = p.clamshell_bit_set(false);
            log::warn(
                "b_hung_owner_cleared",
                &format!(
                    "pid={} ok={}",
                    marker.as_ref().map(|m| m.pid).unwrap_or(0),
                    r.is_ok()
                ),
            );
        }
    }
    if lock_free {
        files::unlock(&f);
    }
    action
}

/// For status/doctor: does a B marker exist, and is its owner alive (lock held)?
pub fn marker_state() -> Option<(bool, Option<BMarker>)> {
    let path = paths::b_owner_marker();
    let mut f = files::open_nofollow(&path, false, false, false, 0).ok()?;
    let held = !files::try_lock_exclusive(&f).unwrap_or(true);
    if !held {
        files::unlock(&f);
    }
    let mut s = String::new();
    let _ = f.read_to_string(&mut s);
    Some((held, BMarker::parse(&s)))
}
