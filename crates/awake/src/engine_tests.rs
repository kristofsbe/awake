//! Engine tests with a fake platform and a fake clock (SPEC §13.2 items 2, 3, 5, 7 at
//! the engine level). A-only paths: B and C need real files, sockets and hardware and
//! are covered by the integration runs (CHANGELOG).

use crate::engine::{self, Cmd, EndInfo, EngineHandle, Mode};
use awake_core::platform::{Platform, from_unix_secs, unix_secs};
use awake_core::session::{DisplayPolicy, EndRequest, Request};
use awake_core::types::{AssertKind, AssertionId, PowerInfo, PowerSource, Thermal, Tri};
use awake_core::{Error, ErrorKind, MonoNs, Result};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

#[derive(Debug)]
struct St {
    mono: MonoNs,
    uptime: MonoNs,
    wall: u64,
    assertions: Vec<(u32, AssertKind)>,
    next_id: u32,
    renews: u32,
    min_after_release: Option<usize>,
    power: PowerInfo,
    thermal: Thermal,
    alive: Vec<i32>,
    display_off_calls: u32,
}

struct Fake(Mutex<St>);

impl Fake {
    fn new() -> Arc<Fake> {
        Arc::new(Fake(Mutex::new(St {
            mono: MonoNs::from_secs(10_000),
            uptime: MonoNs::from_secs(9_000),
            wall: 1_800_000_000,
            assertions: vec![],
            next_id: 1,
            renews: 0,
            min_after_release: None,
            power: PowerInfo {
                source: PowerSource::Battery,
                battery_pct: Some(80),
                sampled_at: MonoNs(0),
            },
            thermal: Thermal::Nominal,
            alive: vec![],
            display_off_calls: 0,
        })))
    }
    fn with<R>(&self, f: impl FnOnce(&mut St) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }
    fn advance(&self, secs: u64) {
        self.with(|s| {
            s.mono = s.mono.plus_secs(secs);
            s.uptime = s.uptime.plus_secs(secs);
            s.wall += secs;
        });
    }
    fn sleep_for(&self, secs: u64) {
        self.with(|s| {
            s.mono = s.mono.plus_secs(secs);
            s.wall += secs;
        });
    }
    fn count(&self) -> usize {
        self.with(|s| s.assertions.len())
    }
}

impl Platform for Fake {
    fn mono_now(&self) -> MonoNs {
        self.with(|s| s.mono)
    }
    fn uptime_now(&self) -> MonoNs {
        self.with(|s| s.uptime)
    }
    fn wall_now(&self) -> SystemTime {
        from_unix_secs(self.with(|s| s.wall))
    }
    fn resolve_local_hm(&self, h: u8, m: u8, after: SystemTime) -> Result<SystemTime> {
        let a = unix_secs(after);
        let mut t = a - a % 86_400 + h as u64 * 3600 + m as u64 * 60;
        if t <= a {
            t += 86_400;
        }
        Ok(from_unix_secs(t))
    }
    fn assertion_acquire(
        &self,
        kind: AssertKind,
        _reason: &str,
        timeout_s: u32,
    ) -> Result<AssertionId> {
        assert_eq!(timeout_s, engine::ASSERTION_TIMEOUT_S);
        self.with(|s| {
            let id = s.next_id;
            s.next_id += 1;
            s.assertions.push((id, kind));
            Ok(AssertionId(id))
        })
    }
    fn assertion_renew(&self, id: AssertionId, _timeout_s: u32) -> Result<()> {
        self.with(|s| {
            s.renews += 1;
            if s.assertions.iter().any(|a| a.0 == id.0) {
                Ok(())
            } else {
                Err(Error::internal("gone"))
            }
        })
    }
    fn assertion_release(&self, id: AssertionId) -> Result<()> {
        self.with(|s| {
            s.assertions.retain(|a| a.0 != id.0);
            let n = s.assertions.len();
            s.min_after_release = Some(s.min_after_release.map_or(n, |m| m.min(n)));
            Ok(())
        })
    }
    fn clamshell_bit_set(&self, _d: bool) -> Result<()> {
        Err(Error::unavailable("not in tests"))
    }
    fn lid_closed(&self) -> Option<bool> {
        None
    }
    fn desktop_mode(&self) -> Option<bool> {
        Some(false)
    }
    fn sleep_disabled_live(&self) -> Result<bool> {
        Ok(false)
    }
    fn sleep_disabled_persisted(&self) -> Result<Tri> {
        Ok(Tri::No)
    }
    fn set_sleep_disabled(&self, _on: bool) -> Result<()> {
        Err(Error::internal("not in tests"))
    }
    fn sleep_now(&self) -> Result<()> {
        Ok(())
    }
    fn display_sleep_now(&self) -> Result<()> {
        self.with(|s| s.display_off_calls += 1);
        Ok(())
    }
    fn power(&self) -> Result<PowerInfo> {
        Ok(self.with(|s| PowerInfo {
            sampled_at: s.mono,
            ..s.power
        }))
    }
    fn thermal(&self) -> Thermal {
        self.with(|s| s.thermal)
    }
    fn process_alive(&self, pid: i32) -> bool {
        self.with(|s| s.alive.contains(&pid))
    }
    fn find_process(&self, _name: &str) -> Vec<i32> {
        vec![]
    }
    fn boot_session_uuid(&self) -> Result<String> {
        Ok("BOOT".into())
    }
}

fn spawn(p: &Arc<Fake>, mode: Mode) -> (EngineHandle, Receiver<EndInfo>) {
    let (h, done, _j) = engine::spawn(p.clone(), mode);
    (h, done)
}

fn tick(h: &EngineHandle) {
    h.tx.send(Cmd::Tick).unwrap();
    // Round-trip through the engine so the tick has been processed.
    let _ = h.snapshot();
    h.refresh();
    std::thread::sleep(Duration::from_millis(30));
}

fn req(end: EndRequest) -> Request {
    Request {
        end,
        ..Request::default()
    }
}

const FG: Mode = Mode::Foreground { quiet: true };

#[test]
fn deadline_ends_session_and_releases() {
    let p = Fake::new();
    let (h, done) = spawn(&p, FG);
    h.start(req(EndRequest::For(60))).unwrap();
    assert_eq!(p.count(), 1);
    p.advance(30);
    tick(&h);
    assert!(done.try_recv().is_err(), "not yet");
    p.advance(31);
    tick(&h);
    let end = done.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!((end.reason.as_str(), end.exit_code), ("deadline", 0));
    assert_eq!(p.count(), 0);
}

#[test]
fn renews_every_20s() {
    let p = Fake::new();
    let (h, _done) = spawn(&p, Mode::Agent);
    h.start(req(EndRequest::Indefinite)).unwrap();
    p.advance(10);
    tick(&h);
    assert_eq!(p.with(|s| s.renews), 0);
    p.advance(11);
    tick(&h);
    assert_eq!(p.with(|s| s.renews), 1);
    h.shutdown();
    assert_eq!(p.count(), 0);
}

#[test]
fn a_only_replacement_is_gapless() {
    let p = Fake::new();
    let (h, _done) = spawn(&p, Mode::Agent);
    h.start(req(EndRequest::For(600))).unwrap();
    let first = p.with(|s| s.assertions[0].0);
    let mut r = req(EndRequest::For(1200));
    r.display = DisplayPolicy::KeepOn;
    h.start(r).unwrap();
    p.with(|s| {
        assert_eq!(s.assertions.len(), 2, "system + display");
        assert!(!s.assertions.iter().any(|a| a.0 == first), "old released");
        assert!(
            s.min_after_release.unwrap() >= 1,
            "never dropped to zero during replacement"
        );
    });
    h.stop();
    assert_eq!(p.count(), 0);
}

#[test]
fn display_policies() {
    let p = Fake::new();
    let (h, _done) = spawn(&p, Mode::Agent);
    let mut r = req(EndRequest::For(600));
    r.display = DisplayPolicy::OffNow;
    h.start(r).unwrap();
    assert_eq!(p.with(|s| s.display_off_calls), 1);
    assert_eq!(p.count(), 1, "off-now holds only the system assertion");
    h.shutdown();
}

#[test]
fn dead_pid_refused_and_target_exit_ends() {
    let p = Fake::new();
    let (h, _done) = spawn(&p, Mode::Agent);
    let e = h.start(req(EndRequest::Pid(424_242))).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Usage);
    assert_eq!(p.count(), 0);
    // A real short-lived child exercises the kqueue NOTE_EXIT watcher.
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("0.3")
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    p.with(|s| s.alive.push(pid));
    h.start(req(EndRequest::Pid(pid))).unwrap();
    assert_eq!(p.count(), 1);
    let _ = child.wait();
    std::thread::sleep(Duration::from_millis(300));
    let snap = h.snapshot();
    assert!(!snap.active, "session ended when the PID exited");
    assert_eq!(snap.last_end.as_deref(), Some("pid_exited"));
    assert_eq!(p.count(), 0);
    h.shutdown();
}

#[test]
fn sleep_detector_counts_unexpected_sleep() {
    let p = Fake::new();
    let (h, _done) = spawn(&p, Mode::Agent);
    h.start(req(EndRequest::Indefinite)).unwrap();
    p.advance(5);
    tick(&h);
    assert_eq!(h.snapshot().unexpected_sleeps, 0);
    p.sleep_for(120);
    tick(&h);
    assert_eq!(h.snapshot().unexpected_sleeps, 1);
    h.shutdown();
}

#[test]
fn battery_guard_arm_and_tick() {
    let p = Fake::new();
    let (h, done) = spawn(&p, FG);
    p.with(|s| s.power.battery_pct = Some(40));
    let mut r = req(EndRequest::For(3600));
    r.min_battery = Some(40);
    let e = h.start(r.clone()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Guard, "arm needs pct > floor");
    let (h, done2) = spawn(&p, FG);
    drop(done);
    p.with(|s| s.power.battery_pct = Some(41));
    h.start(r).unwrap();
    p.with(|s| s.power.battery_pct = Some(40));
    p.advance(6);
    tick(&h);
    let end = done2.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!((end.reason.as_str(), end.exit_code), ("guard_battery", 3));
    assert_eq!(p.count(), 0);
}

#[test]
fn heavy_thermal_does_not_end_lid_off_session() {
    let p = Fake::new();
    let (h, _done) = spawn(&p, Mode::Agent);
    h.start(req(EndRequest::Indefinite)).unwrap();
    p.with(|s| s.thermal = Thermal::Heavy);
    p.advance(1);
    tick(&h);
    assert!(h.snapshot().active, "lid-off cutoff is trapping");
    h.shutdown();
}

#[test]
fn signal_without_child_ends_with_130() {
    let p = Fake::new();
    let (h, done) = spawn(&p, FG);
    h.start(req(EndRequest::Indefinite)).unwrap();
    h.tx.send(Cmd::Signal(libc::SIGINT)).unwrap();
    let end = done.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!((end.reason.as_str(), end.exit_code), ("interrupted", 130));
    assert_eq!(p.count(), 0);
}

#[test]
fn reapplied_request_never_extends_the_session() {
    use awake_core::MonoNs;
    let now = MonoNs::from_secs(10_000);
    // `awake start -w PID --max 10m`, 9 minutes in: 60 s left, and it stays 60 s.
    let orig = Request {
        end: EndRequest::Pid(42),
        max_secs: Some(600),
        ..Request::default()
    };
    let r = crate::engine::current_request(
        &orig,
        Some(now.plus_secs(60)),
        Some(now.plus_secs(60)),
        now,
        1_000_000,
    );
    assert_eq!(r.end, EndRequest::Pid(42));
    assert_eq!(r.deadline, Some(EndRequest::For(60)));
    assert_eq!(r.max_secs, Some(60));
    // `-t 2h` with 30 min left (and a fraction): rounded down.
    let orig = Request {
        end: EndRequest::For(7200),
        ..Request::default()
    };
    let r =
        crate::engine::current_request(&orig, Some(now.plus_ms(1_800_900)), None, now, 1_000_000);
    assert_eq!(r.end, EndRequest::For(1800));
    // An `Until` keeps its wording, re-anchored on the time left.
    let orig = Request {
        end: EndRequest::Until {
            wall_unix: 5,
            desc: "until stopped (daemon cap 12h)".into(),
        },
        ..Request::default()
    };
    let r = crate::engine::current_request(&orig, Some(now.plus_secs(100)), None, now, 1_000_000);
    assert_eq!(
        r.end,
        EndRequest::Until {
            wall_unix: 1_000_100,
            desc: "until stopped (daemon cap 12h)".into()
        }
    );
    // No deadline: unchanged.
    let orig = Request::default();
    assert_eq!(
        crate::engine::current_request(&orig, None, None, now, 1),
        orig
    );
}
