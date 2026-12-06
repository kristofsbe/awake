//! The single serialized `SleepDisabled` writer (SPEC §8.3). It never blocks: `pmset`
//! children are spawned and then polled from the daemon's tick (every 200 ms), and every
//! child has a 5 s timeout after which it is killed.
//!
//! States: `Idle | Enabling | Enabled | Disabling | Recovering` (the latter being a
//! disable that failed at least once, or the startup recovery path). While the writer is
//! not `Idle`, new grants get `ERR recovering`.

use crate::Result;
use crate::cmarker::CMarker;
use crate::daemon_proto::ErrCode;
use crate::pmset::parse_sleep_disabled;
use crate::time::{MonoNs, NS_PER_SEC};
use crate::types::Tri;

pub const CHILD_TIMEOUT_NS: u64 = 5 * NS_PER_SEC;
pub const VERIFY_WINDOW_NS: u64 = 2 * NS_PER_SEC;
pub const RETRY_BASE_SECS: u64 = 5;
pub const RETRY_MAX_SECS: u64 = 60;
/// A failed `pmset sleepnow` (spawn error, non-zero exit, timeout) is retried this many
/// times, 2 s apart, while the lid is still closed.
pub const SLEEPNOW_ATTEMPTS: u32 = 3;
pub const SLEEPNOW_RETRY_NS: u64 = 2 * NS_PER_SEC;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PmsetCmd {
    /// `pmset -a disablesleep 1|0`
    DisableSleep(bool),
    /// `pmset -g` (stdout captured)
    Get,
    /// `pmset sleepnow`
    SleepNow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildOutcome {
    pub success: bool,
    pub stdout: String,
}

/// Side effects the writer needs. Implemented by the daemon (real) and by tests (fake).
pub trait WriterIo {
    type Child: Copy + Eq + std::fmt::Debug;
    fn now(&self) -> MonoNs;
    fn sleep_disabled_live(&mut self) -> Result<bool>;
    /// Write + fsync the file and its directory.
    fn write_marker(&mut self, m: &CMarker) -> Result<()>;
    /// Unlink + fsync the directory. Missing file is success.
    fn remove_marker(&mut self) -> Result<()>;
    fn spawn(&mut self, cmd: PmsetCmd) -> Result<Self::Child>;
    /// Non-blocking: `Some` once the child has exited (and been reaped).
    fn poll_child(&mut self, c: Self::Child) -> Option<ChildOutcome>;
    /// SIGKILL and reap.
    fn kill_child(&mut self, c: Self::Child);
    /// Lid closed and `DesktopMode != true`.
    fn lid_should_sleep(&mut self) -> bool;
    fn log(&mut self, level: &str, msg: &str);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriterEvent {
    EnableOk,
    EnableFailed(ErrCode),
    DisableDone,
    /// A disable attempt failed; the writer retries with backoff and reports
    /// `recovering=1`.
    DisableFailed,
}

#[derive(Clone, Debug)]
enum Phase<C> {
    Idle,
    EnPrecheck {
        child: C,
        started: MonoNs,
        marker: CMarker,
    },
    EnSetting {
        child: C,
        started: MonoNs,
    },
    EnVerify {
        until: MonoNs,
    },
    Enabled,
    DisSetting {
        child: C,
        started: MonoNs,
    },
    DisVerifyLive {
        until: MonoNs,
    },
    DisGetting {
        child: C,
        started: MonoNs,
    },
    RetryWait {
        at: MonoNs,
    },
}

#[derive(Debug)]
pub struct Writer<C> {
    phase: Phase<C>,
    sleep_after: bool,
    attempt: u32,
    disable_queued: Option<bool>,
    sleeper: Option<(C, MonoNs)>,
    /// `(attempts made, next attempt at)` while a sleep-now is still owed.
    sleep_owed: Option<(u32, MonoNs)>,
    startup_recovery: bool,
}

impl<C: Copy + Eq + std::fmt::Debug> Default for Writer<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Copy + Eq + std::fmt::Debug> Writer<C> {
    pub fn new() -> Self {
        Writer {
            phase: Phase::Idle,
            sleep_after: false,
            attempt: 0,
            disable_queued: None,
            sleeper: None,
            sleep_owed: None,
            startup_recovery: false,
        }
    }

    pub fn state_name(&self) -> &'static str {
        match self.phase {
            Phase::Idle => "idle",
            Phase::EnPrecheck { .. } | Phase::EnSetting { .. } | Phase::EnVerify { .. } => {
                "enabling"
            }
            Phase::Enabled => "enabled",
            _ if self.recovering() => "recovering",
            _ => "disabling",
        }
    }
    pub fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Idle)
    }
    pub fn is_enabled(&self) -> bool {
        matches!(self.phase, Phase::Enabled)
    }
    pub fn is_disabling(&self) -> bool {
        matches!(
            self.phase,
            Phase::DisSetting { .. }
                | Phase::DisVerifyLive { .. }
                | Phase::DisGetting { .. }
                | Phase::RetryWait { .. }
        )
    }
    /// A disable failed at least once, or the startup recovery path is running.
    pub fn recovering(&self) -> bool {
        self.is_disabling() && (self.attempt > 0 || self.startup_recovery)
    }
    /// True while a 200 ms tick is useful (any transitional phase or a pending sleeper).
    pub fn needs_fast_tick(&self) -> bool {
        !(self.is_idle() || self.is_enabled())
            || self.sleeper.is_some()
            || self.sleep_owed.is_some()
    }

    /// Starts the enable path. Guards are the daemon's job and must already have passed.
    pub fn start_enable<I: WriterIo<Child = C>>(
        &mut self,
        io: &mut I,
        marker: CMarker,
    ) -> Result<(), ErrCode> {
        // Also while a sleep-now is running or owed: enabling now would race it.
        if !self.is_idle() || self.sleeper.is_some() || self.sleep_owed.is_some() {
            return Err(ErrCode::Recovering);
        }
        match io.sleep_disabled_live() {
            Ok(false) => {}
            Ok(true) => return Err(ErrCode::ForeignSleepDisabled),
            Err(e) => {
                io.log(
                    "error",
                    &format!("enable: live SleepDisabled read failed: {e}"),
                );
                return Err(ErrCode::Internal);
            }
        }
        match io.spawn(PmsetCmd::Get) {
            Ok(child) => {
                self.disable_queued = None;
                self.phase = Phase::EnPrecheck {
                    child,
                    started: io.now(),
                    marker,
                };
                Ok(())
            }
            Err(e) => {
                io.log("error", &format!("enable: spawn pmset -g failed: {e}"));
                Err(ErrCode::Internal)
            }
        }
    }

    /// Requests the disable path (lease released, revoked, expired, or shutdown).
    pub fn request_disable<I: WriterIo<Child = C>>(
        &mut self,
        io: &mut I,
        sleep_after: bool,
    ) -> Vec<WriterEvent> {
        let mut ev = Vec::new();
        match self.phase {
            Phase::Enabled => self.begin_disable(io, sleep_after, &mut ev),
            Phase::EnPrecheck { child, .. } => {
                // Nothing written yet: abandon the enable.
                io.kill_child(child);
                self.phase = Phase::Idle;
                ev.push(WriterEvent::EnableFailed(ErrCode::Internal));
            }
            Phase::EnSetting { .. } | Phase::EnVerify { .. } => {
                self.disable_queued = Some(self.disable_queued.unwrap_or(false) || sleep_after);
            }
            Phase::Idle => {}
            _ => self.sleep_after |= sleep_after,
        }
        ev
    }

    /// Startup recovery: a `c-active` marker exists, so run the disable path whatever the
    /// boot UUID says. Grants are never resumed.
    pub fn start_recovery<I: WriterIo<Child = C>>(&mut self, io: &mut I) -> Vec<WriterEvent> {
        let mut ev = Vec::new();
        self.startup_recovery = true;
        self.attempt = 0;
        // The owner is gone: with the lid closed the Mac should sleep once cleared.
        self.begin_disable(io, true, &mut ev);
        ev
    }

    fn begin_disable<I: WriterIo<Child = C>>(
        &mut self,
        io: &mut I,
        sleep_after: bool,
        ev: &mut Vec<WriterEvent>,
    ) {
        if !self.is_disabling() {
            self.sleep_after = sleep_after;
        } else {
            self.sleep_after |= sleep_after;
        }
        match io.spawn(PmsetCmd::DisableSleep(false)) {
            Ok(child) => {
                self.phase = Phase::DisSetting {
                    child,
                    started: io.now(),
                }
            }
            Err(e) => {
                io.log("error", &format!("disable: spawn pmset failed: {e}"));
                self.fail_disable(io, ev);
            }
        }
    }

    fn fail_disable<I: WriterIo<Child = C>>(&mut self, io: &mut I, ev: &mut Vec<WriterEvent>) {
        self.attempt += 1;
        let backoff = (RETRY_BASE_SECS << (self.attempt - 1).min(5)).min(RETRY_MAX_SECS);
        io.log(
            "error",
            &format!(
                "disable attempt {} failed; retrying in {backoff} s",
                self.attempt
            ),
        );
        self.phase = Phase::RetryWait {
            at: io.now().plus_secs(backoff),
        };
        ev.push(WriterEvent::DisableFailed);
    }

    fn timed_out(now: MonoNs, started: MonoNs) -> bool {
        now.since(started) >= CHILD_TIMEOUT_NS
    }

    /// Drives the machine. Call every 200 ms while [`needs_fast_tick`](Self::needs_fast_tick).
    pub fn tick<I: WriterIo<Child = C>>(&mut self, io: &mut I) -> Vec<WriterEvent> {
        let mut ev = Vec::new();
        let now = io.now();

        if let Some((c, started)) = self.sleeper {
            let failed = match io.poll_child(c) {
                Some(out) => {
                    self.sleeper = None;
                    !out.success
                }
                None if Self::timed_out(now, started) => {
                    io.kill_child(c);
                    self.sleeper = None;
                    true
                }
                None => false,
            };
            if failed {
                io.log("error", "pmset sleepnow failed");
            } else if self.sleeper.is_none() {
                self.sleep_owed = None;
            }
        }
        if self.sleeper.is_none()
            && let Some((made, at)) = self.sleep_owed
            && now >= at
        {
            if made >= SLEEPNOW_ATTEMPTS || !io.lid_should_sleep() {
                self.sleep_owed = None;
            } else {
                self.spawn_sleepnow(io, made, now);
            }
        }

        match self.phase.clone() {
            Phase::Idle | Phase::Enabled => {}
            Phase::EnPrecheck {
                child,
                started,
                marker,
            } => match io.poll_child(child) {
                None if Self::timed_out(now, started) => {
                    io.kill_child(child);
                    io.log("error", "enable: pmset -g timed out");
                    self.phase = Phase::Idle;
                    ev.push(WriterEvent::EnableFailed(ErrCode::Internal));
                }
                None => {}
                Some(out) => {
                    let persisted = if out.success {
                        parse_sleep_disabled(&out.stdout)
                    } else {
                        Tri::Unknown
                    };
                    match persisted {
                        Tri::Yes => {
                            self.phase = Phase::Idle;
                            ev.push(WriterEvent::EnableFailed(ErrCode::ForeignSleepDisabled));
                        }
                        Tri::Unknown => {
                            io.log("error", "enable: persisted SleepDisabled unknown");
                            self.phase = Phase::Idle;
                            ev.push(WriterEvent::EnableFailed(ErrCode::Internal));
                        }
                        Tri::No => {
                            if let Err(e) = io.write_marker(&marker) {
                                io.log("error", &format!("enable: marker write failed: {e}"));
                                self.phase = Phase::Idle;
                                ev.push(WriterEvent::EnableFailed(ErrCode::Internal));
                            } else {
                                match io.spawn(PmsetCmd::DisableSleep(true)) {
                                    Ok(child) => {
                                        self.phase = Phase::EnSetting {
                                            child,
                                            started: now,
                                        }
                                    }
                                    Err(e) => {
                                        io.log(
                                            "error",
                                            &format!("enable: spawn pmset failed: {e}"),
                                        );
                                        ev.push(WriterEvent::EnableFailed(ErrCode::Internal));
                                        self.attempt = 0;
                                        self.begin_disable(io, false, &mut ev);
                                    }
                                }
                            }
                        }
                    }
                }
            },
            Phase::EnSetting { child, started } => match io.poll_child(child) {
                None if Self::timed_out(now, started) => {
                    io.kill_child(child);
                    io.log("error", "enable: pmset -a disablesleep 1 timed out");
                    ev.push(WriterEvent::EnableFailed(ErrCode::Internal));
                    self.attempt = 0;
                    // A disable queued while enabling (holder gone) keeps its sleep-now.
                    let sa = self.disable_queued.take().unwrap_or(false);
                    self.begin_disable(io, sa, &mut ev);
                }
                None => {}
                Some(_) => {
                    self.phase = Phase::EnVerify {
                        until: now.plus_ms(VERIFY_WINDOW_NS / 1_000_000),
                    };
                    self.verify_enable(io, now, &mut ev);
                }
            },
            Phase::EnVerify { .. } => self.verify_enable(io, now, &mut ev),
            Phase::DisSetting { child, started } => match io.poll_child(child) {
                None if Self::timed_out(now, started) => {
                    io.kill_child(child);
                    io.log("error", "disable: pmset -a disablesleep 0 timed out");
                    self.fail_disable(io, &mut ev);
                }
                None => {}
                Some(_) => {
                    self.phase = Phase::DisVerifyLive {
                        until: now.plus_ms(VERIFY_WINDOW_NS / 1_000_000),
                    };
                    self.verify_disable_live(io, now, &mut ev);
                }
            },
            Phase::DisVerifyLive { .. } => self.verify_disable_live(io, now, &mut ev),
            Phase::DisGetting { child, started } => match io.poll_child(child) {
                None if Self::timed_out(now, started) => {
                    io.kill_child(child);
                    io.log("error", "disable: pmset -g timed out");
                    self.fail_disable(io, &mut ev);
                }
                None => {}
                Some(out) => {
                    let persisted = if out.success {
                        parse_sleep_disabled(&out.stdout)
                    } else {
                        Tri::Unknown
                    };
                    if persisted != Tri::No {
                        io.log(
                            "error",
                            &format!("disable: persisted SleepDisabled = {}", persisted.as_str()),
                        );
                        self.fail_disable(io, &mut ev);
                    } else {
                        // SleepDisabled is verifiably clear. Start the sleep-now *before*
                        // unlinking the marker: if the daemon dies in between, the restart
                        // still sees the marker and recovery sleeps again.
                        if self.sleep_after && self.sleeper.is_none() && io.lid_should_sleep() {
                            io.log("info", "lid closed after revoke: pmset sleepnow");
                            self.spawn_sleepnow(io, 0, now);
                        }
                        if let Err(e) = io.remove_marker() {
                            io.log("error", &format!("disable: marker unlink failed: {e}"));
                            self.fail_disable(io, &mut ev);
                        } else {
                            self.phase = Phase::Idle;
                            self.attempt = 0;
                            self.startup_recovery = false;
                            ev.push(WriterEvent::DisableDone);
                            self.sleep_after = false;
                        }
                    }
                }
            },
            Phase::RetryWait { at } => {
                if now >= at {
                    let sa = self.sleep_after;
                    self.begin_disable(io, sa, &mut ev);
                }
            }
        }
        ev
    }

    /// Spawns `pmset sleepnow` (attempt `made + 1`); on failure, schedules a retry.
    fn spawn_sleepnow<I: WriterIo<Child = C>>(&mut self, io: &mut I, made: u32, now: MonoNs) {
        self.sleep_owed = Some((made + 1, now.plus_ms(SLEEPNOW_RETRY_NS / 1_000_000)));
        match io.spawn(PmsetCmd::SleepNow) {
            Ok(c) => self.sleeper = Some((c, now)),
            Err(e) => io.log(
                "error",
                &format!("sleepnow spawn failed (attempt {}): {e}", made + 1),
            ),
        }
    }

    fn verify_enable<I: WriterIo<Child = C>>(
        &mut self,
        io: &mut I,
        now: MonoNs,
        ev: &mut Vec<WriterEvent>,
    ) {
        let Phase::EnVerify { until } = self.phase else {
            return;
        };
        match io.sleep_disabled_live() {
            Ok(true) => {
                self.phase = Phase::Enabled;
                ev.push(WriterEvent::EnableOk);
                if let Some(sa) = self.disable_queued.take() {
                    self.begin_disable(io, sa, ev);
                }
            }
            _ if now >= until => {
                io.log("error", "enable: SleepDisabled not live within 2 s");
                ev.push(WriterEvent::EnableFailed(ErrCode::Internal));
                let sa = self.disable_queued.take().unwrap_or(false);
                self.attempt = 0;
                self.begin_disable(io, sa, ev);
            }
            _ => {}
        }
    }

    fn verify_disable_live<I: WriterIo<Child = C>>(
        &mut self,
        io: &mut I,
        now: MonoNs,
        ev: &mut Vec<WriterEvent>,
    ) {
        let Phase::DisVerifyLive { until } = self.phase else {
            return;
        };
        match io.sleep_disabled_live() {
            Ok(false) => match io.spawn(PmsetCmd::Get) {
                Ok(child) => {
                    self.phase = Phase::DisGetting {
                        child,
                        started: now,
                    }
                }
                Err(e) => {
                    io.log("error", &format!("disable: spawn pmset -g failed: {e}"));
                    self.fail_disable(io, ev);
                }
            },
            _ if now >= until => {
                io.log("error", "disable: SleepDisabled still live after 2 s");
                self.fail_disable(io, ev);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, VecDeque};

    /// What a spawned fake child will do.
    #[derive(Clone)]
    enum Script {
        /// Exits after `ticks` polls with this outcome and side effect on the live value.
        Exit {
            ticks: u32,
            success: bool,
            stdout: String,
            set_live: Option<bool>,
        },
        /// Never exits (gets killed by the timeout).
        Hang,
        /// Spawn itself fails.
        SpawnFail,
    }

    struct FakeIo {
        now: MonoNs,
        live: bool,
        marker: Option<CMarker>,
        marker_write_fails: bool,
        scripts: VecDeque<Script>,
        children: HashMap<u32, (Script, u32)>,
        next: u32,
        spawned: Vec<PmsetCmd>,
        killed: Vec<u32>,
        lid_closed: bool,
    }

    const G_OFF: &str = "System-wide power settings:\nCurrently in use:\n sleep 1\n";
    const G_ON: &str = "System-wide power settings:\n SleepDisabled\t\t1\nCurrently in use:\n";

    impl FakeIo {
        fn new() -> Self {
            FakeIo {
                now: MonoNs::from_secs(1000),
                live: false,
                marker: None,
                marker_write_fails: false,
                scripts: VecDeque::new(),
                children: HashMap::new(),
                next: 1,
                spawned: vec![],
                killed: vec![],
                lid_closed: false,
            }
        }
        fn exit(stdout: &str, set_live: Option<bool>) -> Script {
            Script::Exit {
                ticks: 1,
                success: true,
                stdout: stdout.into(),
                set_live,
            }
        }
        fn push(&mut self, s: Script) -> &mut Self {
            self.scripts.push_back(s);
            self
        }
        fn advance_ms(&mut self, ms: u64) {
            self.now = self.now.plus_ms(ms);
        }
    }

    impl WriterIo for FakeIo {
        type Child = u32;
        fn now(&self) -> MonoNs {
            self.now
        }
        fn sleep_disabled_live(&mut self) -> Result<bool> {
            Ok(self.live)
        }
        fn write_marker(&mut self, m: &CMarker) -> Result<()> {
            if self.marker_write_fails {
                return Err(crate::Error::internal("disk full"));
            }
            self.marker = Some(m.clone());
            Ok(())
        }
        fn remove_marker(&mut self) -> Result<()> {
            self.marker = None;
            Ok(())
        }
        fn spawn(&mut self, cmd: PmsetCmd) -> Result<u32> {
            self.spawned.push(cmd);
            let s = self.scripts.pop_front().expect("unscripted spawn");
            if let Script::SpawnFail = s {
                return Err(crate::Error::internal("spawn failed"));
            }
            let id = self.next;
            self.next += 1;
            self.children.insert(id, (s, 0));
            Ok(id)
        }
        fn poll_child(&mut self, c: u32) -> Option<ChildOutcome> {
            let (s, polls) = self.children.get_mut(&c)?;
            *polls += 1;
            match s.clone() {
                Script::Exit {
                    ticks,
                    success,
                    stdout,
                    set_live,
                } if *polls >= ticks => {
                    if let Some(l) = set_live {
                        self.live = l;
                    }
                    self.children.remove(&c);
                    Some(ChildOutcome { success, stdout })
                }
                _ => None,
            }
        }
        fn kill_child(&mut self, c: u32) {
            self.children.remove(&c);
            self.killed.push(c);
        }
        fn lid_should_sleep(&mut self) -> bool {
            self.lid_closed
        }
        fn log(&mut self, _level: &str, _msg: &str) {}
    }

    fn marker() -> CMarker {
        CMarker {
            lease: 1,
            boot: "B".into(),
            uid: 501,
            pid: 9,
            granted_wall: 0,
            deadline_mono: MonoNs(0),
        }
    }

    fn run(w: &mut Writer<u32>, io: &mut FakeIo, max_ticks: u32) -> Vec<WriterEvent> {
        let mut all = vec![];
        for _ in 0..max_ticks {
            io.advance_ms(200);
            all.extend(w.tick(io));
            if !w.needs_fast_tick() {
                break;
            }
        }
        all
    }

    fn enable_ok(w: &mut Writer<u32>, io: &mut FakeIo) {
        io.push(FakeIo::exit(G_OFF, None))
            .push(FakeIo::exit("", Some(true)));
        w.start_enable(io, marker()).unwrap();
        assert_eq!(run(w, io, 50), vec![WriterEvent::EnableOk]);
        assert!(w.is_enabled());
        assert!(io.marker.is_some());
    }

    #[test]
    fn happy_path_enable_then_disable_with_sleepnow() {
        let mut io = FakeIo::new();
        let mut w = Writer::new();
        enable_ok(&mut w, &mut io);
        io.lid_closed = true;
        io.push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None))
            .push(FakeIo::exit("", None));
        let mut ev = w.request_disable(&mut io, true);
        ev.extend(run(&mut w, &mut io, 50));
        assert_eq!(ev, vec![WriterEvent::DisableDone]);
        assert!(w.is_idle());
        assert!(io.marker.is_none());
        assert_eq!(io.spawned.last(), Some(&PmsetCmd::SleepNow));
    }

    #[test]
    fn foreign_sleep_disabled_refused() {
        let mut io = FakeIo::new();
        io.live = true;
        let mut w: Writer<u32> = Writer::new();
        assert_eq!(
            w.start_enable(&mut io, marker()),
            Err(ErrCode::ForeignSleepDisabled)
        );
        io.live = false;
        io.push(FakeIo::exit(G_ON, None));
        w.start_enable(&mut io, marker()).unwrap();
        assert_eq!(
            run(&mut w, &mut io, 10),
            vec![WriterEvent::EnableFailed(ErrCode::ForeignSleepDisabled)]
        );
        assert!(io.marker.is_none());
        assert!(!io.spawned.contains(&PmsetCmd::DisableSleep(true)));
    }

    #[test]
    fn persisted_unknown_at_precheck_is_internal() {
        let mut io = FakeIo::new();
        let mut w: Writer<u32> = Writer::new();
        io.push(FakeIo::exit("garbage", None));
        w.start_enable(&mut io, marker()).unwrap();
        assert_eq!(
            run(&mut w, &mut io, 10),
            vec![WriterEvent::EnableFailed(ErrCode::Internal)]
        );
        assert!(w.is_idle());
    }

    #[test]
    fn marker_write_failure_aborts_before_pmset() {
        let mut io = FakeIo::new();
        io.marker_write_fails = true;
        let mut w: Writer<u32> = Writer::new();
        io.push(FakeIo::exit(G_OFF, None));
        w.start_enable(&mut io, marker()).unwrap();
        assert_eq!(
            run(&mut w, &mut io, 10),
            vec![WriterEvent::EnableFailed(ErrCode::Internal)]
        );
        assert!(!io.spawned.contains(&PmsetCmd::DisableSleep(true)));
    }

    #[test]
    fn enable_spawn_failure_runs_disable() {
        let mut io = FakeIo::new();
        let mut w: Writer<u32> = Writer::new();
        io.push(FakeIo::exit(G_OFF, None))
            .push(Script::SpawnFail)
            .push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None));
        w.start_enable(&mut io, marker()).unwrap();
        let ev = run(&mut w, &mut io, 50);
        assert_eq!(
            ev,
            vec![
                WriterEvent::EnableFailed(ErrCode::Internal),
                WriterEvent::DisableDone
            ]
        );
        assert!(io.marker.is_none());
    }

    #[test]
    fn enable_timeout_kills_and_disables() {
        let mut io = FakeIo::new();
        let mut w: Writer<u32> = Writer::new();
        io.push(FakeIo::exit(G_OFF, None))
            .push(Script::Hang)
            .push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None));
        w.start_enable(&mut io, marker()).unwrap();
        let ev = run(&mut w, &mut io, 100);
        assert_eq!(
            ev,
            vec![
                WriterEvent::EnableFailed(ErrCode::Internal),
                WriterEvent::DisableDone
            ]
        );
        assert_eq!(io.killed.len(), 1);
    }

    #[test]
    fn verify_live_failure_disables() {
        let mut io = FakeIo::new();
        let mut w: Writer<u32> = Writer::new();
        // pmset "succeeds" but live never flips.
        io.push(FakeIo::exit(G_OFF, None))
            .push(FakeIo::exit("", None))
            .push(FakeIo::exit("", None))
            .push(FakeIo::exit(G_OFF, None));
        w.start_enable(&mut io, marker()).unwrap();
        let ev = run(&mut w, &mut io, 100);
        assert_eq!(
            ev,
            vec![
                WriterEvent::EnableFailed(ErrCode::Internal),
                WriterEvent::DisableDone
            ]
        );
    }

    #[test]
    fn disable_verify_failures_retry_with_backoff_and_block_grants() {
        let mut io = FakeIo::new();
        let mut w = Writer::new();
        enable_ok(&mut w, &mut io);
        // Attempt 1: persisted still 1. Attempt 2: persisted unknown. Attempt 3: ok.
        io.push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_ON, None));
        io.push(FakeIo::exit("", None))
            .push(FakeIo::exit("??", None));
        io.push(FakeIo::exit("", None))
            .push(FakeIo::exit(G_OFF, None));
        w.request_disable(&mut io, false);
        let ev = run(&mut w, &mut io, 10);
        assert_eq!(ev, vec![WriterEvent::DisableFailed]);
        assert!(w.recovering());
        assert_eq!(w.state_name(), "recovering");
        assert_eq!(w.start_enable(&mut io, marker()), Err(ErrCode::Recovering));
        assert!(io.marker.is_some(), "marker kept while not verified");
        let ev = run(&mut w, &mut io, 500);
        assert_eq!(
            ev,
            vec![WriterEvent::DisableFailed, WriterEvent::DisableDone]
        );
        assert!(io.marker.is_none());
        assert!(!w.recovering());
    }

    #[test]
    fn startup_recovery_reports_recovering() {
        let mut io = FakeIo::new();
        io.marker = Some(marker());
        io.live = true;
        let mut w: Writer<u32> = Writer::new();
        io.push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None));
        w.start_recovery(&mut io);
        assert!(w.recovering());
        assert_eq!(run(&mut w, &mut io, 20), vec![WriterEvent::DisableDone]);
        assert!(io.marker.is_none());
    }

    #[test]
    fn disable_requested_during_enable_is_queued() {
        let mut io = FakeIo::new();
        let mut w: Writer<u32> = Writer::new();
        io.push(FakeIo::exit(G_OFF, None))
            .push(Script::Exit {
                ticks: 3,
                success: true,
                stdout: String::new(),
                set_live: Some(true),
            })
            .push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None));
        w.start_enable(&mut io, marker()).unwrap();
        io.advance_ms(200);
        w.tick(&mut io); // precheck done → EnSetting
        assert!(w.request_disable(&mut io, false).is_empty());
        let ev = run(&mut w, &mut io, 50);
        assert_eq!(ev, vec![WriterEvent::EnableOk, WriterEvent::DisableDone]);
        assert!(w.is_idle());
    }

    #[test]
    fn disable_during_precheck_abandons() {
        let mut io = FakeIo::new();
        let mut w: Writer<u32> = Writer::new();
        io.push(Script::Hang);
        w.start_enable(&mut io, marker()).unwrap();
        assert_eq!(
            w.request_disable(&mut io, false),
            vec![WriterEvent::EnableFailed(ErrCode::Internal)]
        );
        assert!(w.is_idle());
        assert!(io.marker.is_none());
    }

    #[test]
    fn failed_sleepnow_is_retried_while_lid_closed() {
        let mut io = FakeIo::new();
        let mut w = Writer::new();
        enable_ok(&mut w, &mut io);
        io.lid_closed = true;
        io.push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None));
        // sleepnow: spawn fails, then exits non-zero, then succeeds.
        io.push(Script::SpawnFail);
        io.push(Script::Exit {
            ticks: 1,
            success: false,
            stdout: String::new(),
            set_live: None,
        });
        io.push(FakeIo::exit("", None));
        w.request_disable(&mut io, true);
        run(&mut w, &mut io, 200);
        assert!(!w.needs_fast_tick());
        assert_eq!(
            io.spawned
                .iter()
                .filter(|c| **c == PmsetCmd::SleepNow)
                .count(),
            3
        );
    }

    #[test]
    fn sleepnow_retries_stop_when_lid_opens() {
        let mut io = FakeIo::new();
        let mut w = Writer::new();
        enable_ok(&mut w, &mut io);
        io.lid_closed = true;
        io.push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None))
            .push(Script::SpawnFail);
        w.request_disable(&mut io, true);
        for _ in 0..8 {
            io.advance_ms(200);
            w.tick(&mut io);
        }
        io.lid_closed = false;
        run(&mut w, &mut io, 200);
        assert!(!w.needs_fast_tick());
        assert_eq!(
            io.spawned
                .iter()
                .filter(|c| **c == PmsetCmd::SleepNow)
                .count(),
            1
        );
    }

    #[test]
    fn queued_sleep_survives_enable_timeout() {
        let mut io = FakeIo::new();
        let mut w: Writer<u32> = Writer::new();
        io.lid_closed = true;
        io.push(FakeIo::exit(G_OFF, None))
            .push(Script::Hang)
            .push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None))
            .push(FakeIo::exit("", None));
        w.start_enable(&mut io, marker()).unwrap();
        io.advance_ms(200);
        w.tick(&mut io); // → EnSetting (hangs)
        assert!(w.request_disable(&mut io, true).is_empty());
        let ev = run(&mut w, &mut io, 100);
        assert_eq!(
            ev,
            vec![
                WriterEvent::EnableFailed(ErrCode::Internal),
                WriterEvent::DisableDone
            ]
        );
        assert_eq!(io.spawned.last(), Some(&PmsetCmd::SleepNow));
    }

    #[test]
    fn no_enable_while_sleepnow_pending() {
        let mut io = FakeIo::new();
        let mut w = Writer::new();
        enable_ok(&mut w, &mut io);
        io.lid_closed = true;
        io.push(FakeIo::exit("", Some(false)))
            .push(FakeIo::exit(G_OFF, None))
            .push(Script::Hang);
        w.request_disable(&mut io, true);
        for _ in 0..6 {
            io.advance_ms(200);
            w.tick(&mut io);
        }
        assert!(w.is_idle());
        assert_eq!(io.spawned.last(), Some(&PmsetCmd::SleepNow));
        assert_eq!(w.start_enable(&mut io, marker()), Err(ErrCode::Recovering));
    }
}
