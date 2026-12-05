//! Daemon paths. Debug builds only: `AWAKED_DEV_PREFIX=/tmp/x` relocates every path so
//! the event loop can be exercised without root. Release builds contain no override
//! (SPEC §12.1).

use awake_platform::paths;

pub fn prefix() -> String {
    #[cfg(debug_assertions)]
    {
        std::env::var("AWAKED_DEV_PREFIX").unwrap_or_default()
    }
    #[cfg(not(debug_assertions))]
    {
        String::new()
    }
}

pub fn dev() -> bool {
    !prefix().is_empty()
}

fn p(s: &str) -> String {
    format!("{}{s}", prefix())
}

pub fn sock() -> String {
    p(paths::DAEMON_SOCK)
}
pub fn run_dir() -> String {
    p(paths::DAEMON_RUN_DIR)
}
pub fn support_dir() -> String {
    p(paths::DAEMON_SUPPORT_DIR)
}
pub fn conf() -> String {
    p(paths::DAEMON_CONF)
}
pub fn marker() -> String {
    p(paths::C_MARKER)
}
pub fn cooldown() -> String {
    p(paths::DAEMON_COOLDOWN)
}
pub fn log_dir() -> String {
    p(paths::DAEMON_LOG_DIR)
}
pub fn log() -> String {
    p(paths::DAEMON_LOG)
}
/// Single-instance lock: held by the daemon for its lifetime, and briefly by the
/// synchronous disable path (`--watchdog`, `--recover`), so there is only ever one writer.
pub fn instance_lock() -> String {
    format!("{}/awaked.lock", run_dir())
}
