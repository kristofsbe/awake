//! `awaked`: awake's optional root daemon, the only writer of `SleepDisabled`
//! (mechanism C, SPEC §8).
//!
//! - `awaked`             the daemon (LaunchDaemon `local.awake.awaked`)
//! - `awaked --watchdog`  one-shot health check (LaunchDaemon, every 30 s)
//! - `awaked --recover`   installer recovery path (refuses while the daemon is loaded)

mod dpaths;
mod realio;
mod server;
mod watchdog;

use awake_platform::{files, log, signals};
use std::path::Path;

fn is_root() -> bool {
    // SAFETY: geteuid never fails.
    unsafe { libc::geteuid() == 0 }
}

fn init_logging() {
    if files::ensure_dir_mode(Path::new(&dpaths::log_dir()), 0o755).is_ok() {
        log::init(dpaths::log().into(), 0o644, false);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str);
    match mode {
        Some("--version" | "-V") => {
            println!("awaked {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        None | Some("--watchdog" | "--recover") if args.len() <= 1 => {}
        _ => {
            eprintln!("usage: awaked [--watchdog | --recover | --version]");
            std::process::exit(1);
        }
    }
    if !is_root() && !dpaths::dev() {
        eprintln!("awaked: must run as root (it is installed by `sudo awake daemon install`)");
        std::process::exit(1);
    }
    // SAFETY: umask has no failure mode.
    unsafe { libc::umask(0o022) };
    init_logging();
    let code = match mode {
        Some("--watchdog") => watchdog::run(),
        Some("--recover") => watchdog::recover(),
        _ => {
            signals::block_handled();
            signals::ignore_sigpipe();
            log::info("start", &format!("version={}", env!("CARGO_PKG_VERSION")));
            let lock = match realio::try_instance_lock() {
                Ok(Some(l)) => Some(l),
                Ok(None) => {
                    // Another daemon (or a synchronous disable) is the writer: never touch
                    // its socket or marker.
                    log::error("start_refused", "reason=another_instance");
                    eprintln!("awaked: another awaked instance is running");
                    std::process::exit(1);
                }
                Err(e) => {
                    // An unusable lock file must never block recovery: run unlocked (only
                    // a proven second instance refuses).
                    log::error(
                        "instance_lock_unusable",
                        &format!(
                            "err={} action=continue_unlocked",
                            log::field(&e.to_string())
                        ),
                    );
                    None
                }
            };
            // The daemon gets a dup of the locked fd (flock locks belong to the open file
            // description); `lock` itself stays held here so the failure path below still
            // runs as the single writer.
            let dup = match &lock {
                Some(l) => l.try_clone().map(Some),
                None => Ok(None),
            };
            match dup.and_then(server::Daemon::new) {
                Ok(mut d) => {
                    d.startup();
                    d.run()
                }
                Err(e) => {
                    log::error("start_failed", &log::field(&e.to_string()));
                    eprintln!("awaked: {e}");
                    // We are the (only) writer even without a socket: never leave a C
                    // session behind because setup failed.
                    if Path::new(&dpaths::marker()).exists() {
                        log::warn("start_failed_recovery", "marker=present");
                        if let Err(e) = realio::sync_disable_locked() {
                            log::error("start_failed_recovery", &log::field(&e.msg));
                        }
                    }
                    1
                }
            }
        }
    };
    std::process::exit(code);
}
