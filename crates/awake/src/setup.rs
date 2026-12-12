//! `awake setup [--login]` / `awake unsetup`: the user LaunchAgents (SPEC §8.1).

use awake_platform::{exec, files, paths};
use std::path::{Path, PathBuf};

pub const WATCHDOG_PLIST: &str = include_str!("../../../launchd/local.awake.watchdog.plist");
pub const MENUBAR_PLIST: &str = include_str!("../../../launchd/local.awake.menubar.plist");

fn uid() -> u32 {
    // SAFETY: getuid never fails.
    unsafe { libc::getuid() }
}

pub fn gui_domain() -> String {
    format!("gui/{}", uid())
}

/// XML-escapes a path for a plist `<string>`.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn render(template: &str, bin: &Path) -> String {
    template.replace("@AWAKE_BIN@", &xml_escape(&bin.to_string_lossy()))
}

pub fn current_bin() -> std::io::Result<PathBuf> {
    std::env::current_exe()?.canonicalize()
}

/// First `<string>` inside `ProgramArguments` (for doctor's stale-agent check).
pub fn plist_program(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let after = s.split("<key>ProgramArguments</key>").nth(1)?;
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")?;
    Some(
        after[start..start + end]
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&"),
    )
}

pub fn job_loaded(domain_label: &str) -> bool {
    exec::launchctl(&["print", domain_label])
        .map(|o| o.success())
        .unwrap_or(false)
}

/// Boots a user job out and waits (up to 5 s) until it is gone: `bootout` is
/// asynchronous, and an immediate `bootstrap` of the same label can fail.
fn bootout(label: &str) {
    let target = format!("{}/{label}", gui_domain());
    let loaded = || {
        exec::launchctl(&["print", &target])
            .map(|o| o.success())
            .unwrap_or(false)
    };
    if !loaded() {
        return;
    }
    let _ = exec::launchctl(&["bootout", &target]);
    let start = std::time::Instant::now();
    while loaded() && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn bootstrap(plist: &Path) -> Result<(), String> {
    let out = exec::launchctl(&["bootstrap", &gui_domain(), &plist.to_string_lossy()])
        .map_err(|e| e.to_string())?;
    if out.success() {
        Ok(())
    } else {
        Err(format!(
            "launchctl bootstrap exited {:?}: {}",
            out.exit_code(),
            out.stdout.trim()
        ))
    }
}

fn write_plist(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    files::write_durable(path, content, 0o644)
}

/// Writes the menubar login item (no bootstrap; it loads at next login).
pub fn install_login_item(bin: &Path) -> std::io::Result<()> {
    write_plist(&paths::menubar_plist(), &render(MENUBAR_PLIST, bin))
}

#[cfg(feature = "menubar")]
pub fn remove_login_item() {
    let _ = std::fs::remove_file(paths::menubar_plist());
}

#[cfg(feature = "menubar")]
pub fn login_item_installed() -> bool {
    paths::menubar_plist().exists()
}

pub fn setup(login: bool) -> i32 {
    let bin = match current_bin() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("awake: cannot resolve the awake binary path: {e}");
            return 1;
        }
    };
    if bin.to_string_lossy().contains("/target/") {
        eprintln!(
            "awake: note: {} is a build output; LaunchAgents will point at it. For a stable path, run\n       `cargo install --path crates/awake` and then `~/.cargo/bin/awake setup`.",
            bin.display()
        );
    }
    let wd = paths::user_watchdog_plist();
    if let Err(e) = write_plist(&wd, &render(WATCHDOG_PLIST, &bin)) {
        eprintln!("awake: writing {}: {e}", wd.display());
        return 1;
    }
    bootout(paths::LABEL_USER_WATCHDOG);
    if let Err(e) = bootstrap(&wd) {
        eprintln!("awake: loading the watchdog failed: {e}");
        eprintln!(
            "       (the user watchdog needs a logged-in GUI session: `launchctl bootstrap {} {}`)",
            gui_domain(),
            wd.display()
        );
        return 1;
    }
    println!("✓ user watchdog loaded: {}", wd.display());
    if login {
        if let Err(e) = install_login_item(&bin) {
            eprintln!("awake: writing {}: {e}", paths::menubar_plist().display());
            return 1;
        }
        if crate::agent::is_running() {
            println!(
                "✓ menubar login item installed (an agent is running now; it starts at next login)"
            );
        } else {
            bootout(paths::LABEL_MENUBAR);
            match bootstrap(&paths::menubar_plist()) {
                Ok(()) => println!("✓ menubar login item installed and started"),
                Err(e) => println!("! menubar login item installed; starting it now failed: {e}"),
            }
        }
    }
    0
}

pub fn unsetup() -> i32 {
    bootout(paths::LABEL_USER_WATCHDOG);
    bootout(paths::LABEL_MENUBAR);
    for p in [paths::user_watchdog_plist(), paths::menubar_plist()] {
        match std::fs::remove_file(&p) {
            Ok(()) => println!("✓ removed {}", p.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("awake: removing {}: {e}", p.display()),
        }
    }
    println!(
        "User LaunchAgents removed. State in {} was kept; delete it to remove everything.",
        paths::user_support_dir().display()
    );
    0
}
