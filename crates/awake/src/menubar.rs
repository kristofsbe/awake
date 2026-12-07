//! `awake menubar` (SPEC §11): the agent plus a native `NSStatusItem` built with objc2.
//!
//! Threads: AppKit on the main thread; the engine and the agent socket as in the
//! headless agent. A 1 s `NSTimer` refreshes the menu from the engine `Snapshot`. Menu
//! actions never block the main thread: starting a session (which may wait for awaked)
//! runs on a short-lived worker thread.

use crate::agent;
use crate::engine::EngineHandle;
use crate::setup;
use crate::snapshot::Snapshot;
use awake_core::session::{DisplayPolicy, EndRequest, LidMode, Request};
use awake_core::time::format_duration;
use awake_platform::{localtime, log, paths, signals};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSControlStateValueOff, NSControlStateValueOn,
    NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
};
use objc2_foundation::{
    NSActivityOptions, NSData, NSObjectProtocol, NSProcessInfo, NSString, NSTimer,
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

const DURATIONS: [(&str, u64); 6] = [
    ("30 min", 30 * 60),
    ("1 h", 3600),
    ("2 h", 2 * 3600),
    ("4 h", 4 * 3600),
    ("8 h", 8 * 3600),
    ("Until stopped", 0),
];

pub struct State {
    h: EngineHandle,
    keep_display_on: Cell<bool>,
    lid_b: Cell<bool>,
    lid_c: Cell<bool>,
    /// The last error from a background action, shown in the status line for 15 s.
    last_error: Arc<Mutex<Option<(String, Instant)>>>,
    busy: Arc<Mutex<bool>>,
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
        #[unsafe(method(awKeep:))]
        fn aw_keep(&self, sender: Option<&AnyObject>) {
            let tag: isize = match sender {
                // SAFETY: the sender of these actions is always an NSMenuItem.
                Some(s) => unsafe { msg_send![s, tag] },
                None => 0,
            };
            self.start_with(tag.max(0) as u64);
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

        #[unsafe(method(awStop:))]
        fn aw_stop(&self, _sender: Option<&AnyObject>) {
            let h = self.ivars().h.clone();
            std::thread::spawn(move || h.stop());
        }

        #[unsafe(method(awLogin:))]
        fn aw_login(&self, _sender: Option<&AnyObject>) {
            if setup::login_item_installed() {
                setup::remove_login_item();
            } else {
                match setup::current_bin() {
                    Ok(bin) => {
                        if let Err(e) = setup::install_login_item(&bin) {
                            *self.ivars().last_error.lock().unwrap() = Some((format!("login item: {e}"), Instant::now()));
                        }
                    }
                    Err(e) => *self.ivars().last_error.lock().unwrap() = Some((format!("login item: {e}"), Instant::now())),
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
            self.refresh();
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, state: State) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(state);
        // SAFETY: NSObject's designated initializer on a freshly allocated instance.
        unsafe { msg_send![super(this), init] }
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

    /// Starts (or replaces) a session for `secs` (0 = until stopped) with the current
    /// toggles, on a worker thread.
    fn start_with(&self, secs: u64) {
        let s = self.ivars();
        let lid = self.lid_mode();
        let end = match (secs, lid) {
            (0, LidMode::NoSleep) => c_until_stopped(),
            (0, _) => EndRequest::Indefinite,
            (n, _) => EndRequest::For(n),
        };
        let req = Request {
            end,
            display: if s.keep_display_on.get() {
                DisplayPolicy::KeepOn
            } else {
                DisplayPolicy::MaySleep
            },
            lid,
            ..Request::default()
        };
        self.submit(req);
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

    /// Re-applies the toggles to the active session. Everything else is kept as it was
    /// started: the end condition (PID, app, deadline: the same absolute time) and any
    /// custom guards from `awake start`.
    fn reapply(&self) {
        let snap = self.ivars().h.snapshot();
        if snap.active
            && let Some(orig) = snap.request.as_ref()
        {
            let wall = awake_core::platform::unix_secs(std::time::SystemTime::now());
            let mut req = crate::engine::current_request(
                orig,
                snap.request_deadline,
                awake_platform::clock::mono_now(),
                wall,
            );
            let lid = self.lid_mode();
            let c_pseudo = matches!(&req.end, EndRequest::Until { desc, .. } if desc.starts_with(C_UNTIL_STOPPED_DESC));
            if lid == LidMode::NoSleep && req.end == EndRequest::Indefinite {
                req.end = c_until_stopped();
            } else if lid != LidMode::NoSleep && c_pseudo {
                req.end = EndRequest::Indefinite;
            }
            req.lid = lid;
            req.display = if self.ivars().keep_display_on.get() {
                DisplayPolicy::KeepOn
            } else {
                DisplayPolicy::MaySleep
            };
            self.submit(req);
        }
        self.refresh();
    }

    fn refresh(&self) {
        let snap = self.ivars().h.snapshot();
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
        MENU.with(|m| {
            if let Some(ui) = m.borrow().as_ref() {
                ui.update(self, &snap, err.as_deref(), busy);
            }
        });
    }
}

struct Ui {
    item: Retained<NSStatusItem>,
    _menu: Retained<NSMenu>,
    status: Retained<NSMenuItem>,
    display_on: Retained<NSMenuItem>,
    lid_b: Retained<NSMenuItem>,
    lid_c: Retained<NSMenuItem>,
    unreliable: Retained<NSMenuItem>,
    stop: Retained<NSMenuItem>,
    details: Vec<Retained<NSMenuItem>>,
    login: Retained<NSMenuItem>,
    symbol: RefCell<String>,
    activity: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
    mtm: MainThreadMarker,
}

thread_local! {
    static MENU: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

/// Bundled template icons (22 × 18 pt SVG, embedded in the binary). Every other icon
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
    Some(img)
}

fn item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    target: &MenuTarget,
) -> Retained<NSMenuItem> {
    // SAFETY: plain initializer; `action` is a selector MenuTarget implements.
    let it = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &ns(title),
            action,
            &ns(""),
        )
    };
    if action.is_some() {
        // SAFETY: the target is retained for the life of the process (leaked below).
        unsafe { it.setTarget(Some(target)) };
    } else {
        it.setEnabled(false);
    }
    it
}

fn set_checked(it: &NSMenuItem, on: bool) {
    it.setState(if on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
}

fn yn(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "yes",
        Some(false) => "no",
        None => "n/a",
    }
}

impl Ui {
    fn build(mtm: MainThreadMarker, target: &MenuTarget) -> Ui {
        let bar = NSStatusBar::systemStatusBar();
        // NSVariableStatusItemLength = -1 (sent directly to avoid the CGFloat feature).
        // SAFETY: statusItemWithLength: takes a CGFloat (f64 on arm64) and returns +0.
        let status_item: Retained<NSStatusItem> =
            unsafe { msg_send![&bar, statusItemWithLength: -1.0f64] };
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);

        let status = item(mtm, "Awake", None, target);
        menu.addItem(&status);
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let keep = item(mtm, "Keep awake", None, target);
        keep.setEnabled(true);
        let sub = NSMenu::new(mtm);
        sub.setAutoenablesItems(false);
        for (title, secs) in DURATIONS {
            let it = item(mtm, title, Some(sel!(awKeep:)), target);
            it.setTag(secs as isize);
            sub.addItem(&it);
        }
        keep.setSubmenu(Some(&sub));
        menu.addItem(&keep);

        menu.addItem(&item(
            mtm,
            "Turn display off now",
            Some(sel!(awDisplayOff:)),
            target,
        ));
        let display_on = item(
            mtm,
            "Keep display on",
            Some(sel!(awToggleDisplayOn:)),
            target,
        );
        menu.addItem(&display_on);
        let lid_b = item(mtm, "Lid-closed mode", Some(sel!(awToggleLidB:)), target);
        menu.addItem(&lid_b);
        let lid_c = item(
            mtm,
            "Lid-closed: block all sleep (needs awaked)",
            Some(sel!(awToggleLidC:)),
            target,
        );
        menu.addItem(&lid_c);
        let unreliable = item(
            mtm,
            "Lid mode unreliable. Use `awake --lid --no-sleep` (needs awaked).",
            None,
            target,
        );
        unreliable.setHidden(true);
        menu.addItem(&unreliable);
        let stop = item(mtm, "Stop", Some(sel!(awStop:)), target);
        menu.addItem(&stop);
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let det = item(mtm, "Details", None, target);
        det.setEnabled(true);
        let dsub = NSMenu::new(mtm);
        dsub.setAutoenablesItems(false);
        let details: Vec<_> = (0..7).map(|_| item(mtm, "", None, target)).collect();
        for d in &details {
            dsub.addItem(d);
        }
        det.setSubmenu(Some(&dsub));
        menu.addItem(&det);

        let login = item(mtm, "Open at login", Some(sel!(awLogin:)), target);
        menu.addItem(&login);
        menu.addItem(&item(mtm, "Quit", Some(sel!(awQuit:)), target));
        status_item.setMenu(Some(&menu));

        Ui {
            item: status_item,
            _menu: menu,
            status,
            display_on,
            lid_b,
            lid_c,
            unreliable,
            stop,
            details,
            login,
            symbol: RefCell::new(String::new()),
            activity: RefCell::new(None),
            mtm,
        }
    }

    fn set_symbol(&self, name: &str) {
        if *self.symbol.borrow() == name {
            return;
        }
        *self.symbol.borrow_mut() = name.to_string();
        if let Some(button) = self.item.button(self.mtm) {
            match icon_image(name) {
                Some(img) => {
                    img.setTemplate(true);
                    button.setImage(Some(&img));
                    button.setTitle(&ns(""));
                }
                None => button.setTitle(&ns("awake")),
            }
        }
    }

    fn update(&self, target: &MenuTarget, s: &Snapshot, err: Option<&str>, busy: bool) {
        let st = target.ivars();
        // Status line.
        let line = match (err, busy) {
            (Some(e), _) => format!("⚠ {e}"),
            (None, true) => "Awake — starting…".to_string(),
            (None, false) if s.active => {
                let mut l = format!("Awake — {}", s.status_line());
                if let Some(w) = s.end_wall
                    && s.remaining_secs.is_some()
                {
                    l.push_str(&format!(" (ends {})", localtime::hm_string(w as i64)));
                }
                if s.end_desc.contains("daemon cap") {
                    l.push_str(" · daemon cap");
                }
                l
            }
            (None, false) => format!("Awake — {}", s.status_line()),
        };
        self.status.setTitle(&ns(&line));

        // Icon.
        let lid_active = s.active && s.lid != "off";
        let warn =
            s.warning.is_some() || err.is_some() || (s.active && s.lid == "b" && s.lid_unreliable);
        let sym = if warn {
            "exclamationmark.triangle"
        } else if lid_active {
            ICON_CUP_LID
        } else if s.active {
            ICON_CUP_ACTIVE
        } else {
            ICON_CUP_IDLE
        };
        self.set_symbol(sym);

        // Toggles reflect the active session if there is one, else the preferences.
        if s.active {
            st.keep_display_on.set(s.display == "keep-on");
            st.lid_b.set(s.lid == "b");
            st.lid_c.set(s.lid == "c");
        }
        set_checked(&self.display_on, st.keep_display_on.get());
        set_checked(&self.lid_b, st.lid_b.get());
        set_checked(&self.lid_c, st.lid_c.get());

        let b_compiled = crate::bowner::compiled_in();
        self.lid_b.setHidden(!b_compiled);
        self.lid_b
            .setEnabled(b_compiled && (s.b_unavailable.is_none() || st.lid_b.get()));
        if let Some(r) = &s.b_unavailable {
            self.lid_b.setToolTip(Some(&ns(r)));
        }
        self.lid_c.setEnabled(s.daemon_installed || st.lid_c.get());
        self.lid_c.setToolTip(Some(&ns(if s.daemon_installed {
            "mechanism C via awaked"
        } else {
            "install with: sudo awake daemon install"
        })));
        self.unreliable
            .setHidden(!(s.lid_unreliable || (b_compiled && s.b_unavailable.is_some())));
        self.stop.setEnabled(s.active);
        set_checked(&self.login, setup::login_item_installed());

        // Details.
        let power = match (s.power_source.as_str(), s.battery_pct) {
            ("battery", Some(p)) => format!("Battery {p} % · on battery"),
            ("ac", Some(p)) => format!("Battery {p} % · on AC"),
            ("ac", None) => "On AC (no battery)".to_string(),
            _ => "Power: unknown".to_string(),
        };
        let lid = match s.lid_closed {
            Some(true) => "closed",
            Some(false) => "open",
            None => "n/a",
        };
        let texts = [
            power,
            format!("Thermal: {}", s.thermal),
            format!("Lid: {lid} · Desktop mode: {}", yn(s.desktop_mode)),
            format!(
                "B asserted by awake: {}",
                if s.b_asserted { "yes" } else { "no" }
            ),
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
        for (it, t) in self.details.iter().zip(texts.iter()) {
            it.setTitle(&ns(t));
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
        },
    );
    let ui = Ui::build(mtm, &target);
    MENU.with(|m| *m.borrow_mut() = Some(ui));
    target.refresh();
    // SAFETY: valid target and selector; the timer is retained by the run loop.
    let _timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            1.0,
            &target,
            sel!(awTick:),
            None,
            true,
        )
    };
    // Debug builds only: open the menu once at startup (screenshots / manual checks).
    #[cfg(debug_assertions)]
    if std::env::var("AWAKE_DEBUG_OPEN_MENU").is_ok() {
        MENU.with(|m| {
            if let Some(ui) = m.borrow().as_ref()
                && let Some(button) = ui.item.button(mtm)
            {
                let none: Option<&AnyObject> = None;
                // SAFETY: performClick: is an NSControl action; the button is retained by
                // the status item for the life of the process.
                let _: () = unsafe { msg_send![&*button, performSelector: sel!(performClick:), withObject: none, afterDelay: 1.0f64] };
            }
        });
    }
    // The target lives for the whole process.
    std::mem::forget(target);
    log::info("menubar_started", "");
    app.run();
    0
}
