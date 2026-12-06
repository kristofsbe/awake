//! The user agent (SPEC §4.1, §10): owns background sessions and serves
//! `~/Library/Application Support/awake/agent.sock` (0600, peers checked with
//! `getpeereid`). `awake menubar` is the agent plus the UI.

use crate::engine::{self, EngineHandle, Mode};
use crate::snapshot::Snapshot;
use awake_core::agent_proto::{Message, decode, encode};
use awake_core::platform::{Platform, unix_secs};
use awake_core::session::{DisplayPolicy, EndRequest, LidMode, Request};
use awake_core::types::Thermal;
use awake_core::{Error, ErrorKind, Result};
use awake_platform::{MacPlatform, files, log, paths, signals, sock};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A headless agent with no session exits after this long.
const HEADLESS_IDLE_EXIT: Duration = Duration::from_secs(10 * 60);

/// Requests hold this for reading while they run; the headless idle exit takes it for
/// writing, so it can never stop a session whose START is still in flight.
static REQUEST_GATE: std::sync::RwLock<()> = std::sync::RwLock::new(());

fn uid() -> u32 {
    // SAFETY: getuid never fails.
    unsafe { libc::getuid() }
}

/// The socket path to bind: preferred if it fits in `sun_path`, else the `/tmp` fallback
/// (whose directory must be ours, 0700, not a symlink).
fn bind_path() -> Result<PathBuf> {
    let (pref, fb) = paths::agent_socket_candidates();
    if pref.as_os_str().len() < paths::SUN_PATH_MAX {
        return Ok(pref);
    }
    let dir = fb.parent().expect("fallback has a parent").to_path_buf();
    files::ensure_private_dir(&dir)
        .map_err(|e| Error::internal(format!("{}: {e}", dir.display())))?;
    Ok(fb)
}

pub struct AgentGuard {
    _lock: File,
    pub sock_path: PathBuf,
    pub listener: UnixListener,
}

/// Takes the single-agent lock and binds the socket. `Err(Busy)` if another agent runs.
pub fn acquire() -> Result<AgentGuard> {
    files::ensure_private_dir(&paths::user_support_dir())
        .map_err(|e| Error::internal(format!("{}: {e}", paths::user_support_dir().display())))?;
    let lock = files::open_nofollow(&paths::agent_lock(), true, true, false, 0o600)?;
    if !files::try_lock_exclusive(&lock)? {
        return Err(Error::busy(
            "another awake agent (menubar or headless) is already running",
        ));
    }
    let sock_path = bind_path()?;
    // We hold the agent lock, so any existing socket file is stale.
    if let Ok(md) = std::fs::symlink_metadata(&sock_path) {
        if md.uid() != uid() {
            return Err(Error::internal(format!(
                "{} is owned by another user",
                sock_path.display()
            )));
        }
        let _ = std::fs::remove_file(&sock_path);
    }
    let listener = UnixListener::bind(&sock_path)
        .map_err(|e| Error::internal(format!("bind {}: {e}", sock_path.display())))?;
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;
    Ok(AgentGuard {
        _lock: lock,
        sock_path,
        listener,
    })
}

/// Encodes a request for `START`. `-t` becomes an absolute wall-clock deadline.
pub fn request_to_message(req: &Request, p: &dyn Platform) -> Message {
    let mut m = Message::new("START");
    let now = unix_secs(p.wall_now());
    match &req.end {
        EndRequest::Indefinite => m.push("end", "indefinite"),
        EndRequest::For(s) => {
            m.push("end", "deadline");
            m.push("deadline_wall", now + s);
            m.push(
                "desc",
                format!("for {}", awake_core::time::format_duration(*s)),
            );
            // The exact length too: re-deriving it from whole wall seconds can lose a
            // second (`-t 1m --lid --no-sleep` would then be under the 1 min minimum).
            m.push("secs", s);
        }
        EndRequest::Until { wall_unix, desc } => {
            m.push("end", "deadline");
            m.push("deadline_wall", wall_unix);
            m.push("desc", desc);
        }
        EndRequest::Pid(pid) => {
            m.push("end", "pid");
            m.push("pid", pid);
        }
        EndRequest::App(a) => {
            m.push("end", "app");
            m.push("app", a);
        }
        EndRequest::Command(_) => m.push("end", "command"),
    }
    // A combined deadline uses distinct `end` values (`pid_capped`, `app_capped`): an older
    // agent that does not know the cap keys then refuses the request ("bad START")
    // instead of silently dropping the deadline.
    if req.deadline.is_some() {
        let capped = match m.get("end") {
            Some("pid") => Some("pid_capped"),
            Some("app") => Some("app_capped"),
            _ => None,
        };
        if let Some(c) = capped {
            m.set("end", c);
        }
    }
    match &req.deadline {
        Some(EndRequest::For(s)) => {
            m.push("cap_secs", s);
            m.push("cap_wall", now + s);
        }
        Some(EndRequest::Until { wall_unix, desc }) => {
            m.push("cap_wall", wall_unix);
            m.push("cap_desc", desc);
        }
        _ => {}
    }
    m.push("display", req.display.as_str());
    m.push("lid", req.lid.as_str());
    if let Some(b) = req.min_battery {
        m.push("min_battery", b);
    }
    if let Some(t) = req.thermal_cutoff {
        m.push("thermal", t.as_str());
    }
    if let Some(x) = req.max_secs {
        m.push("max_secs", x);
    }
    m
}

pub fn message_to_request(m: &Message) -> Result<Request> {
    let bad = |what: &str| Error::usage(format!("bad START: {what}"));
    let end = match m.get("end").ok_or_else(|| bad("missing end"))? {
        "indefinite" => EndRequest::Indefinite,
        "deadline" => match m.get("secs").and_then(|v| v.parse().ok()) {
            Some(secs) => EndRequest::For(secs),
            None => {
                let w: u64 = m
                    .get("deadline_wall")
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| bad("deadline_wall"))?;
                let desc = m
                    .get("desc")
                    .map(str::to_string)
                    .unwrap_or_else(|| "until deadline".into());
                EndRequest::Until { wall_unix: w, desc }
            }
        },
        "pid" | "pid_capped" => EndRequest::Pid(
            m.get("pid")
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| bad("pid"))?,
        ),
        "app" | "app_capped" => EndRequest::App(
            m.get("app")
                .filter(|a| !a.is_empty())
                .ok_or_else(|| bad("app"))?
                .to_string(),
        ),
        "command" => {
            return Err(Error::usage(
                "`awake start -- CMD` is not supported: commands run in the foreground only",
            ));
        }
        other => return Err(bad(other)),
    };
    let deadline = match (
        m.get("cap_secs").and_then(|v| v.parse().ok()),
        m.get("cap_wall").and_then(|v| v.parse::<u64>().ok()),
    ) {
        (Some(secs), _) => Some(EndRequest::For(secs)),
        (None, Some(w)) => Some(EndRequest::Until {
            wall_unix: w,
            desc: m.get("cap_desc").unwrap_or("until deadline").to_string(),
        }),
        (None, None) => None,
    };
    let capped_end = matches!(m.get("end"), Some("pid_capped" | "app_capped"));
    if capped_end != deadline.is_some() {
        return Err(bad("cap fields and end value disagree"));
    }
    Ok(Request {
        end,
        deadline,
        display: m
            .get("display")
            .and_then(DisplayPolicy::parse)
            .unwrap_or(DisplayPolicy::MaySleep),
        lid: m
            .get("lid")
            .and_then(LidMode::parse)
            .unwrap_or(LidMode::Off),
        min_battery: m.get("min_battery").and_then(|v| v.parse().ok()),
        thermal_cutoff: m.get("thermal").and_then(Thermal::parse),
        max_secs: m.get("max_secs").and_then(|v| v.parse().ok()),
    })
}

fn err_reply(e: &Error) -> String {
    format!("ERR {} {}\n", e.kind.code(), encode(&e.msg))
}

fn handle_line(h: &EngineHandle, line: &str) -> String {
    let Some(m) = Message::parse(line) else {
        return err_reply(&Error::usage("malformed request"));
    };
    match m.verb.as_str() {
        "START" => match message_to_request(&m).and_then(|r| h.start(r)) {
            Ok(info) => Message::new("OK").with("line", info.line).to_line(),
            Err(e) => err_reply(&e),
        },
        "STOP" => {
            let was = h.snapshot().active;
            h.stop();
            Message::new("OK")
                .with("stopped", if was { "1" } else { "0" })
                .to_line()
        }
        "STATUS" => {
            h.refresh();
            std::thread::sleep(Duration::from_millis(50));
            h.snapshot().to_message().to_line()
        }
        "DISPLAY_OFF" => match h.display_off() {
            Ok(()) => "OK\n".to_string(),
            Err(e) => err_reply(&e),
        },
        _ => err_reply(&Error::usage(format!("unknown verb {}", m.verb))),
    }
}

fn serve_conn(h: &EngineHandle, stream: UnixStream) {
    match sock::peer_uid(stream.as_raw_fd()) {
        Ok(u) if u == uid() => {}
        _ => return, // close immediately
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut sref = &stream;
    let mut reader = BufReader::new(Read::by_ref(&mut sref).take(8192));
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let reply = {
        let _gate = REQUEST_GATE.read().unwrap_or_else(|e| e.into_inner());
        handle_line(h, &line)
    };
    let _ = (&stream).write_all(reply.as_bytes());
}

/// Accept loop. One short-lived thread per connection.
pub fn serve(h: EngineHandle, listener: UnixListener) {
    for conn in listener.incoming() {
        let Ok(stream) = conn else {
            // EMFILE and friends: do not spin.
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let h = h.clone();
        let _ = std::thread::Builder::new()
            .name("agent-conn".into())
            .spawn(move || serve_conn(&h, stream));
    }
}

/// Starts the agent pieces shared by headless and menubar mode. Returns the engine
/// handle; the accept loop and signal handling run on background threads.
pub fn start_background(guard: AgentGuard) -> EngineHandle {
    signals::ignore_sigpipe();
    let p: Arc<dyn Platform> = Arc::new(MacPlatform::new());
    let (h, _done, _join) = engine::spawn(p, Mode::Agent);
    let sock_path = guard.sock_path.clone();
    let hs = h.clone();
    let sp = sock_path.clone();
    let _ = signals::spawn_waiter(move |sig| {
        log::info("agent_signal", &format!("sig={sig}"));
        hs.shutdown();
        let _ = std::fs::remove_file(&sp);
        std::process::exit(0);
    });
    let hl = h.clone();
    let listener = guard.listener;
    // The guard's lock must live as long as the process.
    std::mem::forget(guard._lock);
    std::thread::Builder::new()
        .name("agent-accept".into())
        .spawn(move || serve(hl, listener))
        .expect("spawn accept thread");
    log::info(
        "agent_started",
        &format!("sock={}", log::field(&sock_path.to_string_lossy())),
    );
    h
}

pub fn run_headless() -> i32 {
    signals::block_handled();
    let guard = match acquire() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("awake: {e}");
            return e.exit_code();
        }
    };
    let sock_path = guard.sock_path.clone();
    let h = start_background(guard);
    let mut idle_since = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(15));
        if h.snapshot().active {
            idle_since = Instant::now();
        } else if idle_since.elapsed() >= HEADLESS_IDLE_EXIT {
            // No request may be in flight while we decide (a START can take seconds).
            let _gate = REQUEST_GATE.write().unwrap_or_else(|e| e.into_inner());
            if h.snapshot().active {
                idle_since = Instant::now();
                continue;
            }
            log::info("agent_idle_exit", "");
            let _ = std::fs::remove_file(&sock_path);
            h.shutdown();
            return 0;
        }
    }
}

// ---------------------------------------------------------------------------------------
// Client side
// ---------------------------------------------------------------------------------------

/// Connects to the one socket path the agent would bind (the `/tmp` fallback only when
/// the preferred path does not fit), and only to a peer running as this user: another
/// local account must not be able to impersonate an absent agent.
fn connect() -> Option<UnixStream> {
    let (pref, fb) = paths::agent_socket_candidates();
    let p = if pref.as_os_str().len() < paths::SUN_PATH_MAX {
        pref
    } else {
        fb
    };
    let s = UnixStream::connect(&p).ok()?;
    match sock::peer_uid(s.as_raw_fd()) {
        Ok(u) if u == uid() => Some(s),
        _ => {
            log::warn(
                "agent_peer_rejected",
                &format!("sock={}", log::field(&p.to_string_lossy())),
            );
            None
        }
    }
}

pub fn is_running() -> bool {
    connect().is_some()
}

/// The agent closed the connection without answering (for example a headless agent
/// that was exiting idle as the request arrived). Nothing was done; retrying is safe.
pub const CLOSED_WITHOUT_REPLY: &str = "the agent closed the connection without replying";

/// Sends one message to the agent and returns its `OK` reply.
pub fn request(msg: &Message) -> Result<Message> {
    let mut s =
        connect().ok_or_else(|| Error::new(ErrorKind::Unavailable, "no awake agent is running"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
    s.write_all(msg.to_line().as_bytes())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    if line.is_empty() {
        return Err(Error::new(ErrorKind::Unavailable, CLOSED_WITHOUT_REPLY));
    }
    if let Some(rest) = line.strip_prefix("ERR ") {
        let (code, text) = rest
            .trim_end()
            .split_once(' ')
            .unwrap_or((rest.trim_end(), ""));
        return Err(Error::new(
            ErrorKind::from_code(code),
            decode(text).unwrap_or_else(|| text.to_string()),
        ));
    }
    Message::parse(&line)
        .filter(|m| m.verb == "OK")
        .ok_or_else(|| Error::internal(format!("bad agent reply: {line:?}")))
}

/// Starts `awake agent --headless` if no agent answers, and waits up to 3 s for it.
pub fn ensure_running() -> Result<()> {
    if is_running() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| Error::internal(e.to_string()))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["agent", "--headless"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe; detaches from the terminal session.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|e| Error::internal(format!("cannot start the agent: {e}")))?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if is_running() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(Error::internal(
        "the agent did not start within 3 s (see ~/Library/Logs/awake/awake.log)",
    ))
}

pub fn status() -> Option<Snapshot> {
    request(&Message::new("STATUS"))
        .ok()
        .map(|m| Snapshot::from_message(&m))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn start_message_roundtrip() {
        let req = Request {
            end: EndRequest::App("Google Chrome".into()),
            deadline: Some(EndRequest::For(3600)),
            display: DisplayPolicy::KeepOn,
            lid: LidMode::Clamshell,
            min_battery: Some(30),
            thermal_cutoff: Some(Thermal::Trapping),
            max_secs: Some(7200),
        };
        let m = request_to_message(&req, &MacPlatform::new());
        // An older agent must refuse a capped request, not drop the cap.
        assert_eq!(m.get("end"), Some("app_capped"));
        let back = message_to_request(&Message::parse(&m.to_line()).unwrap()).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn for_keeps_exact_seconds() {
        let req = Request {
            end: EndRequest::For(60),
            lid: LidMode::NoSleep,
            ..Request::default()
        };
        let m = request_to_message(&req, &MacPlatform::new());
        let back = message_to_request(&Message::parse(&m.to_line()).unwrap()).unwrap();
        assert_eq!(back.end, EndRequest::For(60));
    }
}
