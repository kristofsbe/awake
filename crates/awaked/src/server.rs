//! The daemon event loop (SPEC §8.2–8.5): a single thread on kqueue with the listen
//! socket, clients, peer PIDs, signals and a 200 ms timer. Nothing in here blocks:
//! `pmset` runs through the non-blocking writer, client I/O is non-blocking with
//! deadlines, and guard evaluation never waits on a client.

use crate::dpaths;
use crate::realio::RealIo;
use awake_core::cmarker::CMarker;
use awake_core::conf::DaemonConf;
use awake_core::cooldown::{Cooldown, lid_block_reason};
use awake_core::daemon_proto::{
    ErrCode, MAX_LINE, PROTO_VERSION, Request, err_line, event_line, ok_line, parse_request,
};
use awake_core::guards::{COOLDOWN_SECS, STALE_NS};
use awake_core::platform::{Platform, unix_secs};
use awake_core::time::NS_PER_SEC;
use awake_core::types::{PowerInfo, PowerSource, Thermal, Tri};
use awake_core::writer::{Writer, WriterEvent};
use awake_core::{MonoNs, pmset};
use awake_platform::kq::{Filter, Kqueue};
use awake_platform::{clock, exec, files, log, sock};
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

const TOK_LISTEN: usize = 1;
const TOK_SIGNAL: usize = 2;
const TOK_TIMER: usize = 3;
const TOK_PROC: usize = 4;
const TOK_CLIENT_BASE: usize = 1000;
const MAX_CONNS: usize = 4;
/// Extra slots only root (the watchdog's probe) may use, so idle user connections can
/// never make the watchdog see a "hung" daemon.
const ROOT_EXTRA_CONNS: usize = 2;
/// Accepts per listener wakeup: the timer and signals must keep running under a
/// connect flood (the socket is reachable by the allowed user and root only, but bound
/// the loop anyway).
const MAX_ACCEPTS_PER_WAKE: usize = 16;
/// Connections that said HELLO but hold no lease and send nothing are dropped.
const IDLE_NS: u64 = 60 * NS_PER_SEC;
/// The STATUS `pmset -g` child is killed after this (SPEC §5.1 child timeout).
const STATUS_CHILD_TIMEOUT_NS: u64 = 5 * NS_PER_SEC;
/// A client that does not read its replies is dropped once this much is queued.
const MAX_WBUF: usize = 64 * 1024;
const HELLO_DEADLINE_NS: u64 = 2 * NS_PER_SEC;
const WRITE_DEADLINE_NS: u64 = 2 * NS_PER_SEC;
const ARM_FRESH_NS: u64 = 10 * NS_PER_SEC;
const SHUTDOWN_GRACE_NS: u64 = 15 * NS_PER_SEC;

struct Client {
    stream: UnixStream,
    uid: u32,
    pid: i32,
    rbuf: Vec<u8>,
    wbuf: Vec<u8>,
    write_deadline: Option<MonoNs>,
    write_armed: bool,
    hello: bool,
    hello_deadline: MonoNs,
    close_after_flush: bool,
    last_activity: MonoNs,
}

struct Lease {
    id: u64,
    client: usize,
    deadline: MonoNs,
    last_renew: MonoNs,
    floor: u8,
    enabled: bool,
}

pub struct Daemon {
    kq: Kqueue,
    listener: UnixListener,
    conf: Option<DaemonConf>,
    conf_error: Option<String>,
    io: RealIo,
    writer: Writer<u32>,
    clients: HashMap<usize, Client>,
    /// Peer-exit watches are per pid in kqueue: reference-count them per connection.
    proc_watch: HashMap<i32, usize>,
    next_client: usize,
    lease: Option<Lease>,
    /// Lease whose enable is in flight (reply sent on EnableOk/EnableFailed).
    pending: Option<Lease>,
    pending_cancelled: bool,
    last_power: Option<PowerInfo>,
    last_power_invalid: bool,
    last_power_at: MonoNs,
    thermal: Thermal,
    thermal_unknown_since: Option<MonoNs>,
    last_1s: MonoNs,
    last_5s: MonoNs,
    last_revoke: String,
    persisted: Tri,
    persisted_at: Option<MonoNs>,
    status_child: Option<(exec::Child, MonoNs)>,
    status_wanted_at: Option<MonoNs>,
    /// The listener is removed from kqueue after an accept error (EMFILE) and re-added
    /// at this time, instead of spinning on a level-triggered filter.
    listen_paused_until: Option<MonoNs>,
    unauthorized_count: u64,
    unauthorized_logged_at: Option<MonoNs>,
    refused_logged_at: Option<MonoNs>,
    /// Single-instance lock (held for the process lifetime; `None` if the lock file was
    /// unusable, in which case the daemon runs unlocked rather than skip recovery).
    _instance_lock: Option<std::fs::File>,
    foreign_logged: bool,
    shutting_down: Option<MonoNs>,
}

fn now() -> MonoNs {
    clock::mono_now()
}

fn wall() -> u64 {
    unix_secs(std::time::SystemTime::now())
}

/// Whether to `pmset sleepnow` after the disable (when the lid is closed and the Mac is
/// not in desktop mode). Clearing `SleepDisabled` does not re-evaluate clamshell sleep,
/// so every involuntary end (guard, deadline, client crash/stop/timeout) needs it: H9
/// expects the Mac to sleep within 10 s after the client is killed. Not after an explicit
/// RELEASE (the client may be replacing C with B) or a daemon shutdown. ADR-0007.
fn sleep_after(reason: &str) -> bool {
    !matches!(reason, "released" | "shutdown")
}

impl Daemon {
    pub fn new(instance_lock: Option<std::fs::File>) -> std::io::Result<Daemon> {
        let (conf, conf_error) = match std::fs::read_to_string(dpaths::conf()) {
            Ok(t) => match DaemonConf::parse(&t) {
                Ok(c) => (Some(c), None),
                Err(e) => (None, Some(e.msg)),
            },
            Err(e) => (None, Some(format!("{}: {e}", dpaths::conf()))),
        };
        if let Some(e) = &conf_error {
            log::error(
                "conf_invalid",
                &format!("err={} grants=refused", log::field(e)),
            );
        }
        files::ensure_dir_mode(Path::new(&dpaths::run_dir()), 0o755)?;
        files::ensure_dir_mode(Path::new(&dpaths::support_dir()), 0o755)?;
        // Safe to unlink: we hold the single-instance lock, so no other daemon owns it.
        let _ = std::fs::remove_file(dpaths::sock());
        // Create the socket 0600 from the start (no window in which it is connectable by
        // others before the chmod below). Single-threaded here, so the umask is ours.
        // SAFETY: umask has no failure mode.
        let old_umask = unsafe { libc::umask(0o177) };
        let bound = UnixListener::bind(dpaths::sock());
        // SAFETY: as above.
        unsafe { libc::umask(old_umask) };
        let listener = bound?;
        // Only the allowed user (and root, which bypasses permissions) can connect:
        // other local users get EACCES from connect() and never reach the event loop.
        // getpeereid at accept stays the authorization check. Without a valid conf (or in
        // the unprivileged dev harness) the socket stays owner-only.
        // SAFETY: geteuid never fails.
        let is_root = unsafe { libc::geteuid() } == 0;
        if let (true, Some(c)) = (is_root, conf.as_ref()) {
            std::os::unix::fs::chown(dpaths::sock(), Some(c.allowed_uid), Some(0))?;
        }
        std::fs::set_permissions(dpaths::sock(), std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let kq = Kqueue::new()?;
        kq.add_read(listener.as_raw_fd(), TOK_LISTEN)?;
        for s in awake_platform::signals::HANDLED {
            kq.add_signal(s, TOK_SIGNAL)?;
        }
        kq.add_timer(TOK_TIMER, 200, TOK_TIMER)?;
        let t = now();
        Ok(Daemon {
            kq,
            listener,
            conf,
            conf_error,
            io: RealIo::new(),
            writer: Writer::new(),
            clients: HashMap::new(),
            proc_watch: HashMap::new(),
            next_client: 0,
            lease: None,
            pending: None,
            pending_cancelled: false,
            last_power: None,
            last_power_invalid: true,
            last_power_at: MonoNs::ZERO,
            thermal: Thermal::Unknown,
            thermal_unknown_since: None,
            last_1s: t,
            last_5s: MonoNs::ZERO,
            last_revoke: "none".into(),
            persisted: Tri::Unknown,
            persisted_at: None,
            status_child: None,
            status_wanted_at: None,
            listen_paused_until: None,
            unauthorized_count: 0,
            unauthorized_logged_at: None,
            refused_logged_at: None,
            _instance_lock: instance_lock,
            foreign_logged: false,
            shutting_down: None,
        })
    }

    /// Startup: the recovery path if a marker exists (grants are never resumed).
    pub fn startup(&mut self) {
        if Path::new(&dpaths::marker()).exists() {
            log::warn("startup_recovery", "marker=present");
            let ev = self.writer.start_recovery(&mut self.io);
            self.on_writer_events(ev);
        } else if crate::realio::live_sleep_disabled(&self.io.p).unwrap_or(false) {
            log::warn(
                "foreign_sleep_disabled",
                "marker=absent action=leave_untouched",
            );
            self.foreign_logged = true;
        }
        self.sample_power();
        self.thermal = self.io.p.thermal();
    }

    pub fn run(&mut self) -> i32 {
        loop {
            let events = match self.kq.wait(64, None) {
                Ok(e) => e,
                Err(e) => {
                    log::error("kevent", &log::field(&e.to_string()));
                    return 1;
                }
            };
            for ev in events {
                match (ev.udata, ev.filter) {
                    (TOK_LISTEN, _) => self.accept(),
                    (TOK_SIGNAL, _) => self.on_signal(ev.ident as i32),
                    (TOK_TIMER, _) => {
                        if let Some(code) = self.on_timer() {
                            return code;
                        }
                    }
                    (u, Filter::Read) if u >= TOK_CLIENT_BASE => {
                        self.on_readable(u - TOK_CLIENT_BASE, ev.eof)
                    }
                    (u, Filter::Write) if u >= TOK_CLIENT_BASE => self.flush(u - TOK_CLIENT_BASE),
                    (TOK_PROC, Filter::Proc) => {
                        let pid = ev.ident as i32;
                        // EV_ONESHOT: the watch is gone; drop every connection of that pid.
                        self.proc_watch.remove(&pid);
                        let ids: Vec<usize> = self
                            .clients
                            .iter()
                            .filter(|(_, c)| c.pid == pid)
                            .map(|(i, _)| *i)
                            .collect();
                        for id in ids {
                            if let Some(c) = self.clients.get_mut(&id) {
                                c.pid = -1; // watch already consumed
                            }
                            self.drop_client(id, "peer_exit");
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // ------------------------------------------------------------------ connections

    fn accept(&mut self) {
        for _ in 0..MAX_ACCEPTS_PER_WAKE {
            let (stream, _) = match self.listener.accept() {
                Ok(s) => s,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                // A peer that reset before accept, or a signal: just move on.
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::ECONNABORTED | libc::EINTR | libc::EPROTO)
                    ) =>
                {
                    continue;
                }
                Err(e) => {
                    // EMFILE and friends: the level-triggered listener would fire again
                    // at once. Pause it for a second (re-added from the timer).
                    log::error(
                        "accept",
                        &format!("err={} listener=paused_1s", log::field(&e.to_string())),
                    );
                    self.kq.del_read(self.listener.as_raw_fd());
                    self.listen_paused_until = Some(now().plus_secs(1));
                    return;
                }
            };
            let fd = stream.as_raw_fd();
            // Auth at accept, before reading anything.
            let uid = match sock::peer_uid(fd) {
                Ok(u) => u,
                Err(_) => continue,
            };
            let allowed = self.conf.as_ref().map(|c| c.allowed_uid);
            if uid != 0 && Some(uid) != allowed {
                // Rate-limited: a connect flood must not turn into a log flood (the log
                // is truncated at 1 MiB, which would erase the history).
                self.unauthorized_count += 1;
                let t = now();
                if self
                    .unauthorized_logged_at
                    .is_none_or(|l| t.since(l) >= 10 * NS_PER_SEC)
                {
                    log::warn(
                        "unauthorized",
                        &format!("uid={uid} count={}", self.unauthorized_count),
                    );
                    self.unauthorized_logged_at = Some(t);
                    self.unauthorized_count = 0;
                }
                continue; // dropped = closed
            }
            let limit = if uid == 0 {
                MAX_CONNS + ROOT_EXTRA_CONNS
            } else {
                MAX_CONNS
            };
            if self.clients.len() >= limit || self.shutting_down.is_some() {
                let t = now();
                if self
                    .refused_logged_at
                    .is_none_or(|l| t.since(l) >= 10 * NS_PER_SEC)
                {
                    log::warn("conn_refused", &format!("uid={uid} reason=limit"));
                    self.refused_logged_at = Some(t);
                }
                continue;
            }
            let pid = sock::peer_pid(fd).unwrap_or(-1);
            if stream.set_nonblocking(true).is_err() {
                continue;
            }
            sock::set_nosigpipe(fd);
            let id = self.next_client;
            self.next_client += 1;
            let tok = TOK_CLIENT_BASE + id;
            if self.kq.add_read(fd, tok).is_err() {
                continue;
            }
            if pid > 0 {
                let n = self.proc_watch.get(&pid).copied().unwrap_or(0);
                if n == 0 {
                    match self.kq.add_proc_exit(pid, TOK_PROC) {
                        Ok(()) => {}
                        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {
                            self.kq.del_read(fd);
                            continue; // already exited
                        }
                        Err(_) => {}
                    }
                }
                self.proc_watch.insert(pid, n + 1);
            }
            self.clients.insert(
                id,
                Client {
                    stream,
                    uid,
                    pid,
                    rbuf: Vec::new(),
                    wbuf: Vec::new(),
                    write_deadline: None,
                    write_armed: false,
                    hello: false,
                    hello_deadline: now().plus_ms(HELLO_DEADLINE_NS / 1_000_000),
                    close_after_flush: false,
                    last_activity: now(),
                },
            );
        }
    }

    fn on_readable(&mut self, id: usize, eof: bool) {
        let mut lines = Vec::new();
        let mut drop_reason = None;
        {
            let Some(c) = self.clients.get_mut(&id) else {
                return;
            };
            let mut buf = [0u8; 512];
            loop {
                match c.stream.read(&mut buf) {
                    Ok(0) => {
                        drop_reason = Some("eof");
                        break;
                    }
                    Ok(n) => {
                        c.rbuf.extend_from_slice(&buf[..n]);
                        if c.rbuf.len() > 4 * MAX_LINE {
                            break;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        drop_reason = Some("read_error");
                        break;
                    }
                }
            }
            while let Some(pos) = c.rbuf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = c.rbuf.drain(..=pos).collect();
                lines.push(line);
            }
            if c.rbuf.len() > MAX_LINE {
                lines.push(c.rbuf.clone()); // oversized, handled as bad_request below
                c.rbuf.clear();
            }
        }
        for raw in lines {
            // Gone, or being closed: nothing more from this client is processed.
            if self.clients.get(&id).is_none_or(|c| c.close_after_flush) {
                break;
            }
            let body = &raw[..raw.len() - usize::from(raw.last() == Some(&b'\n'))];
            if body.len() > MAX_LINE {
                self.send(id, &err_line(ErrCode::BadRequest, "line too long"));
                self.close_after_flush(id);
                break;
            }
            let line = String::from_utf8_lossy(body).into_owned();
            if let Some(c) = self.clients.get_mut(&id) {
                c.last_activity = now();
            }
            self.handle_line(id, &line);
        }
        // EOF or a read error always drops the client (any partial line is discarded):
        // the read filter is level-triggered and would otherwise spin.
        if let Some(r) = drop_reason.or(eof.then_some("eof")) {
            self.drop_client(id, r);
        }
    }

    fn send(&mut self, id: usize, line: &str) {
        let over = match self.clients.get_mut(&id) {
            Some(c) => {
                c.wbuf.extend_from_slice(line.as_bytes());
                c.wbuf.len() > MAX_WBUF
            }
            None => return,
        };
        if over {
            self.drop_client(id, "wbuf_overflow");
            return;
        }
        self.flush(id);
    }

    fn flush(&mut self, id: usize) {
        let mut done_close = false;
        let mut failed = false;
        if let Some(c) = self.clients.get_mut(&id) {
            while !c.wbuf.is_empty() {
                match c.stream.write(&c.wbuf) {
                    Ok(0) => {
                        failed = true;
                        break;
                    }
                    Ok(n) => {
                        c.wbuf.drain(..n);
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
            let fd = c.stream.as_raw_fd();
            if c.wbuf.is_empty() {
                c.write_deadline = None;
                if c.write_armed {
                    self.kq.del_write(fd);
                    c.write_armed = false;
                }
                done_close = c.close_after_flush;
            } else if !failed {
                if c.write_deadline.is_none() {
                    c.write_deadline = Some(now().plus_ms(WRITE_DEADLINE_NS / 1_000_000));
                }
                if !c.write_armed {
                    let _ = self.kq.add_write(fd, TOK_CLIENT_BASE + id);
                    c.write_armed = true;
                }
            }
        }
        if failed {
            self.drop_client(id, "write_error");
        } else if done_close {
            self.drop_client(id, "closed");
        }
    }

    fn close_after_flush(&mut self, id: usize) {
        let empty = match self.clients.get_mut(&id) {
            Some(c) => {
                if !c.close_after_flush {
                    c.close_after_flush = true;
                    // Stop reading: only the pending reply is still flushed.
                    self.kq.del_read(c.stream.as_raw_fd());
                }
                c.wbuf.is_empty()
            }
            None => return,
        };
        if empty {
            self.drop_client(id, "closed");
        }
    }

    /// Removes a client. Dropping a lease holder = release.
    fn drop_client(&mut self, id: usize, reason: &str) {
        let Some(c) = self.clients.remove(&id) else {
            return;
        };
        let fd = c.stream.as_raw_fd();
        self.kq.del_read(fd);
        if c.write_armed {
            self.kq.del_write(fd);
        }
        if c.pid > 0
            && let Some(n) = self.proc_watch.get_mut(&c.pid)
        {
            *n -= 1;
            if *n == 0 {
                self.proc_watch.remove(&c.pid);
                self.kq.del_proc(c.pid);
            }
        }
        if self.lease.as_ref().is_some_and(|l| l.client == id) {
            log::info(
                "lease_holder_gone",
                &format!("reason={reason} pid={}", c.pid),
            );
            self.end_lease(&format!("client_{reason}"), false);
        }
        if self.pending.as_ref().is_some_and(|l| l.client == id) {
            log::info("pending_holder_gone", &format!("reason={reason}"));
            self.pending_cancelled = true;
            let ev = self.writer.request_disable(&mut self.io, true);
            self.on_writer_events(ev);
        }
    }

    // ------------------------------------------------------------------ protocol

    fn handle_line(&mut self, id: usize, line: &str) {
        let req = match parse_request(line) {
            Ok(r) => r,
            Err(code) => {
                self.send(id, &err_line(code, "malformed request"));
                self.close_after_flush(id);
                return;
            }
        };
        let hello = self.clients.get(&id).is_some_and(|c| c.hello);
        if !hello {
            match req {
                Request::Hello(v) if v == PROTO_VERSION => {
                    if let Some(c) = self.clients.get_mut(&id) {
                        c.hello = true;
                    }
                    self.send(
                        id,
                        &ok_line(&format!(
                            "awaked {PROTO_VERSION} {}",
                            env!("CARGO_PKG_VERSION")
                        )),
                    );
                }
                _ => {
                    self.send(
                        id,
                        &err_line(ErrCode::BadRequest, "HELLO 1 must come first"),
                    );
                    self.close_after_flush(id);
                }
            }
            return;
        }
        match req {
            Request::Hello(_) => self.send(id, &err_line(ErrCode::BadRequest, "duplicate HELLO")),
            Request::Status => {
                self.status_wanted_at = Some(now());
                let s = self.status_line();
                self.send(id, &ok_line(&s));
            }
            Request::Grant {
                total_secs,
                min_battery,
            } => self.grant(id, total_secs, min_battery),
            Request::Modify {
                lease,
                total_secs,
                min_battery,
            } => {
                let cap = self
                    .conf
                    .as_ref()
                    .map(|c| c.max_session_secs())
                    .unwrap_or(0);
                if self.lease_lapsed(id, lease) {
                    return;
                }
                let Some(l) = self
                    .lease
                    .as_mut()
                    .filter(|l| l.id == lease && l.client == id)
                else {
                    self.send(id, &err_line(ErrCode::Expired, "no such lease"));
                    return;
                };
                if total_secs < 60 || total_secs > cap {
                    self.send(
                        id,
                        &err_line(
                            ErrCode::BadRequest,
                            &format!("total_secs must be 60..={cap}"),
                        ),
                    );
                    return;
                }
                l.deadline = now().plus_secs(total_secs);
                l.last_renew = now();
                if let Some(c) = &self.conf {
                    l.floor = c.floor_for(min_battery);
                }
                log::info(
                    "lease_modified",
                    &format!("lease={lease} secs={total_secs} floor={}", l.floor),
                );
                self.send(id, &ok_line(&total_secs.to_string()));
            }
            Request::Renew(lease) => {
                if self.lease_lapsed(id, lease) {
                    return;
                }
                let t = now();
                match self
                    .lease
                    .as_mut()
                    .filter(|l| l.id == lease && l.client == id)
                {
                    Some(l) => {
                        l.last_renew = t;
                        let rem = t.secs_until(l.deadline);
                        self.send(id, &ok_line(&rem.to_string()));
                    }
                    None => self.send(id, &err_line(ErrCode::Expired, "lease expired")),
                }
            }
            Request::Release { lease, sleep } => {
                if self
                    .lease
                    .as_ref()
                    .is_some_and(|l| l.id == lease && l.client == id)
                {
                    self.end_lease(if sleep { "released_sleep" } else { "released" }, false);
                }
                self.send(id, &ok_line(""));
            }
        }
    }

    /// A RENEW or MODIFY that arrives after the TTL or the deadline passed (but before the
    /// next 1 s tick noticed) must not revive the lease: end it now and say so.
    fn lease_lapsed(&mut self, id: usize, lease: u64) -> bool {
        let t = now();
        let ttl = self
            .conf
            .as_ref()
            .map(|c| c.lease_ttl_secs as u64 * NS_PER_SEC)
            .unwrap_or(0);
        let reason = match self
            .lease
            .as_ref()
            .filter(|l| l.id == lease && l.client == id && l.enabled)
        {
            Some(l) if t >= l.deadline => "deadline",
            Some(l) if t.since(l.last_renew) > ttl => "lease_expired",
            _ => return false,
        };
        log::warn("revoke", &format!("reason={reason} on=request"));
        self.end_lease(reason, true);
        true
    }

    fn guard_refusal(&mut self, floor: u8) -> Option<(ErrCode, String)> {
        let conf = self.conf.clone()?;
        let t = now();
        self.sample_power();
        self.thermal = self.io.p.thermal();
        let boot = self.io.p.boot_session_uuid().unwrap_or_default();
        if let Some(r) = lid_block_reason(load_cooldown().as_ref(), wall(), &boot, self.thermal) {
            return Some((ErrCode::Cooldown, r));
        }
        if self.thermal == Thermal::Unknown {
            return Some((ErrCode::GuardTelemetry, "thermal state unknown".into()));
        }
        if self.thermal.at_least(conf.thermal_cutoff) {
            return Some((
                ErrCode::GuardThermal,
                format!("thermal {} >= cutoff", self.thermal),
            ));
        }
        let p = match self.last_power {
            Some(p) if !self.last_power_invalid && t.since(p.sampled_at) < ARM_FRESH_NS => p,
            _ => {
                return Some((
                    ErrCode::GuardTelemetry,
                    "power telemetry invalid or stale".into(),
                ));
            }
        };
        if !conf.allow_battery && p.source != PowerSource::Ac {
            return Some((ErrCode::NotAllowedOnBattery, "allow_battery = false".into()));
        }
        if p.source == PowerSource::Battery {
            match p.battery_pct {
                Some(pct) if pct > floor => {}
                Some(pct) => {
                    return Some((
                        ErrCode::GuardBattery,
                        format!("battery {pct} % <= floor {floor} %"),
                    ));
                }
                None => return Some((ErrCode::GuardTelemetry, "battery level unknown".into())),
            }
        }
        None
    }

    fn grant(&mut self, id: usize, total_secs: u64, min_battery: Option<u8>) {
        let Some(conf) = self.conf.clone() else {
            let e = self.conf_error.clone().unwrap_or_default();
            self.send(
                id,
                &err_line(ErrCode::Internal, &format!("daemon config invalid: {e}")),
            );
            return;
        };
        if self.lease.is_some() || self.pending.is_some() {
            self.send(id, &err_line(ErrCode::Busy, "another lease is active"));
            return;
        }
        if !self.writer.is_idle() || self.writer.needs_fast_tick() || self.shutting_down.is_some() {
            self.send(
                id,
                &err_line(
                    ErrCode::Recovering,
                    "the SleepDisabled writer is busy, recovering, or putting the Mac to sleep",
                ),
            );
            return;
        }
        let cap = conf.max_session_secs();
        if total_secs < 60 || total_secs > cap {
            self.send(
                id,
                &err_line(
                    ErrCode::BadRequest,
                    &format!("total_secs must be 60..={cap}"),
                ),
            );
            return;
        }
        let floor = conf.floor_for(min_battery);
        if let Some((code, text)) = self.guard_refusal(floor) {
            log::info(
                "grant_refused",
                &format!("code={} why={}", code.as_str(), log::field(&text)),
            );
            self.send(id, &err_line(code, &text));
            return;
        }
        let t = now();
        let lease = Lease {
            id: clock::random_u64() >> 12,
            client: id,
            deadline: t.plus_secs(total_secs),
            last_renew: t,
            floor,
            enabled: false,
        };
        let (uid, pid) = self
            .clients
            .get(&id)
            .map(|c| (c.uid, c.pid))
            .unwrap_or((0, -1));
        let marker = CMarker {
            lease: lease.id,
            boot: self
                .io
                .p
                .boot_session_uuid()
                .unwrap_or_else(|_| "unknown".into()),
            uid,
            pid,
            granted_wall: wall(),
            deadline_mono: lease.deadline,
        };
        match self.writer.start_enable(&mut self.io, marker) {
            Ok(()) => {
                log::info(
                    "grant_enabling",
                    &format!(
                        "lease={} secs={total_secs} floor={floor} pid={pid}",
                        lease.id
                    ),
                );
                self.pending = Some(lease);
                self.pending_cancelled = false;
            }
            Err(code) => {
                if code == ErrCode::ForeignSleepDisabled && !self.foreign_logged {
                    log::warn("foreign_sleep_disabled", "action=refuse_grants");
                    self.foreign_logged = true;
                }
                self.send(id, &err_line(code, "cannot enable SleepDisabled"));
            }
        }
    }

    /// Ends the active lease: optional `EVENT revoked`, disable path, close.
    fn end_lease(&mut self, reason: &str, notify: bool) {
        let Some(l) = self.lease.take() else { return };
        log::info("lease_end", &format!("lease={} reason={reason}", l.id));
        if !reason.starts_with("released") {
            self.last_revoke = reason.to_string();
        }
        if reason == "guard_thermal" {
            let boot = self.io.p.boot_session_uuid().unwrap_or_default();
            let c = Cooldown {
                until_unix: wall() + COOLDOWN_SECS,
                boot,
            };
            let _ = files::write_durable(Path::new(&dpaths::cooldown()), &c.format(), 0o644);
        }
        let ev = self
            .writer
            .request_disable(&mut self.io, sleep_after(reason));
        self.on_writer_events(ev);
        if notify && self.clients.contains_key(&l.client) {
            self.send(l.client, &event_line("revoked", reason));
            self.close_after_flush(l.client);
        }
    }

    fn on_writer_events(&mut self, events: Vec<WriterEvent>) {
        for ev in events {
            match ev {
                WriterEvent::EnableOk => {
                    if let Some(mut l) = self.pending.take() {
                        if self.pending_cancelled || !self.clients.contains_key(&l.client) {
                            log::info("enable_ok_cancelled", &format!("lease={}", l.id));
                            let e = self.writer.request_disable(&mut self.io, false);
                            self.on_writer_events(e);
                        } else {
                            l.enabled = true;
                            l.last_renew = now();
                            self.persisted_at = None;
                            log::info("lease_granted", &format!("lease={}", l.id));
                            let (cid, lid) = (l.client, l.id);
                            self.lease = Some(l);
                            self.send(cid, &ok_line(&lid.to_string()));
                        }
                    } else if self.writer.is_enabled() {
                        // Nobody wants it any more.
                        let e = self.writer.request_disable(&mut self.io, false);
                        self.on_writer_events(e);
                    }
                }
                WriterEvent::EnableFailed(code) => {
                    log::error("enable_failed", &format!("code={}", code.as_str()));
                    if let Some(l) = self.pending.take()
                        && !self.pending_cancelled
                    {
                        self.send(l.client, &err_line(code, "enabling SleepDisabled failed"));
                    }
                }
                WriterEvent::DisableDone => {
                    log::info("disable_done", "");
                    self.persisted_at = None;
                }
                WriterEvent::DisableFailed => log::error("disable_failed", "will_retry=1"),
            }
        }
    }

    // ------------------------------------------------------------------ timers & guards

    fn sample_power(&mut self) {
        match self.io.p.power() {
            Ok(p) if p.is_valid() => {
                self.last_power = Some(p);
                self.last_power_invalid = false;
                self.last_power_at = p.sampled_at;
            }
            _ => self.last_power_invalid = true,
        }
    }

    fn on_timer(&mut self) -> Option<i32> {
        let t = now();
        // Writer: every 200 ms while transitional.
        if self.writer.needs_fast_tick() {
            let ev = self.writer.tick(&mut self.io);
            self.on_writer_events(ev);
        }
        // Client deadlines.
        let mut to_drop = Vec::new();
        for (id, c) in &self.clients {
            let holds = self.lease.as_ref().is_some_and(|l| l.client == *id)
                || self.pending.as_ref().is_some_and(|l| l.client == *id);
            if !c.hello && t >= c.hello_deadline {
                to_drop.push((*id, "hello_timeout"));
            } else if c.write_deadline.is_some_and(|d| t >= d) {
                to_drop.push((*id, "write_timeout"));
            } else if !holds && t.since(c.last_activity) >= IDLE_NS {
                to_drop.push((*id, "idle_timeout"));
            }
        }
        if self.listen_paused_until.is_some_and(|u| t >= u) {
            self.listen_paused_until = None;
            if let Err(e) = self.kq.add_read(self.listener.as_raw_fd(), TOK_LISTEN) {
                log::error("listener_resume", &log::field(&e.to_string()));
                self.listen_paused_until = Some(t.plus_secs(1));
            }
        }
        for (id, r) in to_drop {
            self.drop_client(id, r);
        }
        // Persisted cache via a non-blocking `pmset -g` (every 30 s when idle).
        self.poll_status_child(t);

        if let Some(since) = self.shutting_down {
            if (self.writer.is_idle() && !self.writer.needs_fast_tick())
                || t.since(since) >= SHUTDOWN_GRACE_NS
            {
                log::info("shutdown", &format!("writer={}", self.writer.state_name()));
                let _ = std::fs::remove_file(dpaths::sock());
                return Some(0);
            }
            return None;
        }

        if t.since(self.last_1s) < NS_PER_SEC {
            return None;
        }
        self.last_1s = t;
        let five = t.since(self.last_5s) >= 5 * NS_PER_SEC;
        if five {
            self.last_5s = t;
            self.sample_power();
        }
        self.thermal = self.io.p.thermal();
        if self.thermal == Thermal::Unknown {
            self.thermal_unknown_since.get_or_insert(t);
        } else {
            self.thermal_unknown_since = None;
        }
        let conf = self.conf.clone()?;
        let l = self.lease.as_ref()?;
        if !l.enabled {
            return None;
        }
        let mut reason: Option<&str> = None;
        if t >= l.deadline {
            reason = Some("deadline");
        } else if t.since(l.last_renew) > conf.lease_ttl_secs as u64 * NS_PER_SEC {
            reason = Some("lease_expired");
        } else if self.thermal.at_least(conf.thermal_cutoff) {
            reason = Some("guard_thermal");
        } else if self
            .thermal_unknown_since
            .is_some_and(|s| t.since(s) > STALE_NS)
            || (self.last_power_invalid && five)
            || t.since(self.last_power_at) > STALE_NS
        {
            reason = Some("guard_telemetry");
        } else if let Some(p) = self.last_power {
            if !conf.allow_battery && p.source != PowerSource::Ac {
                reason = Some("not_allowed_on_battery");
            } else if p.source == PowerSource::Battery
                && p.battery_pct.is_some_and(|pct| pct <= l.floor)
            {
                reason = Some("guard_battery");
            }
        }
        if let Some(r) = reason {
            log::warn("revoke", &format!("reason={r}"));
            self.end_lease(r, true);
        }
        None
    }

    fn poll_status_child(&mut self, t: MonoNs) {
        if let Some((c, started)) = self.status_child.as_mut() {
            let started = *started;
            match c.try_wait() {
                Ok(Some(_)) => {
                    if let Some(out) = c.output() {
                        self.persisted = if out.success() {
                            pmset::parse_sleep_disabled(&out.stdout)
                        } else {
                            Tri::Unknown
                        };
                    }
                    self.persisted_at = Some(t);
                    self.status_child = None;
                }
                Ok(None) => {
                    if t.since(started) >= STATUS_CHILD_TIMEOUT_NS {
                        c.kill();
                        self.status_child = None;
                        // Back off a full refresh period instead of respawning at once.
                        self.persisted = Tri::Unknown;
                        self.persisted_at = Some(t);
                    }
                }
                Err(_) => self.status_child = None,
            }
            return;
        }
        // Only refresh while someone is asking for STATUS (no idle process spawning).
        let wanted = self
            .status_wanted_at
            .is_some_and(|w| t.since(w) < 120 * NS_PER_SEC);
        let due = wanted
            && self
                .persisted_at
                .is_none_or(|p| t.since(p) >= 30 * NS_PER_SEC);
        if due
            && !self.writer.needs_fast_tick()
            && let Ok(c) = exec::spawn(&crate::realio::pmset_path_pub(), &["-g"], true)
        {
            self.status_child = Some((c, t));
        }
    }

    fn on_signal(&mut self, sig: i32) {
        if self.shutting_down.is_some() {
            return;
        }
        log::info("signal", &format!("sig={sig}"));
        self.shutting_down = Some(now());
        if self.lease.is_some() {
            self.end_lease("shutdown", true);
        }
        if self.pending.is_some() {
            self.pending_cancelled = true;
        }
        let ev = self.writer.request_disable(&mut self.io, false);
        self.on_writer_events(ev);
    }

    fn status_line(&self) -> String {
        let t = now();
        let live = crate::realio::live_sleep_disabled(&self.io.p)
            .map(|b| if b { "1" } else { "0" })
            .unwrap_or("?");
        let lease = self.lease.as_ref();
        let wall_now = wall();
        let boot = self.io.p.boot_session_uuid().unwrap_or_default();
        let cooldown = load_cooldown()
            .filter(|c| c.active(wall_now, &boot))
            .map(|c| c.until_unix.to_string())
            .unwrap_or_else(|| "none".into());
        let ob = |v: Option<bool>| match v {
            Some(true) => "1",
            Some(false) => "0",
            None => "na",
        };
        format!(
            "sleep_disabled_live={live} sleep_disabled_persisted={} marker={} lease={} remaining={} power={} battery={} thermal={} lid={} desktop_mode={} cooldown_until={cooldown} recovering={} last_revoke={} writer={}",
            self.persisted.as_str(),
            if Path::new(&dpaths::marker()).exists() {
                1
            } else {
                0
            },
            lease
                .map(|l| l.id.to_string())
                .unwrap_or_else(|| "none".into()),
            lease
                .map(|l| t.secs_until(l.deadline).to_string())
                .unwrap_or_else(|| "0".into()),
            self.last_power
                .map(|p| p.source.as_str())
                .unwrap_or("unknown"),
            self.last_power
                .and_then(|p| p.battery_pct)
                .map(|b| b.to_string())
                .unwrap_or_else(|| "na".into()),
            self.thermal.as_str(),
            ob(self.io.p.lid_closed()),
            ob(self.io.p.desktop_mode()),
            if self.writer.recovering() { 1 } else { 0 },
            self.last_revoke,
            self.writer.state_name(),
        )
    }
}

fn load_cooldown() -> Option<Cooldown> {
    files::read_small(Path::new(&dpaths::cooldown()))
        .ok()
        .and_then(|s| Cooldown::parse(&s))
}
