//! `awake menubar` (SPEC §11): the agent plus a native `NSStatusItem` and a panel
//! (`NSPopover`) built with objc2.
//!
//! Clicks on the icon: left-click toggles a session ("until stopped", with the current
//! toggles); right-click or Control-click opens the panel.
//!
//! Threads: AppKit on the main thread; the engine and the agent socket as in the
//! headless agent. A 0.5 s `NSTimer` refreshes the panel from the engine `Snapshot`. UI
//! actions never block the main thread: starting a session (which may wait for awaked)
//! runs on a short-lived worker thread.

use crate::agent;
use crate::engine::EngineHandle;
use crate::setup;
use crate::snapshot::Snapshot;
use crate::wheel::WheelView;
use awake_core::session::{DisplayPolicy, EndRequest, LidMode, Request};
use awake_core::time::format_duration;
use awake_platform::{localtime, log, paths, signals};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBezelStyle, NSBezierPath, NSBox, NSBoxType,
    NSButton, NSColor, NSControlSize, NSControlStateValueOff, NSControlStateValueOn, NSEventMask,
    NSEventModifierFlags, NSEventType, NSFont, NSFontWeightSemibold, NSImage, NSImageView,
    NSPopover, NSPopoverBehavior, NSProgressIndicator, NSProgressIndicatorStyle, NSResponder,
    NSSegmentSwitchTracking, NSSegmentedControl, NSStatusBar, NSStatusItem, NSSwitch,
    NSTextAlignment, NSTextField, NSView, NSViewController,
};
use objc2_foundation::{
    NSActivityOptions, NSArray, NSData, NSObjectProtocol, NSPoint, NSProcessInfo, NSRect,
    NSRectEdge, NSSize, NSString, NSTimer,
};
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// "Until stopped" with C uses the daemon cap (SPEC §11): 12 h, or less if the daemon's
/// `max_session_hours` is lower (a longer request would be refused with bad_request).
const C_UNTIL_STOPPED_DEFAULT_SECS: u64 = 12 * 3600;
const C_UNTIL_STOPPED_DESC: &str = "until stopped";

fn c_until_stopped_secs() -> u64 {
    let conf = std::fs::read_to_string(paths::DAEMON_CONF)
        .ok()
        .and_then(|t| awake_core::conf::DaemonConf::parse(&t).ok());
    conf.map_or(C_UNTIL_STOPPED_DEFAULT_SECS, |c| {
        c.max_session_secs().min(C_UNTIL_STOPPED_DEFAULT_SECS)
    })
}

fn c_until_stopped() -> EndRequest {
    let secs = c_until_stopped_secs();
    let wall = awake_core::platform::unix_secs(std::time::SystemTime::now()) + secs;
    EndRequest::Until {
        wall_unix: wall,
        desc: format!(
            "{C_UNTIL_STOPPED_DESC} (daemon cap {})",
            format_duration(secs)
        ),
    }
}

/// Preset buttons while idle (seconds; 0 = until stopped).
const PRESETS: [(&str, u64); 6] = [
    ("30m", 30 * 60),
    ("45m", 45 * 60),
    ("1h", 3600),
    ("2h", 2 * 3600),
    ("4h", 4 * 3600),
    ("∞", 0),
];

/// Extend buttons while active (seconds added; 0 = switch to until stopped).
const EXTENDS: [(&str, u64); 4] = [
    ("+15m", 15 * 60),
    ("+30m", 30 * 60),
    ("+1h", 3600),
    ("∞", 0),
];

// An explicit CLI --max is an absolute upper bound, even for the ∞ button.
fn can_extend(s: &Snapshot, add: u64) -> bool {
    s.request_deadline.is_some_and(|end| {
        s.request_max_deadline
            .is_none_or(|cap| add > 0 && end.plus_secs(add) <= cap)
    })
}

fn extend_request(req: &mut Request, left: u64, add: u64) {
    // Change only the timer. Replacing a PID/app with For would leave a
    // combined deadline on a non-process request, which the engine rejects.
    let limit = match add {
        0 if req.lid == LidMode::NoSleep => Some(c_until_stopped()),
        0 => None,
        n => Some(EndRequest::For(left + n)),
    };
    if matches!(req.end, EndRequest::Pid(_) | EndRequest::App(_)) {
        req.deadline = limit;
    } else {
        req.end = limit.unwrap_or(EndRequest::Indefinite);
    }
}

pub struct State {
    h: EngineHandle,
    keep_display_on: Cell<bool>,
    lid_b: Cell<bool>,
    lid_c: Cell<bool>,
    /// The last error from a background action, shown in the panel for 15 s.
    last_error: Arc<Mutex<Option<(String, Instant)>>>,
    busy: Arc<Mutex<bool>>,
    /// Timer ticks (0.5 s each), so a hidden panel refreshes only every other tick.
    ticks: Cell<u64>,
    /// macOS display-sleep and screen-lock settings, re-read whenever the panel opens.
    display_info: Arc<Mutex<Option<DisplayInfo>>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; all state is in Rust ivars.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AwakeMenuTarget"]
    #[ivars = State]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        /// The status item button: left-click toggles, right/Control-click opens the panel.
        #[unsafe(method(awClick:))]
        fn aw_click(&self, _sender: Option<&AnyObject>) {
            let mtm = self.mtm();
            let secondary = NSApplication::sharedApplication(mtm)
                .currentEvent()
                .is_some_and(|e| {
                    e.r#type() == NSEventType::RightMouseUp
                        || e.modifierFlags().contains(NSEventModifierFlags::Control)
                });
            if secondary {
                self.toggle_panel();
            } else if self.ivars().h.snapshot().active {
                self.stop();
            } else {
                self.start_end(EndRequest::Indefinite);
            }
        }

        #[unsafe(method(awShowPanel:))]
        fn aw_show_panel(&self, _sender: Option<&AnyObject>) {
            self.toggle_panel();
        }

        #[unsafe(method(awPreset:))]
        fn aw_preset(&self, sender: Option<&AnyObject>) {
            // Presets only set the picker; the big button starts the session.
            let secs = tag_of(sender);
            PANEL.with(|p| {
                if let Some(p) = p.borrow().as_ref() {
                    p.apply_preset(secs);
                }
            });
        }

        #[unsafe(method(awExtend:))]
        fn aw_extend(&self, sender: Option<&AnyObject>) {
            self.resubmit(Some(tag_of(sender)));
        }

        /// The big button: Start (from the wheels) while idle, Stop while active.
        #[unsafe(method(awPrimary:))]
        fn aw_primary(&self, _sender: Option<&AnyObject>) {
            // The session may have ended since the last panel refresh. Never
            // turn a click on a still-visible Stop button into a new start.
            let shown_active = PANEL.with(|p| p.borrow().as_ref()?.layout_key.get().map(|k| k.active));
            let active = self.ivars().h.snapshot().active;
            if shown_active != Some(active) {
                self.refresh();
                return;
            }
            if active {
                self.stop();
                return;
            }
            let picked = PANEL.with(|p| p.borrow().as_ref().map(|p| p.picked()));
            match picked {
                Some(Picked::Indefinite) => self.start_end(EndRequest::Indefinite),
                Some(Picked::For(secs)) if secs > 0 => self.start_end(EndRequest::For(secs)),
                Some(Picked::Until(h, m)) => {
                    let now = localtime::now_unix();
                    match localtime::resolve_local_hm(h, m, now) {
                        Ok(t) => self.start_end(EndRequest::Until {
                            wall_unix: t.max(0) as u64,
                            desc: format!("until {h:02}:{m:02}"),
                        }),
                        Err(e) => self.set_error(format!("{e}")),
                    }
                }
                _ => {}
            }
        }

        #[unsafe(method(awMode:))]
        fn aw_mode(&self, _sender: Option<&AnyObject>) {
            PANEL.with(|p| {
                if let Some(p) = p.borrow().as_ref() {
                    p.mode_changed();
                }
            });
            self.refresh();
        }

        #[unsafe(method(awDetails:))]
        fn aw_details(&self, _sender: Option<&AnyObject>) {
            PANEL.with(|p| {
                if let Some(p) = p.borrow().as_ref() {
                    p.show_more.set(!p.show_more.get());
                }
            });
            self.refresh();
        }

        #[unsafe(method(awDisplayOff:))]
        fn aw_display_off(&self, _sender: Option<&AnyObject>) {
            let h = self.ivars().h.clone();
            let err = self.ivars().last_error.clone();
            std::thread::spawn(move || {
                if let Err(e) = h.display_off() {
                    *err.lock().unwrap() = Some((format!("display off failed: {e}"), Instant::now()));
                }
            });
        }

        #[unsafe(method(awToggleDisplayOn:))]
        fn aw_toggle_display_on(&self, _sender: Option<&AnyObject>) {
            let s = self.ivars();
            s.keep_display_on.set(!s.keep_display_on.get());
            self.reapply();
        }

        #[unsafe(method(awToggleLidB:))]
        fn aw_toggle_lid_b(&self, _sender: Option<&AnyObject>) {
            let s = self.ivars();
            s.lid_b.set(!s.lid_b.get());
            if s.lid_b.get() {
                s.lid_c.set(false);
            }
            self.reapply();
        }

        #[unsafe(method(awToggleLidC:))]
        fn aw_toggle_lid_c(&self, _sender: Option<&AnyObject>) {
            let s = self.ivars();
            s.lid_c.set(!s.lid_c.get());
            if s.lid_c.get() {
                s.lid_b.set(false);
            }
            self.reapply();
        }

        #[unsafe(method(awLogin:))]
        fn aw_login(&self, _sender: Option<&AnyObject>) {
            if setup::login_item_installed() {
                setup::remove_login_item();
            } else {
                match setup::current_bin() {
                    Ok(bin) => {
                        if let Err(e) = setup::install_login_item(&bin) {
                            self.set_error(format!("login item: {e}"));
                        }
                    }
                    Err(e) => self.set_error(format!("login item: {e}")),
                }
            }
            self.refresh();
        }

        #[unsafe(method(awQuit:))]
        fn aw_quit(&self, _sender: Option<&AnyObject>) {
            // Quit = Stop, then exit.
            let h = self.ivars().h.clone();
            std::thread::spawn(move || {
                h.shutdown();
                let (pref, fb) = paths::agent_socket_candidates();
                let _ = std::fs::remove_file(pref);
                let _ = std::fs::remove_file(fb);
                log::info("menubar_quit", "");
                std::process::exit(0);
            });
        }

        #[unsafe(method(awTick:))]
        fn aw_tick(&self, _timer: Option<&AnyObject>) {
            // Twice a second while the panel is open, so the countdown never skips a
            // second through timer jitter; once a second otherwise (icon and tooltip).
            let n = self.ivars().ticks.get().wrapping_add(1);
            self.ivars().ticks.set(n);
            let shown = PANEL.with(|p| p.borrow().as_ref().is_some_and(|p| p.popover.isShown()));
            if shown || n.is_multiple_of(2) {
                self.refresh();
            }
        }
    }
);

fn tag_of(sender: Option<&AnyObject>) -> u64 {
    let tag: isize = match sender {
        // SAFETY: the senders of these actions are always NSControls (they have `tag`).
        Some(s) => unsafe { msg_send![s, tag] },
        None => 0,
    };
    tag.max(0) as u64
}

impl MenuTarget {
    fn new(mtm: MainThreadMarker, state: State) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(state);
        // SAFETY: NSObject's designated initializer on a freshly allocated instance.
        unsafe { msg_send![super(this), init] }
    }

    fn set_error(&self, msg: String) {
        *self.ivars().last_error.lock().unwrap() = Some((msg, Instant::now()));
    }

    fn lid_mode(&self) -> LidMode {
        let s = self.ivars();
        if s.lid_c.get() {
            LidMode::NoSleep
        } else if s.lid_b.get() {
            LidMode::Clamshell
        } else {
            LidMode::Off
        }
    }

    fn display_policy(&self) -> DisplayPolicy {
        if self.ivars().keep_display_on.get() {
            DisplayPolicy::KeepOn
        } else {
            DisplayPolicy::MaySleep
        }
    }

    /// Starts (or replaces) a session ending at `end` with the current toggles, on a
    /// worker thread. "Until stopped" with C becomes the daemon cap.
    fn start_end(&self, end: EndRequest) {
        let lid = self.lid_mode();
        let end = match (end, lid) {
            (EndRequest::Indefinite, LidMode::NoSleep) => c_until_stopped(),
            (e, _) => e,
        };
        self.submit(Request {
            end,
            display: self.display_policy(),
            lid,
            ..Request::default()
        });
        self.refresh();
    }

    fn stop(&self) {
        let h = self.ivars().h.clone();
        std::thread::spawn(move || h.stop());
    }

    /// Hands a request to the engine on a worker thread (a C grant can take seconds).
    fn submit(&self, req: Request) {
        let s = self.ivars();
        let h = s.h.clone();
        let err = s.last_error.clone();
        let busy = s.busy.clone();
        *busy.lock().unwrap() = true;
        std::thread::spawn(move || {
            if let Err(e) = h.start(req) {
                *err.lock().unwrap() = Some((e.msg.clone(), Instant::now()));
            } else {
                *err.lock().unwrap() = None;
            }
            *busy.lock().unwrap() = false;
        });
    }

    /// Apply switches and, optionally, an extension to one snapshot of the session.
    fn resubmit(&self, extend_by: Option<u64>) {
        let snap = self.ivars().h.snapshot();
        if snap.active
            && let Some(orig) = snap.request.as_ref()
        {
            let wall = awake_core::platform::unix_secs(std::time::SystemTime::now());
            let now = awake_platform::clock::mono_now();
            let mut req = crate::engine::current_request(
                orig,
                snap.request_deadline,
                snap.request_max_deadline,
                now,
                wall,
            );
            if let Some(add) = extend_by {
                let Some(end) = snap.request_deadline.filter(|_| can_extend(&snap, add)) else {
                    return;
                };
                extend_request(&mut req, end.secs_since(now), add);
            }
            let lid = self.lid_mode();
            let c_pseudo = matches!(&req.end, EndRequest::Until { desc, .. } if desc.starts_with(C_UNTIL_STOPPED_DESC));
            if lid == LidMode::NoSleep && req.end == EndRequest::Indefinite {
                req.end = c_until_stopped();
            } else if lid != LidMode::NoSleep && c_pseudo {
                req.end = EndRequest::Indefinite;
            }
            req.lid = lid;
            req.display = self.display_policy();
            self.submit(req);
        }
        self.refresh();
    }

    fn reapply(&self) {
        self.resubmit(None);
    }

    fn toggle_panel(&self) {
        // The gear section always starts collapsed when the panel opens.
        PANEL.with(|p| {
            if let Some(p) = p.borrow().as_ref()
                && !p.popover.isShown()
            {
                p.show_more.set(false);
                self.reload_display_info();
            }
        });
        self.refresh();
        PANEL.with(|p| {
            if let Some(p) = p.borrow().as_ref() {
                p.toggle(self.mtm());
            }
        });
    }

    /// Reads the display-sleep and screen-lock settings off the main thread (both are
    /// subprocesses); the next refresh shows them.
    fn reload_display_info(&self) {
        let slot = self.ivars().display_info.clone();
        std::thread::spawn(move || {
            let info = read_display_info();
            *slot.lock().unwrap() = Some(info);
        });
    }

    fn refresh(&self) {
        let mut snap = self.ivars().h.snapshot();
        // The engine publishes a snapshot only on its ticks (every 5 s for a plain
        // session), so `remaining_secs` can be seconds stale. Recompute it from the
        // deadline for a live per-second countdown.
        if snap.active
            && let Some(d) = snap.request_deadline
        {
            snap.remaining_secs = Some(awake_platform::clock::mono_now().secs_until(d));
        }
        let err = {
            let mut g = self.ivars().last_error.lock().unwrap();
            if g.as_ref()
                .is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(15))
            {
                *g = None;
            }
            g.as_ref().map(|(m, _)| m.clone())
        };
        let busy = *self.ivars().busy.lock().unwrap();
        PANEL.with(|m| {
            if let Some(ui) = m.borrow().as_ref() {
                ui.update(self, &snap, err.as_deref(), busy);
            }
        });
    }
}

define_class!(
    // SAFETY: NSView subclass that only overrides `isFlipped`.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AwakeFlippedView"]
    struct FlippedView;

    unsafe impl NSObjectProtocol for FlippedView {}

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FlippedView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's designated initializer on a freshly allocated instance.
        unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, W, 100.0)] }
    }
}

define_class!(
    // SAFETY: NSView subclass that only overrides `isFlipped` and `drawRect:`; state is
    // in a Rust ivar.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AwakeGearBox"]
    #[ivars = Cell<f64>]
    struct GearBox;

    unsafe impl NSObjectProtocol for GearBox {}

    impl GearBox {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// A rounded box with a small pointer at the top that points up at the gear.
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let px = self.ivars().get();
            let body = rect(0.0, GEAR_POINTER, b.size.width, b.size.height - GEAR_POINTER);
            NSColor::quaternarySystemFillColor().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(body, 8.0, 8.0).fill();
            let tri = NSBezierPath::bezierPath();
            tri.moveToPoint(NSPoint::new(px - GEAR_POINTER - 1.0, GEAR_POINTER));
            tri.lineToPoint(NSPoint::new(px, 0.0));
            tri.lineToPoint(NSPoint::new(px + GEAR_POINTER + 1.0, GEAR_POINTER));
            tri.closePath();
            tri.fill();
        }
    }
);

/// Width of the caption under "Keep display on" (points).
const CAPTION_W: f64 = W - 2.0 * PAD - 60.0;

/// Height of the gear box's pointer (points).
const GEAR_POINTER: f64 = 6.0;

impl GearBox {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(0.0));
        // SAFETY: NSView's designated initializer on a freshly allocated instance.
        unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, W, 100.0)] }
    }

    /// Pointer position in the box's own coordinates.
    fn set_pointer_x(&self, x: f64) {
        self.ivars().set(x);
        self.setNeedsDisplay(true);
    }
}

/// macOS settings that decide what "display may sleep" means in practice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DisplayInfo {
    /// `pmset -g` `displaysleep` for the current power source, in minutes (0 = never).
    sleep_min: Option<u32>,
    lock: Option<ScreenLock>,
}

/// Lock Screen: "Require password after screen saver begins or display is turned off".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScreenLock {
    Off,
    Immediate,
    AfterSecs(u32),
}

fn read_display_info() -> DisplayInfo {
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .output()
            .ok()
            .map(|o| {
                let mut t = String::from_utf8_lossy(&o.stdout).into_owned();
                t.push_str(&String::from_utf8_lossy(&o.stderr));
                t
            })
    };
    DisplayInfo {
        sleep_min: run("/usr/bin/pmset", &["-g"]).and_then(|t| parse_display_sleep(&t)),
        lock: run("/usr/sbin/sysadminctl", &["-screenLock", "status"])
            .and_then(|t| parse_screen_lock(&t)),
    }
}

/// The ` displaysleep N` line of `pmset -g`.
fn parse_display_sleep(pmset: &str) -> Option<u32> {
    pmset.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        if it.next()? != "displaysleep" {
            return None;
        }
        it.next()?.parse().ok()
    })
}

/// `sysadminctl -screenLock status` logs `screenLock delay is 300 seconds`,
/// `screenLock delay is immediate` or `screenLock is off`.
fn parse_screen_lock(out: &str) -> Option<ScreenLock> {
    if out.contains("screenLock is off") {
        return Some(ScreenLock::Off);
    }
    let rest = out.split("screenLock delay is ").nth(1)?;
    if rest.starts_with("immediate") {
        return Some(ScreenLock::Immediate);
    }
    rest.split_whitespace()
        .next()?
        .parse()
        .ok()
        .map(ScreenLock::AfterSecs)
}

fn minutes(secs: u32) -> String {
    if secs < 60 {
        format!("{secs} s")
    } else {
        format!("{} min", secs / 60)
    }
}

/// The caption under "Keep display on": what happens to the display (and the lock
/// screen) with the switch as it is.
fn display_caption(info: Option<DisplayInfo>, keep_on: bool) -> Option<String> {
    if keep_on {
        return Some("The display stays on, so the Mac won't lock by itself.".into());
    }
    let info = info?;
    let m = info.sleep_min?;
    if m == 0 {
        return Some("The display never sleeps (macOS setting).".into());
    }
    let lock = match info.lock {
        Some(ScreenLock::Immediate) => ", then asks for your password".to_string(),
        Some(ScreenLock::AfterSecs(0)) => ", then asks for your password".to_string(),
        Some(ScreenLock::AfterSecs(s)) => format!(", password {} later", minutes(s)),
        Some(ScreenLock::Off) => ", no password needed".to_string(),
        None => String::new(),
    };
    Some(format!("The display turns off after {m} min idle{lock}."))
}

/// Second header line of an active session: what the display does, and when the Mac
/// locks.
fn display_line(policy: &str, info: Option<DisplayInfo>) -> String {
    match policy {
        "keep-on" => "display kept on · won't lock by itself".into(),
        "off-now" => "display off".into(),
        _ => match info.and_then(|i| i.sleep_min) {
            Some(0) => "display never sleeps (macOS setting)".into(),
            Some(m) => {
                let short = |s: u32| {
                    if s < 60 {
                        format!("{s}s")
                    } else {
                        format!("{}m", s / 60)
                    }
                };
                let lock = match info.and_then(|i| i.lock) {
                    Some(ScreenLock::Immediate | ScreenLock::AfterSecs(0)) => {
                        " · then locks".to_string()
                    }
                    Some(ScreenLock::AfterSecs(s)) => format!(" · locks {} later", short(s)),
                    Some(ScreenLock::Off) => " · no lock".to_string(),
                    None => String::new(),
                };
                format!("display off after {m}m{lock}")
            }
            None => "display may sleep".into(),
        },
    }
}

/// The active session's header text, shared by the panel and the status item tooltip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Header {
    /// `2:05:09`, `While running` or `Until stopped`.
    big: String,
    /// `left · ends 13:31` (`· 12h max` when "until stopped" was capped for lid-closed).
    line1: String,
    /// What the display does: `display off after 20m · locks 5m later`.
    line2: String,
}

fn watching_process(s: &Snapshot) -> bool {
    matches!(
        s.request.as_ref().map(|r| &r.end),
        Some(EndRequest::Pid(_) | EndRequest::App(_))
    )
}

fn active_header(s: &Snapshot, info: Option<DisplayInfo>) -> Option<Header> {
    if !s.active {
        return None;
    }
    let (big, mut line1) = match (s.remaining_secs, s.end_wall) {
        (Some(r), Some(w)) => (
            countdown(r),
            format!("left · ends {}", localtime::hm_string(w as i64)),
        ),
        (Some(r), None) => (countdown(r), "left".to_string()),
        _ if watching_process(s) => ("While running".to_string(), s.end_desc.clone()),
        _ => ("Until stopped".to_string(), "no end time".to_string()),
    };
    if let Some(cap) = cap_label(&s.end_desc) {
        line1.push_str(&format!(" · {cap} max"));
    }
    Some(Header {
        big,
        line1,
        line2: display_line(&s.display, info),
    })
}

/// `until stopped (daemon cap 12h)` → `12h`.
fn cap_label(end_desc: &str) -> Option<&str> {
    let rest = end_desc.split("(daemon cap ").nth(1)?;
    rest.split(')').next().filter(|c| !c.is_empty())
}

/// What the wheels currently say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picked {
    /// The `∞` preset: until stopped.
    Indefinite,
    For(u64),
    Until(u8, u8),
}

/// A label and an on/off switch on one row.
struct Row {
    label: Retained<NSTextField>,
    sw: Retained<NSSwitch>,
}

impl Row {
    fn set_hidden(&self, hidden: bool) {
        self.label.setHidden(hidden);
        self.sw.setHidden(hidden);
    }
    fn set_enabled(&self, on: bool) {
        self.sw.setEnabled(on);
        let c = if on {
            NSColor::labelColor()
        } else {
            NSColor::disabledControlTextColor()
        };
        self.label.setTextColor(Some(&c));
    }
    fn set_on(&self, on: bool) {
        self.sw.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
    }
}

/// Layout inputs; a change triggers a relayout (and a popover resize).
#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutKey {
    active: bool,
    more: bool,
    /// Height of the display caption (0 = hidden).
    caption_h: u32,
    lid_b: bool,
    unreliable: bool,
}

struct Panel {
    item: Retained<NSStatusItem>,
    popover: Retained<NSPopover>,
    root: Retained<FlippedView>,
    icon: Retained<NSImageView>,
    title: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
    /// Active only: the display line under the subtitle.
    subtitle2: Retained<NSTextField>,
    progress: Retained<NSProgressIndicator>,
    seps: [Retained<NSBox>; 3],
    mode: Retained<NSSegmentedControl>,
    wheel_a: Retained<WheelView>,
    wheel_b: Retained<WheelView>,
    /// ":" between the wheels in Until mode, empty in For mode.
    colon: Retained<NSTextField>,
    /// Captions under the wheels.
    cap_a: Retained<NSTextField>,
    cap_b: Retained<NSTextField>,
    presets: Vec<Retained<NSButton>>,
    extends: Vec<Retained<NSButton>>,
    primary: Retained<NSButton>,
    display_on: Row,
    lid_b: Row,
    lid_c: Row,
    login: Row,
    /// Under "Keep display on": the macOS display-sleep and lock settings.
    display_caption: Retained<NSTextField>,
    /// The box the gear expands (Open at login + status details).
    gear_box: Retained<GearBox>,
    gear_sep: Retained<NSBox>,
    unreliable: Retained<NSTextField>,
    footer: [Retained<NSButton>; 3],
    details: Retained<NSTextField>,
    /// The gear section (Open at login + status details) is expanded.
    show_more: Cell<bool>,
    /// The `∞` preset is selected (For mode); the wheels are faded.
    infinite: Cell<bool>,
    layout_key: Cell<Option<LayoutKey>>,
    /// (end_wall, total seconds) of the session the progress bar measures.
    total: Cell<(u64, u64)>,
    symbol: RefCell<String>,
    header_symbol: RefCell<String>,
    activity: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
    mtm: MainThreadMarker,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

/// Panel width and side padding (points).
const W: f64 = 288.0;
const PAD: f64 = 16.0;

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

/// Bundled template icons (21 × 18 pt SVG, embedded in the binary). Every other icon
/// name is an SF Symbol.
const ICON_CUP_IDLE: &str = "awake.cup.idle";
const ICON_CUP_ACTIVE: &str = "awake.cup.active";
const ICON_CUP_LID: &str = "awake.cup.lid";

fn icon_image(name: &str) -> Option<Retained<NSImage>> {
    let svg: &[u8] = match name {
        ICON_CUP_IDLE => include_bytes!("../assets/cup-idle.svg"),
        ICON_CUP_ACTIVE => include_bytes!("../assets/cup-active.svg"),
        ICON_CUP_LID => include_bytes!("../assets/cup-lid.svg"),
        _ => {
            return NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &ns(name),
                Some(&ns("awake")),
            );
        }
    };
    let img = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(svg))?;
    img.setAccessibilityDescription(Some(&ns("awake")));
    img.setTemplate(true);
    Some(img)
}

fn label(mtm: MainThreadMarker, text: &str, size: f64, secondary: bool) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize(size)));
    if secondary {
        l.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
    l
}

fn button(
    mtm: MainThreadMarker,
    title: &str,
    action: Sel,
    target: &MenuTarget,
    tag: u64,
) -> Retained<NSButton> {
    // SAFETY: `action` is a selector MenuTarget implements; the target lives for the
    // whole process (leaked in `run`).
    let b = unsafe {
        NSButton::buttonWithTitle_target_action(&ns(title), Some(target), Some(action), mtm)
    };
    b.setTag(tag as isize);
    b
}

fn switch(mtm: MainThreadMarker, action: Sel, target: &MenuTarget) -> Retained<NSSwitch> {
    let sw = NSSwitch::initWithFrame(NSSwitch::alloc(mtm), rect(0.0, 0.0, 38.0, 22.0));
    sw.setControlSize(NSControlSize::Small);
    // SAFETY: as in `button`.
    unsafe {
        sw.setTarget(Some(target));
        sw.setAction(Some(action));
    }
    sw
}

fn separator(mtm: MainThreadMarker) -> Retained<NSBox> {
    let b = NSBox::initWithFrame(NSBox::alloc(mtm), rect(0.0, 0.0, W, 1.0));
    b.setBoxType(NSBoxType::Separator);
    b
}

/// `2:05:09` (or `5:09` under an hour).
fn countdown(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Current local hour and minute.
fn local_hm() -> (i32, i32) {
    let s = localtime::hm_string(localtime::now_unix());
    let mut it = s.split(':').map(|p| p.parse::<i32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0))
}

fn wheel_changed() {
    PANEL.with(|p| {
        if let Some(p) = p.borrow().as_ref() {
            // Turning a wheel leaves `∞`.
            p.set_infinite(false);
            p.update_primary_title();
        }
    });
}

impl Panel {
    fn build(mtm: MainThreadMarker, target: &MenuTarget) -> Panel {
        let bar = NSStatusBar::systemStatusBar();
        // NSVariableStatusItemLength = -1.
        // SAFETY: statusItemWithLength: takes a CGFloat (f64 on arm64) and returns +0.
        let status_item: Retained<NSStatusItem> =
            unsafe { msg_send![&bar, statusItemWithLength: -1.0f64] };
        if let Some(b) = status_item.button(mtm) {
            // SAFETY: as in `button`.
            unsafe {
                b.setTarget(Some(target));
                b.setAction(Some(sel!(awClick:)));
            }
            b.sendActionOn(NSEventMask(
                NSEventMask::LeftMouseUp.0 | NSEventMask::RightMouseUp.0,
            ));
        }

        let root = FlippedView::new(mtm);
        let icon = NSImageView::new(mtm);
        let title = label(mtm, "", 13.0, false);
        let subtitle = label(mtm, "", 11.0, true);
        let subtitle2 = label(mtm, "", 11.0, true);
        let progress = NSProgressIndicator::new(mtm);
        progress.setStyle(NSProgressIndicatorStyle::Bar);
        progress.setIndeterminate(false);
        progress.setControlSize(NSControlSize::Small);
        progress.setMinValue(0.0);
        progress.setMaxValue(1.0);

        let labels = NSArray::from_retained_slice(&[ns("For"), ns("Until")]);
        // SAFETY: as in `button`.
        let mode = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &labels,
                NSSegmentSwitchTracking::SelectOne,
                Some(target),
                Some(sel!(awMode:)),
                mtm,
            )
        };
        mode.setSelectedSegment(0);

        let wheel_a = WheelView::new(mtm, rect(0.0, 0.0, 60.0, 90.0), 24, 1, false, wheel_changed);
        let wheel_b = WheelView::new(mtm, rect(0.0, 0.0, 60.0, 90.0), 12, 5, true, wheel_changed);
        wheel_a.set_value(1);
        let colon = label(mtm, "", 22.0, true);
        colon.setAlignment(NSTextAlignment::Center);
        let cap_a = label(mtm, "hours", 11.0, true);
        let cap_b = label(mtm, "minutes", 11.0, true);
        cap_a.setAlignment(NSTextAlignment::Center);
        cap_b.setAlignment(NSTextAlignment::Center);

        let chip = |t: &str, act: Sel, tag: u64| {
            let b = button(mtm, t, act, target, tag);
            b.setBezelStyle(NSBezelStyle::Push);
            b.setControlSize(NSControlSize::Small);
            b
        };
        let presets: Vec<_> = PRESETS
            .iter()
            .map(|(t, s)| chip(t, sel!(awPreset:), *s))
            .collect();
        let extends: Vec<_> = EXTENDS
            .iter()
            .map(|(t, s)| chip(t, sel!(awExtend:), *s))
            .collect();
        let primary = button(mtm, "Keep awake", sel!(awPrimary:), target, 0);
        primary.setBezelStyle(NSBezelStyle::Push);
        primary.setControlSize(NSControlSize::Large);
        primary.setKeyEquivalent(&ns("\r"));

        let row = |text: &str, act: Sel| Row {
            label: label(mtm, text, 13.0, false),
            sw: switch(mtm, act, target),
        };
        let display_on = row("Keep display on", sel!(awToggleDisplayOn:));
        let lid_b = row("Lid-closed mode", sel!(awToggleLidB:));
        let lid_c = row("Lid closed: block all sleep", sel!(awToggleLidC:));
        let login = row("Open at login", sel!(awLogin:));
        let display_caption = NSTextField::wrappingLabelWithString(&ns(""), mtm);
        display_caption.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        display_caption.setTextColor(Some(&NSColor::secondaryLabelColor()));
        display_caption.setPreferredMaxLayoutWidth(CAPTION_W);
        let gear_box = GearBox::new(mtm);
        let gear_sep = separator(mtm);
        let unreliable = NSTextField::wrappingLabelWithString(
            &ns("Lid mode unreliable. Use `awake --lid --no-sleep -t 1h` (needs awaked)."),
            mtm,
        );
        unreliable.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        unreliable.setTextColor(Some(&NSColor::systemOrangeColor()));

        let foot = |t: &str, act: Sel| {
            let b = button(mtm, t, act, target, 0);
            b.setBordered(false);
            b.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            b.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            b
        };
        let gear = foot("", sel!(awDetails:));
        gear.setImage(icon_image("gearshape").as_deref());
        gear.setToolTip(Some(&ns("Settings and details")));
        let footer = [
            foot("Display off", sel!(awDisplayOff:)),
            gear,
            foot("Quit", sel!(awQuit:)),
        ];
        let details = NSTextField::wrappingLabelWithString(&ns(""), mtm);
        details.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        details.setTextColor(Some(&NSColor::secondaryLabelColor()));

        let seps = [separator(mtm), separator(mtm), separator(mtm)];
        // The gear box goes first so it draws behind the rows placed on top of it.
        let views: Vec<&NSView> = [
            &**gear_box as &NSView,
            &gear_sep,
            &display_caption,
            &icon,
            &title,
            &subtitle,
            &subtitle2,
            &progress,
            &mode,
            &wheel_a,
            &wheel_b,
            &colon,
            &cap_a,
            &cap_b,
            &primary,
            &unreliable,
            &details,
        ]
        .into_iter()
        .chain(seps.iter().map(|s| &***s as &NSView))
        .chain(
            presets
                .iter()
                .chain(extends.iter())
                .map(|b| &***b as &NSView),
        )
        .chain(footer.iter().map(|b| &***b as &NSView))
        .chain(
            [&display_on, &lid_b, &lid_c, &login]
                .into_iter()
                .flat_map(|r| [&**r.label as &NSView, &***r.sw as &NSView]),
        )
        .collect();
        for v in views {
            root.addSubview(v);
        }

        let vc = NSViewController::new(mtm);
        vc.setView(&root);
        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        popover.setAnimates(true);
        popover.setContentViewController(Some(&vc));

        Panel {
            item: status_item,
            popover,
            root,
            icon,
            title,
            subtitle,
            subtitle2,
            progress,
            seps,
            mode,
            wheel_a,
            wheel_b,
            colon,
            cap_a,
            cap_b,
            presets,
            extends,
            primary,
            display_on,
            lid_b,
            lid_c,
            login,
            display_caption,
            gear_box,
            gear_sep,
            unreliable,
            footer,
            details,
            show_more: Cell::new(false),
            infinite: Cell::new(false),
            layout_key: Cell::new(None),
            total: Cell::new((0, 0)),
            symbol: RefCell::new(String::new()),
            header_symbol: RefCell::new(String::new()),
            activity: RefCell::new(None),
            mtm,
        }
    }

    fn toggle(&self, mtm: MainThreadMarker) {
        if self.popover.isShown() {
            // SAFETY: performClose: accepts a nil sender.
            unsafe { self.popover.performClose(None) };
            return;
        }
        let Some(button) = self.item.button(mtm) else {
            return;
        };
        // A right-click does not activate an accessory app, and an inactive popover draws
        // every control greyed out (no accent colours). Activate the app and make the
        // popover key so it renders as active straight away.
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        self.popover.showRelativeToRect_ofView_preferredEdge(
            button.bounds(),
            &button,
            NSRectEdge::MinY,
        );
        if let Some(w) = self.root.window() {
            w.makeKeyAndOrderFront(None);
        }
    }

    fn until_mode(&self) -> bool {
        self.mode.selectedSegment() == 1
    }

    fn picked(&self) -> Picked {
        let (a, b) = (self.wheel_a.value(), self.wheel_b.value());
        if self.infinite.get() && !self.until_mode() {
            Picked::Indefinite
        } else if self.until_mode() {
            Picked::Until(a as u8, b as u8)
        } else {
            Picked::For(a as u64 * 3600 + b as u64 * 60)
        }
    }

    fn set_infinite(&self, on: bool) {
        self.infinite.set(on);
        self.wheel_a.set_dimmed(on);
        self.wheel_b.set_dimmed(on);
    }

    /// A preset sets the wheels (switching to For mode) without starting anything.
    /// `∞` (0) fades the wheels instead.
    fn apply_preset(&self, secs: u64) {
        if self.until_mode() {
            self.mode.setSelectedSegment(0);
            self.mode_changed();
        }
        if secs == 0 {
            self.set_infinite(true);
        } else {
            self.set_infinite(false);
            self.wheel_a.set_value((secs / 3600) as i32);
            self.wheel_b.set_value((secs / 60 % 60) as i32);
        }
        self.update_primary_title();
    }

    fn mode_changed(&self) {
        self.set_infinite(false);
        if self.until_mode() {
            // Default: one hour from now, rounded up to 5 minutes.
            let (h, m) = local_hm();
            let total = h * 60 + m + 60 + 4;
            self.wheel_a.set_value((total / 60) % 24);
            self.wheel_b.set_value(total % 60 / 5 * 5);
            self.wheel_a.set_pad2(true);
            self.colon.setStringValue(&ns(":"));
        } else {
            self.wheel_a.set_pad2(false);
            self.wheel_a.set_value(1);
            self.wheel_b.set_value(0);
            self.colon.setStringValue(&ns(""));
        }
        self.update_primary_title();
    }

    fn update_primary_title(&self) {
        // Highlight the preset that matches the picker.
        let picked = self.picked();
        for b in &self.presets {
            let tag = b.tag() as u64;
            let on = match picked {
                Picked::Indefinite => tag == 0,
                Picked::For(s) => s > 0 && tag == s,
                Picked::Until(..) => false,
            };
            let accent = on.then(NSColor::controlAccentColor);
            b.setBezelColor(accent.as_deref());
        }
        if self.primary.title().to_string() == "Stop" {
            return;
        }
        let (t, ok) = match picked {
            Picked::Indefinite => ("Keep awake until stopped".to_string(), true),
            Picked::For(0) => ("Pick a duration".to_string(), false),
            Picked::For(s) => (format!("Keep awake for {}", format_duration(s)), true),
            Picked::Until(h, m) => (format!("Keep awake until {h:02}:{m:02}"), true),
        };
        self.primary.setTitle(&ns(&t));
        self.primary.setEnabled(ok);
    }

    fn set_status_icon(&self, name: &str) {
        if *self.symbol.borrow() == name {
            return;
        }
        *self.symbol.borrow_mut() = name.to_string();
        if let Some(button) = self.item.button(self.mtm) {
            match icon_image(name) {
                Some(img) => {
                    button.setImage(Some(&img));
                    button.setTitle(&ns(""));
                }
                None => button.setTitle(&ns("awake")),
            }
        }
    }

    fn set_header_icon(&self, name: &str) {
        if *self.header_symbol.borrow() == name {
            return;
        }
        *self.header_symbol.borrow_mut() = name.to_string();
        self.icon.setImage(icon_image(name).as_deref());
    }

    fn layout(&self, key: LayoutKey) {
        let inner = W - 2.0 * PAD;
        let mut y = 14.0;
        // Header.
        self.icon.setFrame(rect(PAD, y + 4.0, 26.0, 22.0));
        if key.active {
            self.title
                .setFrame(rect(PAD + 38.0, y - 4.0, inner - 38.0, 30.0));
            self.subtitle
                .setFrame(rect(PAD + 38.0, y + 26.0, inner - 38.0, 16.0));
            self.subtitle2.setHidden(false);
            self.subtitle2
                .setFrame(rect(PAD + 38.0, y + 41.0, inner - 38.0, 16.0));
            y += 64.0;
            self.progress.setHidden(false);
            self.progress.setFrame(rect(PAD, y, inner, 8.0));
            y += 16.0;
        } else {
            self.title.setFrame(rect(PAD + 38.0, y, inner - 38.0, 18.0));
            self.subtitle
                .setFrame(rect(PAD + 38.0, y + 18.0, inner - 38.0, 16.0));
            self.subtitle2.setHidden(true);
            self.progress.setHidden(true);
            y += 44.0;
        }
        self.seps[0].setFrame(rect(PAD, y, inner, 1.0));
        y += 12.0;

        // Time picker (idle only).
        let idle = !key.active;
        for v in [
            &**self.mode as &NSView,
            &self.wheel_a,
            &self.wheel_b,
            &self.colon,
            &self.cap_a,
            &self.cap_b,
        ] {
            v.setHidden(!idle);
        }
        if idle {
            let mw = 150.0;
            self.mode.setFrame(rect((W - mw) / 2.0, y, mw, 24.0));
            y += 34.0;
            // Same positions in For and Until mode: [h] [m] centred, captions underneath,
            // and a ":" in the gap that only Until mode fills.
            let (ww, gap) = (64.0, 28.0);
            let xa = (W - 2.0 * ww - gap) / 2.0;
            let xb = xa + ww + gap;
            self.wheel_a.setFrame(rect(xa, y, ww, 90.0));
            self.wheel_b.setFrame(rect(xb, y, ww, 90.0));
            self.colon.setFrame(rect(xa + ww, y + 29.0, gap, 30.0));
            self.cap_a
                .setFrame(rect(xa - 10.0, y + 93.0, ww + 20.0, 15.0));
            self.cap_b
                .setFrame(rect(xb - 10.0, y + 93.0, ww + 20.0, 15.0));
            y += 118.0;
        }

        // Presets (idle) or extend buttons (active).
        let (show, hide) = if idle {
            (&self.presets, &self.extends)
        } else {
            (&self.extends, &self.presets)
        };
        for b in hide {
            b.setHidden(true);
        }
        let n = show.len() as f64;
        let gap = 6.0;
        let bw = (inner - gap * (n - 1.0)) / n;
        for (i, b) in show.iter().enumerate() {
            b.setHidden(false);
            b.setFrame(rect(PAD + i as f64 * (bw + gap), y, bw, 24.0));
        }
        y += 34.0;
        self.primary.setFrame(rect(PAD, y, inner, 32.0));
        y += 44.0;
        self.seps[1].setFrame(rect(PAD, y, inner, 1.0));
        y += 10.0;

        // Switch rows.
        let place = |r: &Row, visible: bool, y: &mut f64| {
            r.set_hidden(!visible);
            if visible {
                r.label.setFrame(rect(PAD, *y + 3.0, inner - 50.0, 18.0));
                r.sw.setFrame(rect(W - PAD - 36.0, *y + 2.0, 36.0, 20.0));
                *y += 28.0;
            }
        };
        place(&self.display_on, true, &mut y);
        self.display_caption.setHidden(key.caption_h == 0);
        if key.caption_h > 0 {
            let h = f64::from(key.caption_h);
            self.display_caption
                .setFrame(rect(PAD, y - 5.0, CAPTION_W, h));
            y += h + 3.0;
        }
        place(&self.lid_b, key.lid_b, &mut y);
        place(&self.lid_c, true, &mut y);
        self.unreliable.setHidden(!key.unreliable);
        if key.unreliable {
            self.unreliable.setFrame(rect(PAD, y, inner, 30.0));
            y += 34.0;
        }
        y += 2.0;
        self.seps[2].setFrame(rect(PAD, y, inner, 1.0));
        y += 6.0;

        // Footer: Display off · gear · Quit.
        let fw = inner / 3.0;
        for (i, b) in self.footer.iter().enumerate() {
            b.setFrame(rect(PAD + i as f64 * fw, y, fw, 22.0));
        }
        y += 26.0;

        // Gear section: one-time settings, then the status details, in a box that
        // points up at the gear.
        let more = key.more;
        // Filled gear while its section is open.
        self.footer[1]
            .setImage(icon_image(if more { "gearshape.fill" } else { "gearshape" }).as_deref());
        let tint = if more {
            NSColor::labelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        self.footer[1].setContentTintColor(Some(&tint));
        let box_top = y;
        let gear_x = PAD + inner / 2.0;
        if more {
            y += GEAR_POINTER + 6.0;
        }
        let inner = inner - 20.0;
        let pad = PAD + 10.0;
        let mut place = |r: &Row, visible: bool| {
            r.set_hidden(!visible);
            if visible {
                r.label.setFrame(rect(pad, y + 3.0, inner - 50.0, 18.0));
                r.sw.setFrame(rect(pad + inner - 36.0, y + 2.0, 36.0, 20.0));
                y += 28.0;
            }
        };
        place(&self.login, more);
        self.details.setHidden(!more);
        self.gear_sep.setHidden(!more);
        self.gear_box.setHidden(!more);
        if more {
            y += 2.0;
            self.gear_sep.setFrame(rect(pad, y, inner, 1.0));
            y += 7.0;
            self.details.setFrame(rect(pad, y, inner, 7.0 * 15.0));
            y += 7.0 * 15.0 + 8.0;
            self.gear_box
                .setFrame(rect(PAD, box_top, W - 2.0 * PAD, y - box_top));
            self.gear_box.set_pointer_x(gear_x - PAD);
        }
        y += 8.0;

        self.root.setFrameSize(NSSize::new(W, y));
        self.popover.setContentSize(NSSize::new(W, y));
    }

    fn update(&self, target: &MenuTarget, s: &Snapshot, err: Option<&str>, busy: bool) {
        let st = target.ivars();
        let b_compiled = crate::bowner::compiled_in();
        // Display caption (its height feeds the layout).
        let info = *st.display_info.lock().unwrap();
        let keep_on = if s.active {
            s.display == "keep-on"
        } else {
            st.keep_display_on.get()
        };
        // While active, the header's display line says the same thing (live).
        let caption = if s.active {
            None
        } else {
            display_caption(info, keep_on)
        };
        let caption_h = match &caption {
            Some(c) => {
                if self.display_caption.stringValue().to_string() != *c {
                    self.display_caption.setStringValue(&ns(c));
                }
                self.display_caption
                    .sizeThatFits(NSSize::new(CAPTION_W, 1000.0))
                    .height
                    .ceil() as u32
            }
            None => 0,
        };
        let key = LayoutKey {
            active: s.active,
            more: self.show_more.get(),
            caption_h,
            lid_b: b_compiled,
            unreliable: s.lid_unreliable || (b_compiled && s.b_unavailable.is_some()),
        };
        if self.layout_key.get() != Some(key) {
            self.layout_key.set(Some(key));
            self.layout(key);
        }

        // Status item icon and tooltip.
        let lid_active = s.active && s.lid != "off";
        let warn =
            s.warning.is_some() || err.is_some() || (s.active && s.lid == "b" && s.lid_unreliable);
        let cup = if lid_active {
            ICON_CUP_LID
        } else if s.active {
            ICON_CUP_ACTIVE
        } else {
            ICON_CUP_IDLE
        };
        self.set_status_icon(if warn {
            "exclamationmark.triangle"
        } else {
            cup
        });
        self.set_header_icon(cup);
        // The tooltip uses the panel header's wording.
        let header = active_header(s, info);
        if let Some(b) = self.item.button(self.mtm) {
            let tip = match &header {
                Some(h) => {
                    // `1:59:57 left · ends 14:53`, or just `until stopped`.
                    let first = if s.remaining_secs.is_some() {
                        format!("{} {}", h.big, h.line1)
                    } else if watching_process(s) {
                        h.line1.clone()
                    } else {
                        h.big.to_lowercase()
                    };
                    let mut t = format!("awake — {first}\n{}", h.line2);
                    if s.lid == "c" {
                        t.push_str("\nstays awake with the lid closed");
                    }
                    t
                }
                None => {
                    "awake — not active\nclick to keep awake · right-click for options".to_string()
                }
            };
            if b.toolTip().map(|t| t.to_string()) != Some(tip.clone()) {
                b.setToolTip(Some(&ns(&tip)));
            }
        }

        // Header.
        let power = match (s.power_source.as_str(), s.battery_pct) {
            ("battery", Some(p)) => format!("Battery {p} % · on battery"),
            ("ac", Some(p)) => format!("Battery {p} % · on AC"),
            ("ac", None) => "On AC (no battery)".to_string(),
            _ => "Power: unknown".to_string(),
        };
        if s.active {
            // SAFETY: reading AppKit's constant font weight.
            let weight = unsafe { NSFontWeightSemibold };
            self.title
                .setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
                    24.0, weight,
                )));
            let h = header.clone().unwrap_or_default();
            if self.subtitle2.stringValue().to_string() != h.line2 {
                self.subtitle2.setStringValue(&ns(&h.line2));
            }
            self.title.setStringValue(&ns(&h.big));
            self.subtitle.setStringValue(&ns(&h.line1));
            // Progress: remaining fraction of the session as first seen.
            match (s.remaining_secs, s.end_wall) {
                (Some(r), Some(w)) => {
                    let (tw, mut tot) = self.total.get();
                    if tw != w || r > tot {
                        tot = r.max(1);
                        self.total.set((w, tot));
                    }
                    self.progress.setHidden(false);
                    self.progress.setDoubleValue(r as f64 / tot as f64);
                }
                // No end time (∞, or a process end): a full bar that never counts down.
                _ => {
                    self.progress.setHidden(false);
                    self.progress.setDoubleValue(1.0);
                }
            }
        } else {
            self.title
                .setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
            self.title.setStringValue(&ns("Not active"));
            let sub = if s.thermal == "nominal" {
                power.clone()
            } else {
                format!("{power} · thermal {}", s.thermal)
            };
            self.subtitle.setStringValue(&ns(&sub));
        }
        let (sub_text, red) = match (err, busy) {
            (Some(e), _) => (Some(format!("⚠ {e}")), true),
            (None, true) => (Some("starting…".to_string()), false),
            _ => (None, false),
        };
        if let Some(t) = sub_text {
            self.subtitle.setStringValue(&ns(&t));
        }
        let c = if red {
            NSColor::systemRedColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        self.subtitle.setTextColor(Some(&c));

        // Primary button.
        if s.active {
            self.primary.setTitle(&ns("Stop"));
            self.primary.setEnabled(true);
            self.primary.setBezelColor(Some(&NSColor::systemRedColor()));
        } else {
            if self.primary.title().to_string() == "Stop" {
                self.primary.setTitle(&ns(""));
            }
            self.primary.setBezelColor(None);
            self.update_primary_title();
        }
        for b in &self.extends {
            b.setEnabled(can_extend(s, b.tag() as u64));
        }

        // Toggles reflect the active session if there is one, else the preferences.
        if s.active {
            st.keep_display_on.set(s.display == "keep-on");
            st.lid_b.set(s.lid == "b");
            st.lid_c.set(s.lid == "c");
        }
        self.display_on.set_on(st.keep_display_on.get());
        self.lid_b.set_on(st.lid_b.get());
        self.lid_c.set_on(st.lid_c.get());
        self.login.set_on(setup::login_item_installed());
        self.lid_b
            .set_enabled(b_compiled && (s.b_unavailable.is_none() || st.lid_b.get()));
        if let Some(r) = &s.b_unavailable {
            self.lid_b.sw.setToolTip(Some(&ns(r)));
        }
        self.lid_c.set_enabled(s.daemon_installed || st.lid_c.get());
        let c_tip = ns(if s.daemon_installed {
            "Keeps the Mac awake with the lid closed (mechanism C via awaked)"
        } else {
            "From the awake source folder, run scripts/install-daemon.sh first"
        });
        self.lid_c.sw.setToolTip(Some(&c_tip));
        self.lid_c.label.setToolTip(Some(&c_tip));

        // Details.
        if self.show_more.get() {
            let lid = match s.lid_closed {
                Some(true) => "closed",
                Some(false) => "open",
                None => "n/a",
            };
            let yn = |v: Option<bool>| match v {
                Some(true) => "yes",
                Some(false) => "no",
                None => "n/a",
            };
            let lines = [
                power,
                format!("Thermal: {}", s.thermal),
                format!("Lid: {lid} · Desktop mode: {}", yn(s.desktop_mode)),
                format!("B asserted by awake: {}", yn(Some(s.b_asserted))),
                format!(
                    "SleepDisabled: {} (persisted {})",
                    match s.sleep_disabled_live {
                        Some(true) => "1",
                        Some(false) => "0",
                        None => "?",
                    },
                    s.sleep_disabled_persisted
                ),
                format!("Unexpected sleeps this session: {}", s.unexpected_sleeps),
                match s.cooldown_secs {
                    Some(c) => format!("Thermal cooldown: {} left", format_duration(c)),
                    None => format!(
                        "Mechanism: {}",
                        if s.active {
                            s.mechanism.as_str()
                        } else {
                            "none"
                        }
                    ),
                },
            ];
            self.details.setStringValue(&ns(&lines.join("\n")));
        }

        // App Nap: hold an activity while a session is active. UserInitiated would also
        // disable idle sleep (a second assertion without our timeout), so use the
        // variant that allows idle sleep. See ADR-0003.
        let mut act = self.activity.borrow_mut();
        if s.active && act.is_none() {
            let opts = NSActivityOptions(
                NSActivityOptions::UserInitiatedAllowingIdleSystemSleep.0
                    | NSActivityOptions::LatencyCritical.0,
            );
            *act = Some(
                NSProcessInfo::processInfo()
                    .beginActivityWithOptions_reason(opts, &ns("awake session active")),
            );
        } else if !s.active
            && let Some(a) = act.take()
        {
            // SAFETY: ending the activity token we began.
            unsafe { NSProcessInfo::processInfo().endActivity(&a) };
        }
    }
}

pub fn run() -> i32 {
    signals::block_handled();
    let launched_by_launchd = std::env::var("XPC_SERVICE_NAME")
        .map(|v| v == paths::LABEL_MENUBAR)
        .unwrap_or(false);
    let guard = match agent::acquire() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("awake: {e}");
            log::warn("menubar_refused", &log::field(&e.msg));
            // A login-item launch must exit 0 so KeepAlive{SuccessfulExit=false} does not
            // relaunch it in a loop.
            return if launched_by_launchd {
                0
            } else {
                e.exit_code()
            };
        }
    };
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("awake: the menu bar must run on the main thread");
        return 1;
    };
    let h = agent::start_background(guard);
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let target = MenuTarget::new(
        mtm,
        State {
            h,
            keep_display_on: Cell::new(false),
            lid_b: Cell::new(false),
            lid_c: Cell::new(false),
            last_error: Arc::new(Mutex::new(None)),
            busy: Arc::new(Mutex::new(false)),
            ticks: Cell::new(0),
            display_info: Arc::new(Mutex::new(None)),
        },
    );
    let panel = Panel::build(mtm, &target);
    PANEL.with(|m| *m.borrow_mut() = Some(panel));
    target.reload_display_info();
    target.refresh();
    // SAFETY: valid target and selector; the timer is retained by the run loop.
    let _timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            0.5,
            &target,
            sel!(awTick:),
            None,
            true,
        )
    };
    // Debug builds only: open the panel once at startup (screenshots / manual checks).
    #[cfg(debug_assertions)]
    if std::env::var("AWAKE_DEBUG_OPEN_MENU").is_ok() {
        let none: Option<&AnyObject> = None;
        // SAFETY: awShowPanel: is implemented by MenuTarget, which lives for the process.
        let _: () = unsafe {
            msg_send![&*target, performSelector: sel!(awShowPanel:), withObject: none, afterDelay: 1.0f64]
        };
    }
    // The target lives for the whole process.
    std::mem::forget(target);
    log::info("menubar_started", "");
    app.run();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extending_a_process_session_preserves_its_target_and_guards() {
        use awake_core::{MonoNs, session::build_spec};
        let now = MonoNs::from_secs(100);
        for target in [EndRequest::Pid(42), EndRequest::App("Safari".into())] {
            let original = Request {
                end: target.clone(),
                deadline: Some(EndRequest::For(600)),
                min_battery: Some(40),
                max_secs: Some(1800),
                ..Default::default()
            };
            let snap = Snapshot {
                request_deadline: Some(now.plus_secs(540)),
                request_max_deadline: Some(now.plus_secs(1740)),
                ..Default::default()
            };
            assert!(can_extend(&snap, 900));
            assert!(!can_extend(&snap, 1800));
            assert!(!can_extend(&snap, 0));
            let mut req = crate::engine::current_request(
                &original,
                snap.request_deadline,
                snap.request_max_deadline,
                now,
                1000,
            );
            extend_request(&mut req, 540, 900);
            let spec = build_spec(&req, now, 1000).unwrap();
            assert_eq!(spec.effective_deadline(), Some(now.plus_secs(1440)));
            assert_eq!(spec.guards.max_secs, Some(1740));
            assert_eq!(spec.guards.min_battery_pct, Some(40));
            assert_eq!(req.end, target);

            req.max_secs = None;
            extend_request(&mut req, 1440, 0);
            assert_eq!(req.end, target);
            assert_eq!(
                build_spec(&req, now, 1000).unwrap().effective_deadline(),
                None
            );
        }
    }

    #[test]
    fn untimed_process_header_names_the_target() {
        let s = Snapshot {
            active: true,
            request: Some(Request {
                end: EndRequest::App("Safari".into()),
                ..Default::default()
            }),
            end_desc: "while Safari runs".into(),
            ..Default::default()
        };
        let header = active_header(&s, None).unwrap();
        assert_eq!(header.big, "While running");
        assert_eq!(header.line1, "while Safari runs");
    }

    #[test]
    fn parses_display_sleep() {
        let pmset = " sleep                1 (sleep prevented by awake)\n displaysleep         20\n disksleep 10\n";
        assert_eq!(parse_display_sleep(pmset), Some(20));
        assert_eq!(parse_display_sleep(" displaysleep 0\n"), Some(0));
        assert_eq!(parse_display_sleep(" sleep 1\n"), None);
    }

    #[test]
    fn parses_screen_lock() {
        let log = "2026-12-07 12:23:31.405 sysadminctl[1:2] screenLock delay is 300 seconds\n";
        assert_eq!(parse_screen_lock(log), Some(ScreenLock::AfterSecs(300)));
        assert_eq!(
            parse_screen_lock("x screenLock delay is immediate\n"),
            Some(ScreenLock::Immediate)
        );
        assert_eq!(
            parse_screen_lock("x screenLock is off\n"),
            Some(ScreenLock::Off)
        );
        assert_eq!(parse_screen_lock("garbage"), None);
    }

    #[test]
    fn cap_labels() {
        assert_eq!(cap_label("until stopped (daemon cap 12h)"), Some("12h"));
        assert_eq!(cap_label("for 4h"), None);
    }

    #[test]
    fn display_lines() {
        let info = DisplayInfo {
            sleep_min: Some(20),
            lock: Some(ScreenLock::AfterSecs(300)),
        };
        assert_eq!(
            display_line("may-sleep", Some(info)),
            "display off after 20m · locks 5m later"
        );
        assert_eq!(display_line("may-sleep", None), "display may sleep");
        assert!(display_line("keep-on", Some(info)).starts_with("display kept on"));
    }

    #[test]
    fn captions() {
        let info = DisplayInfo {
            sleep_min: Some(20),
            lock: Some(ScreenLock::AfterSecs(300)),
        };
        assert_eq!(
            display_caption(Some(info), false).unwrap(),
            "The display turns off after 20 min idle, password 5 min later."
        );
        assert!(
            display_caption(Some(info), true)
                .unwrap()
                .contains("stays on")
        );
        assert_eq!(display_caption(None, false), None);
    }
}
