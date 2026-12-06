//! One-line-per-event logs: `<RFC3339> <pid> <level> <event> k=v…`, truncated when the
//! file passes 1 MiB (SPEC §10). Logging never fails the caller.

use crate::files;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub const MAX_LOG_BYTES: u64 = 1 << 20;

struct Logger {
    path: PathBuf,
    file: Mutex<Option<File>>,
    echo_stderr: bool,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Initialises the process logger. `mode` is the file mode on creation.
pub fn init(path: PathBuf, mode: u32, echo_stderr: bool) {
    let file = files::open_nofollow(&path, true, true, false, mode).ok();
    let _ = LOGGER.set(Logger {
        path,
        file: Mutex::new(file),
        echo_stderr,
    });
}

pub fn path() -> Option<PathBuf> {
    LOGGER.get().map(|l| l.path.clone())
}

pub fn log(level: &str, event: &str, fields: &str) {
    let line = if fields.is_empty() {
        format!(
            "{} {} {level} {event}\n",
            crate::localtime::rfc3339_now(),
            std::process::id()
        )
    } else {
        format!(
            "{} {} {level} {event} {fields}\n",
            crate::localtime::rfc3339_now(),
            std::process::id()
        )
    };
    let Some(l) = LOGGER.get() else { return };
    if l.echo_stderr {
        eprint!("{line}");
    }
    let Ok(mut guard) = l.file.lock() else { return };
    if let Some(f) = guard.as_mut() {
        if f.metadata()
            .map(|m| m.len() > MAX_LOG_BYTES)
            .unwrap_or(false)
        {
            let _ = f.set_len(0);
        }
        // Opened without O_APPEND so set_len works predictably; seek to end each time.
        use std::io::Seek;
        let _ = f.seek(std::io::SeekFrom::End(0));
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn info(event: &str, fields: &str) {
    log("info", event, fields);
}
pub fn warn(event: &str, fields: &str) {
    log("warn", event, fields);
}
pub fn error(event: &str, fields: &str) {
    log("error", event, fields);
}

/// Makes a value safe for a `k=v` log field (no spaces or newlines).
pub fn field(v: &str) -> String {
    awake_core::agent_proto::encode(v)
}
