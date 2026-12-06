//! Well-known paths and labels (SPEC §4.2, §8.1, §10).

use std::path::PathBuf;

pub const LABEL_DAEMON: &str = "local.awake.awaked";
pub const LABEL_DAEMON_WATCHDOG: &str = "local.awake.awaked-watchdog";
pub const LABEL_USER_WATCHDOG: &str = "local.awake.watchdog";
pub const LABEL_MENUBAR: &str = "local.awake.menubar";

pub const DAEMON_BIN: &str = "/Library/PrivilegedHelperTools/local.awake.awaked";
pub const DAEMON_PLIST: &str = "/Library/LaunchDaemons/local.awake.awaked.plist";
pub const DAEMON_WATCHDOG_PLIST: &str = "/Library/LaunchDaemons/local.awake.awaked-watchdog.plist";
pub const DAEMON_SUPPORT_DIR: &str = "/Library/Application Support/awake";
pub const DAEMON_CONF: &str = "/Library/Application Support/awake/awaked.conf";
pub const C_MARKER: &str = "/Library/Application Support/awake/c-active";
pub const DAEMON_COOLDOWN: &str = "/Library/Application Support/awake/cooldown";
pub const DAEMON_RUN_DIR: &str = "/var/run/awake";
pub const DAEMON_SOCK: &str = "/var/run/awake/awaked.sock";
pub const DAEMON_LOG_DIR: &str = "/Library/Logs/awake";
pub const DAEMON_LOG: &str = "/Library/Logs/awake/awaked.log";
pub const DAEMON_STDERR: &str = "/Library/Logs/awake/awaked.stderr";

/// The current user's home directory (from the password database, not `$HOME`, so a
/// root process started by sudo resolves root's home).
pub fn home() -> PathBuf {
    use awake_sys::libc;
    // SAFETY: getpwuid_r with a sufficiently large local buffer.
    unsafe {
        let mut pw: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0 as libc::c_char; 4096];
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        if libc::getpwuid_r(
            libc::getuid(),
            &mut pw,
            buf.as_mut_ptr(),
            buf.len(),
            &mut out,
        ) == 0
            && !out.is_null()
            && !pw.pw_dir.is_null()
        {
            return PathBuf::from(
                std::ffi::CStr::from_ptr(pw.pw_dir)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn user_support_dir() -> PathBuf {
    home().join("Library/Application Support/awake")
}
pub fn user_logs_dir() -> PathBuf {
    home().join("Library/Logs/awake")
}
pub fn user_log() -> PathBuf {
    user_logs_dir().join("awake.log")
}
pub fn b_owner_marker() -> PathBuf {
    user_support_dir().join("b-owner")
}
pub fn user_cooldown() -> PathBuf {
    user_support_dir().join("cooldown")
}
pub fn user_state() -> PathBuf {
    user_support_dir().join("state")
}
pub fn agent_lock() -> PathBuf {
    user_support_dir().join("agent.lock")
}
pub fn launch_agents_dir() -> PathBuf {
    home().join("Library/LaunchAgents")
}
pub fn user_watchdog_plist() -> PathBuf {
    launch_agents_dir().join(format!("{LABEL_USER_WATCHDOG}.plist"))
}
pub fn menubar_plist() -> PathBuf {
    launch_agents_dir().join(format!("{LABEL_MENUBAR}.plist"))
}

/// `sockaddr_un.sun_path` is 104 bytes on Darwin including the NUL.
pub const SUN_PATH_MAX: usize = 104;

/// Preferred agent socket path, and the `/tmp/awake-<uid>` fallback when the preferred
/// path does not fit in `sun_path` (SPEC §10).
pub fn agent_socket_candidates() -> (PathBuf, PathBuf) {
    // SAFETY: getuid never fails.
    let uid = unsafe { awake_sys::libc::getuid() };
    (
        user_support_dir().join("agent.sock"),
        PathBuf::from(format!("/tmp/awake-{uid}/agent.sock")),
    )
}
