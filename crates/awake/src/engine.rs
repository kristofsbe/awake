//! The session engine (SPEC §6.3). One thread owns every session resource; the CLI, the
//! agent socket and the menu bar talk to it over `mpsc` and read an
//! `Arc<Mutex<Snapshot>>`.
//!
//! Tick: 1 s while B or C is active, 5 s otherwise (shortened to hit a deadline exactly).
//! Every tick: end condition, thermal, B re-assert + heartbeat, sleep detector. Every 5 s:
//! power, C renew. Every 20 s: renew the A assertion timeout.

use crate::bowner::{self, BOwner};
use crate::cclient::{self, CLease};
use crate::snapshot::Snapshot;
use crate::state;
use awake_core::cooldown::{Cooldown, lid_block_reason};
use awake_core::guards::{self, COOLDOWN_SECS};
use awake_core::platform::{Platform, unix_secs};
use awake_core::session::{DisplayPolicy, EndCondition, LidMode, Request, SessionSpec, build_spec};
use awake_core::sleepdet::SleepDetector;
use awake_core::time::{NS_PER_SEC, format_duration};
use awake_core::types::{AssertKind, AssertionId, LidReliability, PowerInfo, Thermal, Tri};
use awake_core::{Error, MonoNs, Result};
use awake_platform::{localtime, log, paths};
use std::ffi::OsString;
use std::io::Write as _;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Assertions are created with a 60 s timeout (action: release) and renewed every 20 s,
/// so a hung or stopped owner loses A within 60 s (SPEC §6.1).
pub const ASSERTION_TIMEOUT_S: u32 = 60;
const RENEW_EVERY_NS: u64 = 20 * NS_PER_SEC;
const FIVE_S: u64 = 5 * NS_PER_SEC;
const APP_POLL_NS: u64 = 2 * NS_PER_SEC;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `awake run`: one session, then the engine exits.
    Foreground { quiet: bool },
    /// `awake agent` / `awake menubar`: long-running, sessions come and go.
    Agent,
}

pub enum Cmd {
    Start(Request, Sender<Result<StartInfo>>),
    Stop(Sender<()>),
    DisplayOff(Sender<Result<()>>),
    Signal(i32),
    TargetExited(u64),
    ChildExited(u64, i32),
    /// Release everything and end the engine thread.
    Shutdown(Sender<()>),
    /// Refresh the snapshot now (menu opened, status asked).
    Refresh,
    /// Run one tick now (tests drive a fake clock with this).
    #[cfg_attr(not(test), allow(dead_code))]
    Tick,
}

#[derive(Clone, Debug)]
pub struct StartInfo {
    pub line: String,
}

#[derive(Clone, Debug)]
pub struct EndInfo {
    pub reason: String,
    pub exit_code: i32,
}

struct Active {
    spec: SessionSpec,
    /// The request as started (for re-applying toggles; see [`current_request`]).
    req: Option<Request>,
    generation: u64,
    started: MonoNs,
    a: AssertionId,
    a_display: Option<AssertionId>,
    b: Option<BOwner>,
    c: Option<CLease>,
    sleep: SleepDetector,
    last_power_valid: Option<PowerInfo>,
    last_power_invalid: bool,
    thermal: Thermal,
    thermal_unknown_since: Option<MonoNs>,
    last_a_renew: MonoNs,
    last_5s: MonoNs,
    last_app_poll: MonoNs,
    warning: Option<String>,
}

struct ChildCtl {
    pid: i32,
    generation: u64,
}

#[derive(PartialEq, Eq)]
enum Flow {
    Continue,
    Exit,
}

pub struct Engine {
    p: Arc<dyn Platform>,
    mode: Mode,
    tx: Sender<Cmd>,
    rx: Receiver<Cmd>,
    snap: Arc<Mutex<Snapshot>>,
    active: Option<Active>,
    generation: u64,
    /// The generation of the active session (0 = none), shared with PID watcher threads
    /// so a stopped or replaced session's watcher exits instead of leaking.
    watch_gen: Arc<std::sync::atomic::AtomicU64>,
    done: Option<Sender<EndInfo>>,
    child: Option<ChildCtl>,
    /// In `-- CMD` mode a guard trip ends the session but the child keeps running.
    tripped_while_child: Option<String>,
    last_end: Option<String>,
    sensors_at: Option<MonoNs>,
    persisted: (Tri, Option<MonoNs>),
    b_unavailable: (Option<String>, Option<MonoNs>),
    sensors: Sensors,
}

#[derive(Default, Clone)]
struct Sensors {
    power: Option<PowerInfo>,
    thermal: Option<Thermal>,
    lid_closed: Option<bool>,
    desktop_mode: Option<bool>,
    sleep_disabled_live: Option<bool>,
}

/// Handle used by the CLI, agent and menu bar.
#[derive(Clone)]
pub struct EngineHandle {
    pub tx: Sender<Cmd>,
    pub snap: Arc<Mutex<Snapshot>>,
}

impl EngineHandle {
    pub fn start(&self, req: Request) -> Result<StartInfo> {
        let (rtx, rrx) = channel();
        self.tx
            .send(Cmd::Start(req, rtx))
            .map_err(|_| Error::internal("engine stopped"))?;
        rrx.recv().map_err(|_| Error::internal("engine stopped"))?
    }
    pub fn stop(&self) {
        let (rtx, rrx) = channel();
        if self.tx.send(Cmd::Stop(rtx)).is_ok() {
            let _ = rrx.recv_timeout(Duration::from_secs(20));
        }
    }
    pub fn display_off(&self) -> Result<()> {
        let (rtx, rrx) = channel();
        self.tx
            .send(Cmd::DisplayOff(rtx))
            .map_err(|_| Error::internal("engine stopped"))?;
        rrx.recv().map_err(|_| Error::internal("engine stopped"))?
    }
    pub fn shutdown(&self) {
        let (rtx, rrx) = channel();
        if self.tx.send(Cmd::Shutdown(rtx)).is_ok() {
            let _ = rrx.recv_timeout(Duration::from_secs(20));
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        self.snap.lock().map(|s| s.clone()).unwrap_or_default()
    }
    pub fn refresh(&self) {
        let _ = self.tx.send(Cmd::Refresh);
    }
}

/// Spawns the engine thread. In foreground mode, the final [`EndInfo`] arrives on the
/// returned receiver.
pub fn spawn(
    p: Arc<dyn Platform>,
    mode: Mode,
) -> (EngineHandle, Receiver<EndInfo>, std::thread::JoinHandle<()>) {
    let (tx, rx) = channel();
    let (dtx, drx) = channel();
    let snap = Arc::new(Mutex::new(Snapshot::default()));
    let engine = Engine {
        p,
        mode,
        tx: tx.clone(),
        rx,
        snap: snap.clone(),
        active: None,
        generation: 0,
        watch_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        done: Some(dtx),
        child: None,
        tripped_while_child: None,
        last_end: None,
        sensors_at: None,
        persisted: (Tri::Unknown, None),
        b_unavailable: (None, None),
        sensors: Sensors::default(),
    };
    let h = std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || engine.run())
        .expect("spawn engine thread");
    (EngineHandle { tx, snap }, drx, h)
}

fn exit_code_for(reason: &str) -> i32 {
    match reason {
        "deadline" | "stopped" | "pid_exited" | "app_exited" | "replaced" => 0,
        r if r.starts_with("guard_") || r == "cooldown" => 3,
        r if r.starts_with("revoked:") => cclient::revoke_exit_code(&r["revoked:".len()..]),
        "interrupted" => 130,
        "terminated" => 143,
        "hangup" => 129,
        _ => 1,
    }
}

fn status_exit_code(raw: i32) -> i32 {
    if libc::WIFEXITED(raw) {
        libc::WEXITSTATUS(raw)
    } else if libc::WIFSIGNALED(raw) {
        128 + libc::WTERMSIG(raw)
    } else {
        1
    }
}

/// SIGINT typed at the terminal already reached the child (same foreground process
/// group); forwarding it again would deliver it twice. See ADR-0004.
fn should_forward(sig: i32) -> bool {
    if sig != libc::SIGINT {
        return true;
    }
    // SAFETY: plain queries.
    let (fg, me) = unsafe { (libc::tcgetpgrp(0), libc::getpgrp()) };
    !(fg > 0 && fg == me)
}

impl Engine {
    fn print(&self, msg: &str) {
        if let Mode::Foreground { quiet: false } = self.mode {
            // Never panic on a dead stderr (closed pipe or terminal): that would end
            // the session early.
            let _ = writeln!(std::io::stderr(), "{msg}");
        }
    }

    fn run(mut self) {
        let mut next_tick = Instant::now();
        loop {
            let now_i = Instant::now();
            let mut wait = next_tick.saturating_duration_since(now_i);
            // Wake exactly at a deadline rather than up to a tick late.
            if let Some(a) = &self.active
                && let Some(d) = a.spec.effective_deadline()
            {
                let left = Duration::from_nanos(d.0.saturating_sub(self.p.mono_now().0));
                wait = wait.min(left);
            }
            // A due tick runs before any queued command: a steady stream of requests
            // (STATUS refreshes) must never postpone deadlines, guards or A renewals.
            if wait.is_zero() {
                if self.tick() == Flow::Exit {
                    return;
                }
                let tick = match &self.active {
                    Some(a) if a.spec.lid.is_lid() => Duration::from_secs(1),
                    // `--app` is polled every 2 s (SPEC §6.1).
                    Some(a) if matches!(a.spec.end, EndCondition::AppName(_)) => {
                        Duration::from_secs(2)
                    }
                    _ => Duration::from_secs(5),
                };
                next_tick = Instant::now() + tick;
                continue;
            }
            match self.rx.recv_timeout(wait) {
                Ok(cmd) => {
                    if self.handle(cmd) == Flow::Exit {
                        return;
                    }
                    // A lid session just started from an idle (5 s) cadence: tick within 1 s.
                    if self.active.as_ref().is_some_and(|a| a.spec.lid.is_lid()) {
                        next_tick = next_tick.min(Instant::now() + Duration::from_secs(1));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.end_session("stopped");
                    return;
                }
            }
        }
    }

    fn handle(&mut self, cmd: Cmd) -> Flow {
        match cmd {
            Cmd::Start(req, reply) => {
                let r = self.start(req);
                let failed = r.is_err();
                // Publish first: whoever gets the reply must already see the session
                // (the headless agent's idle exit reads the snapshot).
                self.publish();
                let _ = reply.send(r);
                if failed && matches!(self.mode, Mode::Foreground { .. }) && self.active.is_none() {
                    return Flow::Exit;
                }
                Flow::Continue
            }
            Cmd::Stop(reply) => {
                self.end_session("stopped");
                self.publish();
                let _ = reply.send(());
                self.foreground_done("stopped", 0)
            }
            Cmd::DisplayOff(reply) => {
                let _ = reply.send(self.p.display_sleep_now());
                Flow::Continue
            }
            Cmd::Signal(sig) => {
                if let Some(c) = &self.child {
                    if should_forward(sig) {
                        // SAFETY: signalling our own child.
                        unsafe { libc::kill(c.pid, sig) };
                    }
                    log::info("signal_forwarded", &format!("sig={sig} pid={}", c.pid));
                    return Flow::Continue;
                }
                let reason = match sig {
                    libc::SIGINT => "interrupted",
                    libc::SIGTERM => "terminated",
                    _ => "hangup",
                };
                self.end_session(reason);
                self.publish();
                match self.mode {
                    Mode::Foreground { .. } => self.foreground_done(reason, exit_code_for(reason)),
                    Mode::Agent => Flow::Exit,
                }
            }
            Cmd::TargetExited(g) => {
                if self.active.as_ref().is_some_and(|a| a.generation == g) {
                    self.finish("pid_exited")
                } else {
                    Flow::Continue
                }
            }
            Cmd::ChildExited(g, raw) => {
                if self.child.as_ref().is_some_and(|c| c.generation == g) {
                    self.child = None;
                    let code = status_exit_code(raw);
                    log::info("command_exited", &format!("code={code}"));
                    self.end_session("command_exited");
                    self.publish();
                    let reason = self
                        .tripped_while_child
                        .take()
                        .unwrap_or_else(|| "command_exited".into());
                    return self.foreground_done(&reason, code);
                }
                Flow::Continue
            }
            Cmd::Shutdown(reply) => {
                self.end_session("stopped");
                self.publish();
                let _ = reply.send(());
                Flow::Exit
            }
            Cmd::Refresh => {
                self.sensors_at = None;
                self.publish();
                Flow::Continue
            }
            Cmd::Tick => self.tick(),
        }
    }

    fn foreground_done(&mut self, reason: &str, code: i32) -> Flow {
        if let Mode::Foreground { .. } = self.mode {
            if self.child.is_some() {
                return Flow::Continue;
            }
            if let Some(d) = self.done.take() {
                let _ = d.send(EndInfo {
                    reason: reason.to_string(),
                    exit_code: code,
                });
            }
            return Flow::Exit;
        }
        Flow::Continue
    }

    /// Ends the session for `reason` and, in foreground mode, finishes the process
    /// (unless a `-- CMD` child is still running).
    fn finish(&mut self, reason: &str) -> Flow {
        let code = exit_code_for(reason);
        self.end_session(reason);
        self.publish();
        if self.child.is_some() {
            self.print(&format!(
                "awake: session ended ({reason}); the command keeps running"
            ));
            self.tripped_while_child = Some(reason.to_string());
            return Flow::Continue;
        }
        self.foreground_done(reason, code)
    }

    fn start(&mut self, req: Request) -> Result<StartInfo> {
        if self.child.is_some() {
            return Err(Error::busy("a command session is running"));
        }
        let p = self.p.clone();
        let now = p.mono_now();
        let wall = unix_secs(p.wall_now());
        let spec = build_spec(&req, now, wall)?;

        match &spec.end {
            EndCondition::Pid(pid) if !p.process_alive(*pid) => {
                return Err(Error::usage(format!("no such process: PID {pid}")));
            }
            EndCondition::AppName(n) if p.find_process(n).is_empty() => {
                return Err(Error::usage(format!("no running process named '{n}'")));
            }
            _ => {}
        }

        let prev_has_b = self.active.as_ref().is_some_and(|a| a.b.is_some());
        if spec.lid.is_lid() {
            let boot = p.boot_session_uuid().unwrap_or_default();
            if let Some(r) =
                lid_block_reason(state::load_cooldown().as_ref(), wall, &boot, p.thermal())
            {
                return Err(Error::cooldown(r));
            }
            if spec.lid == LidMode::Clamshell && !prev_has_b {
                if let Some((_, msg)) = bowner::unavailable_reason() {
                    return Err(Error::unavailable(msg));
                }
                if state::load_state().lid_reliability == LidReliability::Unreliable {
                    log::warn("b_unreliable_start", "");
                    self.print("awake: warning: lid mode B was unreliable before on this Mac; consider `awake --lid --no-sleep`");
                }
            }
        }

        let power = p.power().ok();
        let thermal = p.thermal();
        if let Err(t) = guards::arm_check(&spec.guards, power.as_ref(), thermal, now) {
            return Err(Error::guard(format!(
                "refusing to start: {} ({})",
                t.describe(),
                t.reason()
            )));
        }

        let mut prev = self.active.take();
        let mut active = match self.arm(&spec, req.min_battery, &mut prev, now, power) {
            Ok(a) => a,
            Err(e) => {
                self.active = prev;
                return Err(e);
            }
        };
        if let Some(old) = prev {
            // Clearing SleepDisabled does not re-evaluate clamshell sleep: if the new
            // session cannot hold a closed lid, the daemon sleeps after the verified clear.
            self.release(old, false, !spec.lid.is_lid());
        }
        active.req = Some(req.clone());
        self.active = Some(active);

        // Watchers and the command child.
        let generation = self.generation;
        self.watch_gen
            .store(generation, std::sync::atomic::Ordering::SeqCst);
        match spec.end.clone() {
            EndCondition::Pid(pid) => {
                let tx = self.tx.clone();
                let watch_gen = self.watch_gen.clone();
                let spawned =
                    std::thread::Builder::new()
                        .name("pid-watch".into())
                        .spawn(move || {
                            let still_wanted = || {
                                watch_gen.load(std::sync::atomic::Ordering::SeqCst) == generation
                            };
                            if awake_platform::kq::wait_pid_exit_while(pid, still_wanted)
                                .unwrap_or(true)
                            {
                                let _ = tx.send(Cmd::TargetExited(generation));
                            }
                        });
                if let Err(e) = spawned {
                    self.end_session("watcher_failed");
                    return Err(Error::internal(format!("cannot watch PID {pid}: {e}")));
                }
            }
            EndCondition::Command(argv) => {
                if let Err(e) = self.spawn_child(&argv, generation) {
                    self.end_session("command_failed");
                    return Err(e);
                }
            }
            _ => {}
        }

        if spec.display == DisplayPolicy::OffNow
            && let Err(e) = p.display_sleep_now()
        {
            self.print(&format!(
                "awake: warning: could not turn the display off: {e}"
            ));
            log::warn("display_off_failed", &log::field(&e.msg));
        }

        let line = crate::cli::start_line(
            &spec.end_desc,
            spec.display,
            spec.lid,
            spec.end_wall_unix,
            |w| localtime::hm_string(w as i64),
        );
        log::info(
            "session_start",
            &format!(
                "end={} display={} lid={}",
                log::field(&spec.end_desc),
                spec.display.as_str(),
                spec.lid.as_str()
            ),
        );
        if let Some(w) = guards::warning(&spec.guards, power.as_ref(), thermal) {
            self.print(&format!("awake: warning: {w}"));
        }
        self.sensors_at = None;
        Ok(StartInfo { line })
    }

    fn spawn_child(&mut self, argv: &[OsString], generation: u64) -> Result<()> {
        use std::os::unix::process::CommandExt;
        use std::os::unix::process::ExitStatusExt;
        let mut cmd = std::process::Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        // The engine blocks SIGINT/SIGTERM/SIGHUP in every thread; the child must start
        // with them unblocked or it could not be interrupted.
        // SAFETY: pthread_sigmask is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                    libc::sigaddset(&mut set, s);
                }
                libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
                Ok(())
            });
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::usage(format!("cannot run {}: {e}", argv[0].to_string_lossy())))?;
        let pid = child.id() as i32;
        self.child = Some(ChildCtl { pid, generation });
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("child-wait".into())
            .spawn(move || {
                let raw = child.wait().map(|s| s.into_raw()).unwrap_or(1 << 8);
                let _ = tx.send(Cmd::ChildExited(generation, raw));
            })
            .map_err(|e| Error::internal(e.to_string()))?;
        log::info("command_started", &format!("pid={pid}"));
        Ok(())
    }

    /// Acquires everything for `spec`, reusing B or C from `prev` where the replacement
    /// rules say so (SPEC §4.1). On failure, everything acquired here is rolled back and
    /// `prev` is left as it was.
    fn arm(
        &mut self,
        spec: &SessionSpec,
        user_min_battery: Option<u8>,
        prev: &mut Option<Active>,
        now: MonoNs,
        power: Option<PowerInfo>,
    ) -> Result<Active> {
        let p = self.p.clone();
        let name = format!("awake: {}", spec.end_desc);
        let a = p.assertion_acquire(
            AssertKind::PreventUserIdleSystemSleep,
            &name,
            ASSERTION_TIMEOUT_S,
        )?;
        let a_display = if spec.display == DisplayPolicy::KeepOn {
            match p.assertion_acquire(
                AssertKind::PreventUserIdleDisplaySleep,
                &name,
                ASSERTION_TIMEOUT_S,
            ) {
                Ok(id) => Some(id),
                Err(e) => {
                    let _ = p.assertion_release(a);
                    return Err(e);
                }
            }
        } else {
            None
        };
        let rollback_a = |p: &Arc<dyn Platform>| {
            if let Some(d) = a_display {
                let _ = p.assertion_release(d);
            }
            let _ = p.assertion_release(a);
        };

        let mut b = None;
        if spec.lid == LidMode::Clamshell {
            if let Some(old) = prev.as_mut().and_then(|o| o.b.take()) {
                b = Some(old); // B → B: the bit is never cleared in between.
            } else {
                match BOwner::arm(&*p) {
                    Ok(o) => b = Some(o),
                    Err(e) => {
                        rollback_a(&p);
                        return Err(e);
                    }
                }
            }
        }

        let mut c = None;
        if spec.lid == LidMode::NoSleep {
            let total = now
                .secs_until(spec.effective_deadline().unwrap_or(now.plus_secs(60)))
                .max(60);
            if let Some(mut old) = prev.as_mut().and_then(|o| o.c.take()) {
                // C → C: MODIFY, so SleepDisabled is never cleared in between.
                match old.modify(total, user_min_battery) {
                    Ok(()) => c = Some(old),
                    Err(e) => {
                        if let Some(pv) = prev.as_mut() {
                            pv.c = Some(old);
                        }
                        rollback_a(&p);
                        return Err(e);
                    }
                }
            } else {
                match CLease::grant(total, user_min_battery) {
                    Ok(l) => c = Some(l),
                    Err(e) => {
                        rollback_a(&p);
                        return Err(e);
                    }
                }
            }
        }

        self.generation += 1;
        let valid_power = power.filter(|pi| pi.is_valid());
        Ok(Active {
            spec: spec.clone(),
            generation: self.generation,
            started: now,
            req: None,
            a,
            a_display,
            b,
            c,
            sleep: SleepDetector::new(p.mono_now(), p.uptime_now()),
            last_power_valid: valid_power,
            last_power_invalid: false,
            thermal: p.thermal(),
            thermal_unknown_since: None,
            last_a_renew: now,
            last_5s: now,
            last_app_poll: now,
            warning: None,
        })
    }

    /// Releases a session's resources: lid mechanism first, then A. `final_release`
    /// enables the belt-and-braces sleep-now after a B release with the lid closed.
    /// `c_sleep`: ask the daemon for `sleepnow` after it has verifiably cleared
    /// `SleepDisabled` (a client-side sleep-now would race the asynchronous clear and be
    /// refused). The daemon checks the lid itself. ADR-0007.
    fn release(&mut self, mut a: Active, final_release: bool, c_sleep: bool) {
        let p = self.p.clone();
        let had_b = a.b.is_some();
        if let Some(b) = a.b.take() {
            b.release(&*p);
        }
        if let Some(c) = a.c.take() {
            c.release(c_sleep);
        }
        if let Some(d) = a.a_display.take() {
            let _ = p.assertion_release(d);
        }
        let _ = p.assertion_release(a.a);

        if final_release && had_b && p.lid_closed() == Some(true) && p.desktop_mode() != Some(true)
        {
            // The kernel should sleep by itself now; if it has not within 10 s, ask.
            let det = SleepDetector::new(p.mono_now(), p.uptime_now());
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut slept = false;
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(500));
                if det.slept_since_start(p.mono_now(), p.uptime_now()) {
                    slept = true;
                    break;
                }
                if p.lid_closed() != Some(true) || p.desktop_mode() == Some(true) {
                    break;
                }
            }
            if !slept && p.lid_closed() == Some(true) && p.desktop_mode() != Some(true) {
                log::warn("b_release_sleepnow", "reason=not_slept_within_10s");
                let _ = p.sleep_now();
            }
        }
    }

    fn end_session(&mut self, reason: &str) {
        let Some(a) = self.active.take() else { return };
        self.watch_gen.store(0, std::sync::atomic::Ordering::SeqCst);
        let lid = a.spec.lid;
        let duration = self.p.mono_now().secs_since(a.started);
        let sleeps = a.sleep.events;
        self.release(a, true, true);
        if reason == "guard_thermal" || reason == "revoked:guard_thermal" {
            let boot = self.p.boot_session_uuid().unwrap_or_default();
            let until = unix_secs(self.p.wall_now()) + COOLDOWN_SECS;
            state::save_cooldown(&Cooldown {
                until_unix: until,
                boot,
            });
            log::warn("cooldown_set", &format!("until={until}"));
        }
        log::info(
            "session_end",
            &format!(
                "reason={reason} lid={} secs={duration} unexpected_sleeps={sleeps}",
                lid.as_str()
            ),
        );
        self.last_end = Some(reason.to_string());
    }

    fn tick(&mut self) -> Flow {
        let p = self.p.clone();
        let now = p.mono_now();
        let mode = self.mode;
        let Some(a) = self.active.as_mut() else {
            self.publish();
            return Flow::Continue;
        };
        let mut end: Option<String> = None;

        if let Some(d) = a.spec.effective_deadline()
            && now >= d
        {
            end = Some("deadline".into());
        }
        if end.is_none()
            && let EndCondition::AppName(n) = &a.spec.end
            && now.since(a.last_app_poll) >= APP_POLL_NS
        {
            a.last_app_poll = now;
            if p.find_process(n).is_empty() {
                end = Some("app_exited".into());
            }
        }

        // Thermal, every tick.
        let th = p.thermal();
        a.thermal = th;
        if th == Thermal::Unknown {
            a.thermal_unknown_since.get_or_insert(now);
        } else {
            a.thermal_unknown_since = None;
        }
        if end.is_none()
            && let Some(t) = guards::tick_thermal(&a.spec.guards, th, a.thermal_unknown_since, now)
        {
            end = Some(t.reason().into());
        }

        // B: unconditional re-assert + heartbeat.
        if let Some(b) = a.b.as_mut() {
            if let Err(e) = b.reassert(&*p) {
                log::error("b_reassert_failed", &log::field(&e.msg));
            }
            b.heartbeat(p.uptime_now());
        }

        // Sleep detector.
        if let Some(slept) = a.sleep.check(p.mono_now(), p.uptime_now()) {
            let secs = slept / NS_PER_SEC;
            log::warn(
                "unexpected_sleep",
                &format!("secs={secs} lid={}", a.spec.lid.as_str()),
            );
            if a.b.is_some() {
                let msg = format!(
                    "B failed: system slept at {} for {}",
                    localtime::rfc3339_now(),
                    format_duration(secs)
                );
                log::error("b_failed", &log::field(&msg));
                state::mark_unreliable(&msg);
            }
        }

        // Every 5 s: power, C renew, warnings.
        if now.since(a.last_5s) >= FIVE_S {
            a.last_5s = now;
            match p.power() {
                Ok(pi) if pi.is_valid() => {
                    a.last_power_valid = Some(pi);
                    a.last_power_invalid = false;
                }
                _ => a.last_power_invalid = true,
            }
            if end.is_none()
                && let Some(t) = guards::tick_power(
                    &a.spec.guards,
                    a.last_power_valid.as_ref(),
                    a.last_power_invalid,
                    now,
                )
            {
                end = Some(t.reason().into());
            }
            if end.is_none()
                && let Some(c) = a.c.as_mut()
                && let Err(e) = c.renew()
            {
                let r = c.poll_revoked().unwrap_or_else(|| e.msg.clone());
                end = Some(format!("revoked:{r}"));
            }
            let w = guards::warning(&a.spec.guards, a.last_power_valid.as_ref(), th);
            if w != a.warning {
                if let (Some(text), Mode::Foreground { quiet: false }) = (&w, mode) {
                    let _ = writeln!(std::io::stderr(), "awake: warning: {text}");
                }
                a.warning = w;
            }
        }
        if end.is_none()
            && let Some(c) = a.c.as_mut()
            && let Some(r) = c.poll_revoked()
        {
            end = Some(format!("revoked:{r}"));
        }

        // Every 20 s: renew the assertion timeouts (re-acquire if powerd dropped them).
        if now.since(a.last_a_renew) >= RENEW_EVERY_NS {
            a.last_a_renew = now;
            let name = format!("awake: {}", a.spec.end_desc);
            if p.assertion_renew(a.a, ASSERTION_TIMEOUT_S).is_err() {
                log::warn("assertion_renew_failed", "kind=system");
                if let Ok(id) = p.assertion_acquire(
                    AssertKind::PreventUserIdleSystemSleep,
                    &name,
                    ASSERTION_TIMEOUT_S,
                ) {
                    a.a = id;
                }
            }
            if let Some(d) = a.a_display
                && p.assertion_renew(d, ASSERTION_TIMEOUT_S).is_err()
                && let Ok(id) = p.assertion_acquire(
                    AssertKind::PreventUserIdleDisplaySleep,
                    &name,
                    ASSERTION_TIMEOUT_S,
                )
            {
                a.a_display = Some(id);
            }
        }

        if let Some(r) = end {
            if r.starts_with("guard_") || r.starts_with("revoked:") {
                log::warn("guard_trip", &format!("reason={r}"));
                self.print(&format!("awake: {}", describe_end(&r)));
            }
            return self.finish(&r);
        }
        self.publish();
        Flow::Continue
    }

    /// Updates sensor readings (rate-limited) and publishes the snapshot.
    fn publish(&mut self) {
        let p = self.p.clone();
        let now = p.mono_now();
        let is_agent = self.mode == Mode::Agent;
        let refresh = self.sensors_at.is_none_or(|t| now.since(t) >= FIVE_S);
        if refresh {
            self.sensors_at = Some(now);
            self.sensors.power = p.power().ok();
            self.sensors.thermal = Some(p.thermal());
            self.sensors.lid_closed = p.lid_closed();
            self.sensors.desktop_mode = p.desktop_mode();
            self.sensors.sleep_disabled_live = p.sleep_disabled_live().ok();
        }
        if is_agent {
            let every = if self.active.is_some() { 60 } else { 600 } * NS_PER_SEC;
            if self.persisted.1.is_none_or(|t| now.since(t) >= every) {
                self.persisted = (
                    p.sleep_disabled_persisted().unwrap_or(Tri::Unknown),
                    Some(now),
                );
            }
            if self
                .b_unavailable
                .1
                .is_none_or(|t| now.since(t) >= 60 * NS_PER_SEC)
            {
                self.b_unavailable = (bowner::unavailable_reason().map(|(_, m)| m), Some(now));
            }
        }
        let wall = unix_secs(p.wall_now());
        let boot = p.boot_session_uuid().unwrap_or_default();
        let cooldown_secs = state::load_cooldown()
            .filter(|c| c.active(wall, &boot))
            .map(|c| c.until_unix - wall);
        let lid_unreliable = state::load_state().lid_reliability == LidReliability::Unreliable;

        let mut s = Snapshot {
            power_source: self
                .sensors
                .power
                .map(|pi| pi.source.as_str().to_string())
                .unwrap_or_else(|| "unknown".into()),
            battery_pct: self.sensors.power.and_then(|pi| pi.battery_pct),
            thermal: self
                .sensors
                .thermal
                .unwrap_or(Thermal::Unknown)
                .as_str()
                .to_string(),
            lid_closed: self.sensors.lid_closed,
            desktop_mode: self.sensors.desktop_mode,
            sleep_disabled_live: self.sensors.sleep_disabled_live,
            sleep_disabled_persisted: self.persisted.0.as_str().to_string(),
            last_end: self.last_end.clone(),
            cooldown_secs,
            lid_unreliable,
            b_unavailable: self.b_unavailable.0.clone(),
            daemon_installed: std::path::Path::new(paths::DAEMON_PLIST).exists(),
            child_pid: self.child.as_ref().map(|c| c.pid),
            ..Default::default()
        };
        if let Some(a) = &self.active {
            s.active = true;
            s.end_desc = a.spec.end_desc.clone();
            s.display = a.spec.display.as_str().to_string();
            s.lid = a.spec.lid.as_str().to_string();
            s.remaining_secs = a.spec.effective_deadline().map(|d| now.secs_until(d));
            s.end_wall = a.spec.end_wall_unix;
            s.mechanism = match a.spec.lid {
                LidMode::Off => "A",
                LidMode::Clamshell => "A+B",
                LidMode::NoSleep => "A+C",
            }
            .to_string();
            s.warning = a.warning.clone();
            s.b_asserted = a.b.is_some();
            s.c_lease = a.c.as_ref().map(|c| c.lease);
            s.request = a.req.clone();
            s.request_deadline = a.spec.effective_deadline();
            s.request_max_deadline = a
                .req
                .as_ref()
                .and_then(|r| r.max_secs)
                .map(|m| a.started.plus_secs(m));
            s.unexpected_sleeps = a.sleep.events;
        } else {
            s.display = DisplayPolicy::MaySleep.as_str().to_string();
            s.lid = LidMode::Off.as_str().to_string();
        }
        if let Ok(mut g) = self.snap.lock() {
            *g = s;
        }
    }
}

/// The active session as a request that, started now, ends no later than the running
/// one: every deadline and cap (`-t`, `--until`, `--max`, the lid cap) becomes the time
/// left on the monotonic clock. Re-applying a toggle can therefore never extend the
/// session, also not when the wall clock moves.
///
/// Evaluated when the toggle is clicked (not when the snapshot was published), with the
/// session's absolute monotonic deadline from the snapshot.
#[cfg(any(feature = "menubar", test))]
pub fn current_request(
    orig: &Request,
    deadline: Option<MonoNs>,
    max_deadline: Option<MonoNs>,
    now: MonoNs,
    wall_now: u64,
) -> Request {
    use awake_core::session::EndRequest;

    let mut r = orig.clone();
    if let Some(d) = deadline {
        // Rounded down: re-applying must not add even a fraction of a second.
        let left = (d.0.saturating_sub(now.0) / NS_PER_SEC).max(1);
        match r.end {
            EndRequest::Pid(_) | EndRequest::App(_) | EndRequest::Command(_) => {
                r.deadline = Some(EndRequest::For(left))
            }
            // Keep an `Until`'s wording (the menu's "until stopped"), re-anchored on the
            // time left rather than the original wall time.
            EndRequest::Until { ref desc, .. } => {
                r.end = EndRequest::Until {
                    wall_unix: wall_now + left,
                    desc: desc.clone(),
                };
                r.deadline = None;
            }
            _ => {
                r.end = EndRequest::For(left);
                r.deadline = None;
            }
        }
        // The user may extend a timer up to --max. Keep the two clocks separate.
        if let Some(cap) = max_deadline {
            r.max_secs = Some((cap.since(now) / NS_PER_SEC).max(60));
        }
    }
    r
}

pub fn describe_end(reason: &str) -> String {
    match reason {
        "guard_battery" => "guard tripped: battery at or below the floor (guard_battery)".into(),
        "guard_thermal" => "guard tripped: thermal pressure at or above the cutoff (guard_thermal); lid modes cool down for 5 min".into(),
        "guard_telemetry" => "guard tripped: power or thermal telemetry invalid or stale (guard_telemetry)".into(),
        r if r.starts_with("revoked:") => format!("awaked revoked the lease ({})", &r["revoked:".len()..]),
        r => format!("ended ({r})"),
    }
}
