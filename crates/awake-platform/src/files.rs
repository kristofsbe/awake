//! Private files, directories and locks: `O_NOFOLLOW`, `lstat` ownership checks, fsync,
//! and `flock`.

use awake_sys::libc;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

fn uid() -> u32 {
    // SAFETY: getuid never fails.
    unsafe { libc::getuid() }
}

/// Creates `dir` (and parents) if missing, then requires it to be a real directory (not a
/// symlink) owned by the current user, and forces mode 0700.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if fs::symlink_metadata(dir).is_err() {
        fs::create_dir_all(dir)?;
    }
    let md = fs::symlink_metadata(dir)?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a directory", dir.display()),
        ));
    }
    if md.uid() != uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not owned by uid {}", dir.display(), uid()),
        ));
    }
    if md.mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Like [`ensure_private_dir`] but 0755 (logs, root-owned support dirs).
pub fn ensure_dir_mode(dir: &Path, mode: u32) -> io::Result<()> {
    if fs::symlink_metadata(dir).is_err() {
        fs::create_dir_all(dir)?;
    }
    let md = fs::symlink_metadata(dir)?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a directory", dir.display()),
        ));
    }
    if md.uid() != uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not owned by uid {}", dir.display(), uid()),
        ));
    }
    if md.mode() & 0o777 != mode {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Opens with `O_NOFOLLOW | O_CLOEXEC`.
pub fn open_nofollow(
    path: &Path,
    write: bool,
    create: bool,
    truncate: bool,
    mode: u32,
) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(write)
        .create(create)
        .truncate(truncate)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

pub fn read_small(path: &Path) -> io::Result<String> {
    let mut f = open_nofollow(path, false, false, false, 0)?;
    let mut s = String::new();
    Read::by_ref(&mut f)
        .take(64 * 1024)
        .read_to_string(&mut s)?;
    Ok(s)
}

pub fn fsync_dir(dir: &Path) -> io::Result<()> {
    let f = File::open(dir)?;
    f.sync_all()
}

/// Writes `content` to `path` (create/truncate, `O_NOFOLLOW`, `mode`), fsyncs the file and
/// its directory.
pub fn write_durable(path: &Path, content: &str, mode: u32) -> io::Result<()> {
    let mut f = open_nofollow(path, true, true, true, mode)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    if let Some(d) = path.parent() {
        fsync_dir(d)?;
    }
    Ok(())
}

/// Unlinks `path` (missing is fine) and fsyncs its directory.
pub fn remove_durable(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if let Some(d) = path.parent() {
        fsync_dir(d)?;
    }
    Ok(())
}

/// `flock(LOCK_EX | LOCK_NB)`: `Ok(true)` if acquired, `Ok(false)` if held elsewhere.
pub fn try_lock_exclusive(f: &File) -> io::Result<bool> {
    // SAFETY: valid fd owned by f.
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if r == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(false)
    } else {
        Err(e)
    }
}

pub fn unlock(f: &File) {
    // SAFETY: valid fd owned by f.
    unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_UN) };
}

/// Checks that `path` and each ancestor are root-owned, not group- or world-writable and
/// not symlinks (SPEC §8.1 installer step 3). Missing leaf is allowed.
pub fn verify_root_ancestors(path: &Path) -> Result<(), String> {
    let mut cur = Some(path);
    let mut first = true;
    while let Some(p) = cur {
        match fs::symlink_metadata(p) {
            Ok(md) => {
                if md.file_type().is_symlink() {
                    // /var, /tmp and /etc are system symlinks into /private.
                    let allowed = matches!(p.to_str(), Some("/var" | "/tmp" | "/etc"));
                    if !allowed {
                        return Err(format!("{} is a symlink", p.display()));
                    }
                } else {
                    if md.uid() != 0 {
                        return Err(format!(
                            "{} is not owned by root (uid {})",
                            p.display(),
                            md.uid()
                        ));
                    }
                    // /var/run (= /private/var/run through the /var symlink) is
                    // root:daemon 0775 on stock macOS; its parent is root-only and launchd
                    // owns it, so accept it under either spelling.
                    let exempt = p == Path::new("/private/var/run") || p == Path::new("/var/run");
                    if md.mode() & 0o022 != 0 && !exempt {
                        return Err(format!(
                            "{} is group- or world-writable ({:o})",
                            p.display(),
                            md.mode() & 0o777
                        ));
                    }
                }
            }
            Err(e) if first && e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
        first = false;
        cur = p.parent();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_run_is_accepted_under_both_spellings() {
        // Stock macOS: /var -> private/var, /private/var/run is root:daemon 0775.
        assert_eq!(
            verify_root_ancestors(Path::new("/var/run/awake-test-missing")),
            Ok(())
        );
        assert_eq!(
            verify_root_ancestors(Path::new("/private/var/run/awake-test-missing")),
            Ok(())
        );
    }

    #[test]
    fn user_owned_ancestor_is_rejected() {
        let home = std::env::var("HOME").unwrap();
        assert!(verify_root_ancestors(&Path::new(&home).join("x")).is_err());
    }
}
