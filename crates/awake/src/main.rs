//! `awake`: CLI, user agent, menu bar and user watchdog (SPEC §4.1, §10).

mod agent;
mod bowner;
mod cclient;
mod cli;
mod daemon_admin;
mod doctor;
mod engine;
#[cfg(test)]
mod engine_tests;
#[cfg(feature = "menubar")]
mod menubar;
mod probe;
mod run;
mod setup;
mod snapshot;
mod state;
mod status;
#[cfg(feature = "menubar")]
mod wheel;

use awake_core::agent_proto::Message;
use awake_core::platform::Platform;
use awake_platform::{MacPlatform, files, log, paths};
use cli::Command;
use std::ffi::OsString;

fn init_logging() {
    let dir = paths::user_logs_dir();
    if files::ensure_dir_mode(&dir, 0o755).is_ok() {
        log::init(paths::user_log(), 0o644, false);
    }
}

fn start(args: cli::RunArgs) -> i32 {
    let p = MacPlatform::new();
    let req = match args.to_request(&p) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("awake: {e}");
            return e.exit_code();
        }
    };
    // Validate locally first so usage errors don't need an agent.
    if let Err(e) = awake_core::session::build_spec(
        &req,
        p.mono_now(),
        awake_core::platform::unix_secs(p.wall_now()),
    ) {
        eprintln!("awake: {e}");
        return e.exit_code();
    }
    let msg = agent::request_to_message(&req, &p);
    let send = || agent::ensure_running().and_then(|()| agent::request(&msg));
    // A headless agent that was idling out as we connected answers nothing: start a
    // fresh one and send again (the request was never applied).
    let r = match send() {
        Err(e) if e.msg == agent::CLOSED_WITHOUT_REPLY => {
            std::thread::sleep(std::time::Duration::from_millis(200));
            send()
        }
        r => r,
    };
    match r {
        Ok(m) => {
            if !args.quiet {
                println!("{} (background)", m.get("line").unwrap_or("awake: started"));
            }
            0
        }
        Err(e) => {
            eprintln!("awake: {e}");
            e.exit_code()
        }
    }
}

fn stop() -> i32 {
    match agent::request(&Message::new("STOP")) {
        Ok(m) if m.get("stopped") == Some("1") => {
            println!("awake: stopped");
            0
        }
        Ok(_) => {
            println!("awake: no background session was active");
            0
        }
        Err(e) if e.kind == awake_core::ErrorKind::Unavailable => {
            println!("awake: no agent running; nothing to stop");
            0
        }
        Err(e) => {
            eprintln!("awake: {e}");
            e.exit_code()
        }
    }
}

fn display_off() -> i32 {
    match MacPlatform::new().display_sleep_now() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("awake: {e} (run it from the logged-in GUI session)");
            2
        }
    }
}

#[cfg(feature = "menubar")]
fn menubar() -> i32 {
    menubar::run()
}

#[cfg(not(feature = "menubar"))]
fn menubar() -> i32 {
    eprintln!("awake: built without the menubar feature");
    2
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let cmd = match cli::parse(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("awake: {e}");
            std::process::exit(e.exit_code());
        }
    };
    if matches!(cmd, Command::Help) {
        print!("{}", cli::USAGE);
        return;
    }
    if matches!(cmd, Command::Version) {
        println!(
            "awake {} (B {})",
            env!("CARGO_PKG_VERSION"),
            if bowner::compiled_in() {
                "enabled"
            } else {
                "not validated"
            }
        );
        return;
    }
    if matches!(
        cmd,
        Command::Status
            | Command::Doctor
            | Command::Probe(_)
            | Command::Daemon(cli::DaemonCmd::Status)
    ) {
        // Print-only commands: die quietly on a closed pipe (`awake status | head`).
        // SAFETY: restoring the default disposition.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    init_logging();
    // Orphan recovery at the start of every awake process (SPEC §7.1), except the
    // read-only ones: doctor must diagnose a stale marker, never fix it (F10).
    let read_only = matches!(
        cmd,
        Command::Status
            | Command::Doctor
            | Command::Probe(_)
            | Command::Daemon(cli::DaemonCmd::Status)
    );
    if !read_only {
        bowner::recover_orphans(&MacPlatform::new());
    }
    let code = match cmd {
        Command::Run(a) => run::run(a),
        Command::Start(a) => start(a),
        Command::Stop => stop(),
        Command::Status => status::run(),
        Command::DisplayOff => display_off(),
        Command::Menubar => menubar(),
        Command::Agent { .. } => agent::run_headless(),
        Command::Watchdog => 0, // recovery already ran above
        Command::Setup { login } => setup::setup(login),
        Command::Unsetup => setup::unsetup(),
        Command::Doctor => doctor::run(),
        Command::Daemon(d) => daemon_admin::run(d),
        Command::Probe(pc) => probe::run(pc),
        Command::Help | Command::Version => 0,
    };
    std::process::exit(code);
}
