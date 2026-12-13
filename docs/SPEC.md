# awake — Specification v1.0 (reviewed)

A small, fail-safe, mostly-Rust macOS keep-awake utility: a CLI, a native menu bar, and an optional root daemon for lid-closed operation. Built for Apple Silicon as a replacement for Amphetamine.

| | |
|---|---|
| Version | 1.0 (2026-12-05). Draft 0.9 was reviewed by Gemini 4 Neon (high), GPT 6.2 Sol (high) and Claude Opus 5.5 (high); all blocking findings are resolved here (see §19) |
| Readers | people implementing, reviewing or testing awake |
| Normative words | **MUST**, **MUST NOT**, **SHOULD** and **MAY** as in RFC 2119 |

---

## 0. TL;DR

| Topic | Decision |
|---|---|
| Binaries | `awake` (CLI, user agent, menu bar, watchdog) and `awaked` (optional root daemon). All Rust. |
| Keep awake, display may sleep | Mechanism **A**: IOPM assertion `PreventUserIdleSystemSleep`. No root needed. Released automatically when the owner process dies, and also through a renewable timeout if the owner hangs. |
| Turn the display off now | `/usr/bin/pmset displaysleepnow`, run from the GUI session. No root needed. |
| Lid closed (experimental) | Mechanism **B**: the unprivileged IOPMrootDomain selector 12 (`kPMSetClamshellSleepState`), re-asserted every second. Kernel emergency sleep keeps working. **Disabled in standard builds** after the [charger test failed](p0-results.md). |
| Lid closed (explicit opt-in) | Mechanism **C**: `SleepDisabled` via `/usr/bin/pmset -a disablesleep 1`, only through `awaked`, with a lease, guards, a durable marker, recovery at every daemon start, and a watchdog. |
| Never | Silent fallback from B to C, sudoers rules, network listeners, indefinite C sessions, private entitlements. |
| Dependencies | `libc` everywhere. `objc2`, `objc2-foundation` and `objc2-app-kit` only in the menu bar feature. Nothing else. |
| Hosts | Build and integration tests on any Apple Silicon Mac. Lid, battery and charger acceptance on an Apple Silicon MacBook, with a human present. The portable core tests run on Linux. The binaries require macOS to link and run. |

![Architecture](diagrams/architecture.svg)

---

## 1. Goals and non-goals

### 1.1 Goals
1. Keep the Mac awake indefinitely, for a duration, until a clock time, or while a PID, app or command runs. The display may sleep by default or can be forced on.
2. Turn the display off immediately while staying awake, e.g. `awake -t 4h --display-off`.
3. Keep a MacBook awake **with the lid closed**, on battery or AC, with no external display.
4. Fail safe: no awake state outlives its owner. Crashes, kills, hangs, reboots and power loss all return the Mac to normal sleep behaviour within bounded time (§12.2).
5. Report honestly: show the real OS state and the mechanism actually in force, never the intended state.
6. Keep dependencies minimal, use mostly Rust, and need no Xcode project, App Store sandbox or Developer ID.

### 1.2 Non-goals for v1
- Remote control, Wake-on-LAN, scheduled wakes.
- Automatic triggers (on AC, on Wi-Fi network X, when a display connects…), mouse jiggler, drive-alive, statistics, notifications.
- A user config file, JSON output, Intel Macs, macOS older than 26, distribution to others.

---

## 2. Background: the three mechanisms

| | A. Assertion | B. Clamshell-sleep-disable bit | C. SleepDisabled |
|---|---|---|---|
| API | `IOPMAssertionCreateWithName` (public) | `IOServiceOpen(IOPMrootDomain)` then `IOConnectCallScalarMethod(conn, 12, [1 or 0])`. The selector is public in `IOPMLibDefs.h` as `kPMSetClamshellSleepState`; its behaviour is undocumented. | `pmset -a disablesleep 1` → powerd → `IOPMSetSystemPowerSetting(kIOPMSleepDisabledKey)` (private) |
| Needs root | no | **no**: published xnu `RootDomainUserClient` has no privilege or entitlement check for selector 12 | yes |
| Blocks idle sleep | yes | no (always combined with A) | yes |
| Blocks lid-close sleep | **no** | **yes**: sets `kClamshellSleepDisablePowerd` (0x02) in `clamshellSleepDisableMask` | yes |
| Kernel low-battery and thermal emergency sleep | still works | **still works**: the mask is only read in `shouldSleepOnClamshellClosed` and `shouldSleepOnRTCAlarmWake` | **blocked**: `checkSystemSleepAllowed` returns `kPMUserDisabledAllSleep` before the emergency exceptions are checked |
| Cleared when the owner dies | yes | **no** (one global bit, shared with powerd) | **no** |
| Survives reboot | no | no | **yes** (stored in PowerManagement preferences) |
| Effect of clearing it with the lid closed | — | the kernel evaluates immediately and sleeps if nothing else holds it awake | **no re-evaluation**: the Mac stays awake until something triggers an evaluation, so awake MUST run `pmset sleepnow` (§8.5) |
| How to observe it | `pmset -g assertions` | **no getter for the mask exists.** `AppleClamshellCausesSleep` is only refreshed on lid, AC, desktop-mode and clamshell events, so it **cannot verify B**, and on desktops (`!clamshellExists`) it is never published at all | IORegistry `IOPMrootDomain` → `SleepDisabled` (CFBoolean); `pmset -g` line `SleepDisabled\t\t1` |

**Evidence.** All from apple-oss-distributions:
- xnu `iokit/Kernel/RootDomainUserClient.cpp`: the selector table and `externalMethodDispatched`.
- xnu `iokit/Kernel/IOPMrootDomain.cpp`:
  - `setClamShellSleepDisable` (≈4541)
  - `shouldSleepOnClamshellClosed` (≈4461)
  - `sendClientClamshellNotification` (≈4489, the only writer of `AppleClamshell*`)
  - `checkSystemSleepAllowed`
  - the `kPowerEventUserDisabledSleep` handler
  - `setProperties` (requires an entitlement)
  - `copyProperty("DesktopMode")`
- PowerManagement `pmconfigd/PMAssertions.c`: `setClamshellSleepState`, and the entitlement gates on lid-close assertions.
- PowerManagement `pmset/pmset.m`: `disablesleep`, the `SleepDisabled` print format, and `displaySleepNow` (which calls the private `SLSDisplayManagerRequestDisplaysIdle`).

**Rejected alternatives:**

| Alternative | Why rejected |
|---|---|
| `kIOPMAssertionAppliesOnLidClose` | needs a private entitlement |
| Writing `SleepDisabled` with `IORegistryEntrySetCFProperty` | needs a private entitlement |
| sudoers rule | lets the client bypass lease enforcement |
| SMAppService | unreliable with ad-hoc signatures across rebuilds |
| CoreGraphics display heuristics | replaced by `DesktopMode` + AC |
| NSProcessInfo thermal state | the public notify key is enough; NSProcessInfo would pull Foundation and libobjc into the core |

**Observed on a test MacBook** (macOS 27.2, lid open, on battery):
- `AppleClamshellCausesSleep = No`, `AppleClamshellState = No`, `SleepDisabled = No`.
- `pmset -g therm`: "No thermal warning level has been recorded", so it is unusable as a source.

---

## 3. Features

### 3.1 v1 feature list

| # | Feature | Mechanism | Root |
|---|---|---|---|
| F1 | Stay awake indefinitely (lid open) | A | no |
| F2 | Stay awake for a duration (`-t 4h`) or until a clock time (`--until 23:30`) | A | no |
| F3 | Stay awake while a PID runs (`-w`), while a named app runs (`--app`), or while a command runs (`-- cmd`) | A | no |
| F4 | Display policy: `may-sleep` (default), `keep-on`, `off-now` | A (+ `PreventUserIdleDisplaySleep`), `pmset displaysleepnow` | no |
| F5 | Lid-closed mode | B + A | no |
| F6 | Lid-closed "block all sleep" mode, explicit opt-in | C (via `awaked`) + A | install once |
| F7 | Guards: battery floor, thermal cutoff, max duration, telemetry validity, thermal cooldown | all | no |
| F8 | Background sessions: `awake start`, `stop`, `status` | user agent | no |
| F9 | Menu bar UI | objc2 | no |
| F10 | `awake doctor`: diagnoses mechanisms, daemon, stuck flags and LaunchAgents, and prints fix commands (no automatic fixes) | — | no |
| F11 | Real-state display: assertions, `SleepDisabled`, B asserted by awake, lid, AC, battery %, thermal, cooldown, unexpected sleeps | — | no |

### 3.2 Compared with Amphetamine 5.3.2

| | Amphetamine | awake v1 |
|---|---|---|
| Duration, until a time, indefinite | ✅ | ✅ |
| While an app runs | ✅ (needs a helper script for some processes) | ✅ by PID or name, no helper |
| While a command runs | ❌ | ✅ |
| Display may sleep / turn off now | ✅ | ✅ |
| Lid closed | ✅ fragile on Apple Silicon, needs 2 helpers | ✅ B (if P0 passes), C opt-in |
| Battery cutoff | ✅ | ✅ mandatory in lid modes |
| Thermal cutoff | ❌ | ✅ |
| Crash and reboot safety | partial (a 10 s script) | ✅ leases, marker, boot clear, watchdogs, assertion timeouts |
| Real-state display | ❌ | ✅ |
| CLI | via AppleScript | ✅ first-class |
| Triggers, drive alive, jiggler, stats | ✅ | ❌ (backlog) |

---

## 4. Architecture

### 4.1 Processes

| Process | Runs as | Lifetime | Owns |
|---|---|---|---|
| `awake run …` (foreground CLI) | user | until the session ends or Ctrl+C | its own session (A; B; C lease) |
| `awake agent` (`awake menubar` = agent + UI; `--headless` = no UI) | user | long-running; optional login item | background sessions (A; B; C lease) |
| `awake watchdog` | user; LaunchAgent with `StartInterval=10` | seconds | nothing; clears orphaned B |
| `awaked` | root; LaunchDaemon with `RunAtLoad` + `KeepAlive` | long-running | **the only writer** of `SleepDisabled` |
| `awaked --watchdog` | root; LaunchDaemon with `StartInterval=30` | seconds | nothing; restarts a hung `awaked` through launchd, and clears C itself only if `awaked` is not loaded |

**Ownership rules (MUST):**
- Each process holds at most one session.
- **B has one owner system-wide**, enforced by `flock` (§7.1).
- **C has one lease system-wide**, enforced by `awaked`.
- A second process asking for B or C gets exit code 5 (`busy`).
- A-only sessions in different processes may coexist.

**Replacing a session within the same owner:**
- A-only: acquire the new assertions, then release the old ones (no gap).
- B to B: ownership stays in-process; the bit is never cleared in between.
- C to C: uses the daemon's `MODIFY` request, so `SleepDisabled` is never cleared in between.
- B to C or C to B: set up the new mechanism first, then release the old one.
- Ending a lid session means release first, then (if lid modes are affected) record the cooldown.

### 4.2 Repository layout

```
awake/
├── Cargo.toml                 # workspace; edition 2024; resolver 3; [profile.release] lto="thin", panic="abort" for awaked
├── rust-toolchain.toml        # channel = "stable"; targets = ["aarch64-apple-darwin"]
├── crates/
│   ├── awake-sys/             # raw FFI only. deps: libc. features: none
│   ├── awake-core/            # pure logic, no I/O: MonoNs, durations, SessionSpec, guards, policy, codecs, Platform trait. deps: none
│   ├── awake-platform/        # Platform impl on macOS. deps: libc, awake-sys
│   ├── awake/                 # bin "awake". deps: core, platform, libc; feature "menubar" (default on) → objc2, objc2-foundation, objc2-app-kit
│   └── awaked/                # bin "awaked" (+ --watchdog). deps: core, platform, libc. MUST NOT depend on objc2* or link AppKit/Foundation/CoreGraphics
├── launchd/
│   ├── local.awake.awaked.plist
│   ├── local.awake.awaked-watchdog.plist
│   ├── local.awake.watchdog.plist      # user agent: B orphan cleanup
│   └── local.awake.menubar.plist       # user agent: optional login item
├── scripts/
│   └── setup-user.sh  install-daemon.sh  uninstall-daemon.sh  uninstall-user.sh
└── docs/ SPEC.md, ADRs, P0 results, hardware-acceptance.md (human checklist, §13.5)
```

### 4.3 Dependency policy

| Crate | Where | Why |
|---|---|---|
| `libc` | sys, platform, awake, awaked | `getpeereid`, `getsockopt(LOCAL_PEERPID)`, `kqueue`, `posix_spawn`, `proc_*`, `flock`, `clock_gettime_nsec_np`, `localtime_r`/`mktime`, signals |
| `objc2`, `objc2-foundation`, `objc2-app-kit` | `awake` with feature `menubar` only, minimal features enabled | NSStatusItem, NSPopover (panel), NSTimer, `NSProcessInfo.beginActivityWithOptions` (prevents App Nap) |

**Forbidden without an ADR:** async runtimes, `clap`, `serde`, `anyhow`/`thiserror`, logging crates, `core-foundation-rs`, `cocoa`, `tray-icon`/`muda`, and GUI frameworks (gpui is too heavy and has no native status item; "rune" is a scripting language, and the GUI project with that name is a 0.0.1 GPU stack). No dev-dependencies: tests are table-driven.

**CI check:** `cargo tree -p awaked -e normal` MUST list only `libc` and workspace crates.

**Why objc2 rather than Swift:** one toolchain, one binary, native AppKit. A Swift menu bar that talks to `agent.sock` is the documented fallback, and the agent protocol is UI-agnostic for exactly that reason.

---

## 5. Platform layer

### 5.1 FFI surface (`awake-sys`)

Links `-framework IOKit -framework CoreFoundation`; libSystem is implicit. **No** Foundation, CoreGraphics or libobjc in `awake-sys`.

| Area | Signatures and notes |
|---|---|
| Time | `clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) -> u64` (**includes sleep** on Darwin); `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` (excludes sleep). `std::time::Instant` MUST NOT be used for deadlines: on Darwin it uses `CLOCK_UPTIME_RAW` and pauses during sleep. |
| CoreFoundation | `CFStringCreateWithCString`, `CFRelease`, `CFGetTypeID`, `CFBooleanGetTypeID`, `CFBooleanGetValue`, `CFNumberGetValue`, `CFDictionaryGetValue`, `CFArrayGetCount`, `CFArrayGetValueAtIndex`, `kCFBooleanTrue/False`, `kCFAllocatorDefault`. Every Copy/Create result is released (RAII wrapper `CfOwned`). |
| Assertions | `IOPMAssertionCreateWithName(type: CFStringRef, level: u32 = 255 /*kIOPMAssertionLevelOn*/, name: CFStringRef, out: *mut u32) -> IOReturn`; `IOPMAssertionSetTimeout(id, f64 secs)` with timeout action Release (`kIOPMAssertionTimeoutActionRelease`); `IOPMAssertionRelease(id)`. Types: `"PreventUserIdleSystemSleep"`, `"PreventUserIdleDisplaySleep"`. |
| Root domain | `IOServiceGetMatchingService(0 /*kIOMainPortDefault*/, IOServiceMatching("IOPMrootDomain"))`; `IOServiceOpen(svc, mach_task_self(), 0, &mut conn)`; `IOConnectCallScalarMethod(conn, 12, &v as *const u64, 1, null_mut(), null_mut()) -> kern_return_t`; `IOServiceClose`; `IOObjectRelease`. |
| Registry reads | `IORegistryEntryCreateCFProperty(rootDomain, key, kCFAllocatorDefault, 0)` for `SleepDisabled`, `AppleClamshellState`, `AppleClamshellCausesSleep` and `DesktopMode` (all CFBoolean; missing ⇒ `None`). |
| Power sources | `IOPSCopyPowerSourcesInfo`, `IOPSCopyPowerSourcesList`, `IOPSGetPowerSourceDescription`, `IOPSGetProvidingPowerSourceType` (`"AC Power"`, `"Battery Power"`). Keys: `Type == "InternalBattery"`, `Current Capacity`, `Max Capacity`, `Is Charging`, `Power Source State`. |
| Thermal | `notify_register_check(kOSThermalNotificationPressureLevelName /* "com.apple.system.thermalpressurelevel" */, &mut token)`; `notify_get_state(token, &mut u64)`. The macOS enum is Nominal=0, Moderate=1, Heavy=2, Trapping=3, Sleeping=4 (SDK `OSThermalNotification.h`, `TARGET_OS_OSX` branch). P0 confirms the raw values. Any value > 4 ⇒ `Unknown`. |
| Processes | `kqueue`/`kevent` with `EVFILT_PROC`+`NOTE_EXIT` (an `ESRCH` at registration means the process already exited); `EVFILT_SIGNAL`; `EVFILT_TIMER`; `proc_listallpids`, `proc_name` (truncates at 32 bytes), `proc_pidpath` (basename fallback); `sysctlbyname("kern.bootsessionuuid")`. |
| Exec | `posix_spawn` of absolute paths only, with an empty environment and stdio redirected to `/dev/null`. Allowed: `/usr/bin/pmset` with fixed argv (`-a disablesleep 0|1`, `displaysleepnow`, `sleepnow`, `-g`), and `/bin/launchctl` (watchdog and installer only, fixed argv). Every child has a timeout of **5 s, then SIGKILL**, and is reaped. |
| Locks and sockets | `flock`, `open(O_NOFOLLOW|O_CLOEXEC)`, `getpeereid`, `getsockopt(fd, SOL_LOCAL /*0*/, LOCAL_PEERPID, …)`. |
| Local time | `localtime_r`, `mktime` (with `tm_isdst = -1`) for resolving `--until`. |

### 5.2 `Platform` trait (in `awake-core`; implemented in `awake-platform`; `FakePlatform` in tests)

```rust
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct MonoNs(pub u64);                 // CLOCK_MONOTONIC_RAW, includes sleep

pub trait Platform {
    fn mono_now(&self) -> MonoNs;                         // includes sleep
    fn uptime_now(&self) -> MonoNs;                       // CLOCK_UPTIME_RAW, excludes sleep (sleep detector)
    fn wall_now(&self) -> SystemTime;
    fn resolve_local_hm(&self, h: u8, m: u8, after: SystemTime) -> Result<SystemTime>; // next occurrence; DST-safe via mktime
    fn assertion_acquire(&self, kind: AssertKind, reason: &str, timeout_s: u32) -> Result<AssertionId>;
    fn assertion_renew(&self, id: AssertionId, timeout_s: u32) -> Result<()>;
    fn assertion_release(&self, id: AssertionId) -> Result<()>;
    fn clamshell_bit_set(&self, disable_sleep: bool) -> Result<()>;   // B: Ok iff kern_return == 0
    fn lid_closed(&self) -> Option<bool>;                             // None on desktops
    fn desktop_mode(&self) -> Option<bool>;
    fn sleep_disabled_live(&self) -> Result<bool>;                    // IORegistry
    fn sleep_disabled_persisted(&self) -> Result<Tri>;                // parse `pmset -g` tokens: Yes | No | Unknown
    fn set_sleep_disabled(&self, on: bool) -> Result<()>;             // root; pmset; bounded
    fn sleep_now(&self) -> Result<()>;                                // pmset sleepnow; bounded
    fn display_sleep_now(&self) -> Result<()>;                        // pmset displaysleepnow; bounded
    fn power(&self) -> Result<PowerInfo>;
    fn thermal(&self) -> Thermal;                                     // Nominal..Sleeping | Unknown
    fn process_alive(&self, pid: i32) -> bool;
    fn find_process(&self, name: &str) -> Vec<i32>;
    fn boot_session_uuid(&self) -> Result<String>;
}

pub struct PowerInfo { pub source: PowerSource, pub battery_pct: Option<u8>, pub sampled_at: MonoNs }
pub enum PowerSource { Ac, Battery, Unknown }
```

**Power telemetry rules:**

| Case | Result |
|---|---|
| No internal battery (desktop) | `{ source: Ac, battery_pct: None }` (valid) |
| `source == Battery` and `battery_pct == None` | invalid |
| `source == Unknown` | invalid |
| `Current Capacity / Max Capacity` | rounded down to a percentage |

**Sleep detector:** `slept_ns = (mono_now − uptime_now)` compared with its value at session start. Any increase above 2 s during a session means the system slept.

---

## 6. Session model

```rust
pub struct SessionSpec {
    pub end: EndCondition,      // Indefinite | Deadline(MonoNs) | Pid(i32) | AppName(String) | Command(Vec<OsString>)
    pub display: DisplayPolicy, // MaySleep | KeepOn | OffNow
    pub lid: LidMode,           // Off | Clamshell /*B*/ | NoSleep /*C*/
    pub guards: GuardConfig,    // min_battery_pct: Option<u8>, thermal_cutoff: Thermal, max: Duration
}
```

### 6.1 Rules
- The **client converts** `-t` and `--until` into an absolute `Deadline(MonoNs)`. For `--until`: `resolve_local_hm`, then `wall − now` is added to `mono_now`. If the time has already passed today, the next day is used. DST gaps and overlaps are handled by `mktime` with `tm_isdst=-1`.
- `lid != Off` ⇒ a mandatory cap of 12 h by default (max 24 h). `Indefinite` becomes `Deadline(now + cap)`. `Pid`, `AppName` and `Command` sessions also get the cap (whichever ends first).
- `lid == NoSleep` ⇒ requires an explicit `-t` or `--until`. `Indefinite` is refused with exit 1. Combining with `-w`, `--app` or `--` is allowed, capped by the explicit deadline.
- `OffNow` = `MaySleep` + one `display_sleep_now()` after the session is armed. A failure there is a warning; it does not roll back the session.
- `KeepOn` adds a `PreventUserIdleDisplaySleep` assertion.
- **A hang safety:** every assertion is created with a **60 s timeout (action Release)** and renewed every 20 s by the engine. A hung or stopped owner loses A within 60 s.
- `--app NAME`: exact match on `proc_name`, or on the `proc_pidpath` basename if the name is longer than 31 bytes. If nothing matches at start ⇒ exit 1. The session ends when no matching process is left (polled every 2 s).
- `-w PID`: kqueue `NOTE_EXIT`. If the PID is not alive at start ⇒ exit 1.
- `-- CMD`: foreground only (`awake start -- …` is refused with exit 1).
  - The child inherits stdio.
  - SIGINT, SIGTERM and SIGHUP are forwarded to the child, and awake waits for it before releasing.
  - awake exits with the child's exit code, or 128+signal.
  - If a guard trips while the child runs, the child keeps running, awake prints the reason, and the final exit code is still the child's. The guard trip is reported on stderr and in the log.

### 6.2 State machine

![Session state machine](diagrams/state-machine.svg)

- States: `Idle → Arming → Active → Releasing → Idle`; `Arming → Failed → Idle` (rolls back everything acquired, in reverse order).
- **Cooldown is not a session state.** It is a persisted `cooldown_until` (wall clock plus boot UUID) in the owner and in `awaked`. While `now < cooldown_until` **or** thermal > Moderate, new **lid** sessions are refused (exit 3, `ERR cooldown`). A-only sessions are unaffected.
- A thermal trip runs `Active → Releasing → Idle`, then sets `cooldown_until = now + 5 min`.

### 6.3 Engine loop (per owner process)
- One engine thread owns all session resources. The UI and the CLI send commands over `std::sync::mpsc` and read an `Arc<Mutex<Snapshot>>`.
- Signals: block SIGINT, SIGTERM and SIGHUP in all threads, and receive them via kqueue `EVFILT_SIGNAL` (or a `sigwait` thread). No work happens in signal handlers.
- The tick is 1 s while B or C is active, 5 s otherwise.

| Interval | Work |
|---|---|
| Every tick | check the end condition; sample thermal; if B, `clamshell_bit_set(true)` unconditionally (idempotent; setting an already-set bit causes no evaluation) and refresh the B heartbeat (§7.1); sleep detector |
| Every 5 s | sample power; renew the C lease |
| Every 20 s | renew the A assertion timeout |

- If the sleep detector fires during a B session ⇒ log `B failed: system slept at <t> for <d>`, set `lid_reliability = Unreliable` (persisted), and show it in status and the menu.

---

## 7. Lid-closed modes

![Lid mode decision flow](diagrams/lid-flow.svg)

### 7.1 B (`--lid`), gated by P0

**Preconditions:**
- The user watchdog LaunchAgent `gui/<uid>/local.awake.watchdog` is loaded. Otherwise exit 2 with the hint `awake setup`.
- No other B owner exists.
- Not in cooldown.
- Guards pass at arm time.
- The build was made with P0 marked `B_SUPPORTED=1` in `docs/p0-results.md` (a compile-time cfg generated by `build.rs`, or a runtime file check). Otherwise `--lid` prints "B not validated on this macOS; use `--lid --no-sleep`" and exits 2.

**Arm** (in this order):
1. Acquire A (`PreventUserIdleSystemSleep`, with the 60 s timeout).
2. Open or create `~/Library/Application Support/awake/b-owner` (`O_NOFOLLOW`, 0600) and take `flock(LOCK_EX|LOCK_NB)`. If that fails ⇒ exit 5.
3. Write the marker contents: `v1 pid=<pid> boot=<uuid> started=<mono> heartbeat=<mono> generation=<random u64>`, then fsync. Keep the fd and the lock open for the whole session.
4. `clamshell_bit_set(true)`. **Verification = `kern_return == KERN_SUCCESS`.** A non-zero return ⇒ roll back (steps 3 → 1) and exit 2. `AppleClamshellCausesSleep` is logged as a diagnostic only.

**Maintain:**
- Re-assert every tick.
- Rewrite `heartbeat=<mono>` in place every 5 s.
- The sleep detector reports failures (§6.3).

**Release:**
1. `clamshell_bit_set(false)`. The kernel re-evaluates immediately if the mask becomes 0.
2. Truncate and unlink the marker, then release the lock.
3. Release A.
4. If the lid is closed, `DesktopMode != true`, and the Mac has not slept within 10 s (sleep detector) ⇒ `sleep_now()`. This is belt-and-braces.

**Docked case:** when `DesktopMode && AC`, `shouldSleepOnClamshellClosed()` already returns false, so clearing the bit cannot sleep a docked Mac. powerd also writes 0 when desktop-mode-with-AC ends. **No deferred-clear logic in v1.** P0 item 5 verifies this; if it fails, deferred clear moves into v1.1.

**Orphan recovery** (`awake watchdog` every 10 s, and at the start of every `awake` process):
1. If `b-owner` doesn't exist ⇒ done.
2. Try `flock(LOCK_EX|LOCK_NB)`:
   - **Got the lock** ⇒ the owner is gone ⇒ if `boot` matches the current boot UUID, `clamshell_bit_set(false)`. In both cases unlink the marker.
   - **Lock held** but `mono_now − heartbeat > 60 s` ⇒ the owner is hung or stopped ⇒ `clamshell_bit_set(false)` and log it. If the owner resumes, its next tick re-asserts; that is acceptable because it is alive again.
3. The B marker records that **awake asked** for the bit. powerd may change the same bit on its own. Status MUST say "B asserted by awake: yes/no", never "clamshell sleep disabled".

### 7.2 C (`--lid --no-sleep`)
Only via `awaked`. The client holds A itself plus one lease over `awaked.sock`, with a `RENEW` every 5 s. All C logic is in §8.

### 7.3 Escalation policy
- **No automatic B → C fallback.**
- If B is unavailable or `lid_reliability == Unreliable`, the status line and menu show: **"Lid mode unreliable. Use `awake --lid --no-sleep -t 1h` (needs awaked)."**
- `awake doctor` explains the reason.

---

## 8. `awaked` (root daemon, mechanism C)

### 8.1 Install layout

| Path | Owner / mode |
|---|---|
| `/Library/PrivilegedHelperTools/local.awake.awaked` (ad-hoc signed binary) | root:wheel 0755 |
| `/Library/LaunchDaemons/local.awake.awaked.plist` | root:wheel 0644 |
| `/Library/LaunchDaemons/local.awake.awaked-watchdog.plist` | root:wheel 0644 |
| `/Library/Application Support/awake/` | root:wheel 0755 |
| `…/awake/awaked.conf` | root:wheel 0644 |
| `…/awake/c-active` (recovery marker) | root:wheel 0600 |
| `…/awake/cooldown` | root:wheel 0644 |
| `/var/run/awake/` (directory; `/private/var/run` itself is exempt from ancestor checks) | root:wheel 0755 |
| `/var/run/awake/awaked.sock` | allowed_uid:wheel 0600 (plus `getpeereid` check at accept) |
| `/Library/Logs/awake/awaked.log` (truncated at 1 MiB) | root:wheel 0644 |

**Installer** (`sudo ./target/release/awake daemon install`, or `scripts/install-daemon.sh`):
1. Resolve `allowed_uid` from `--uid N`, else from `SUDO_UID`. Refuse 0.
2. Create missing directories with `install -d -o root -g wheel -m 0755`.
3. Verify that every ancestor of the binary, plist and config paths is root-owned, not group-writable or world-writable, and not a symlink.
4. If already installed: `launchctl bootout system/local.awake.awaked` and wait until `launchctl print` fails. Then run the **recovery path** (§8.4).
5. Copy the files with `install -o root -g wheel`, then `codesign -s - -f`, then `launchctl bootstrap system <plist>` for both plists.
6. Run `awake doctor`.

**Uninstaller:**
1. `bootout` both jobs and wait.
2. If `c-active` exists ⇒ run the disable path. Otherwise, if `SleepDisabled=1` ⇒ **warn only** (it is foreign; leave it).
3. Remove the files.

**`awaked.conf`** (`key = value`, `#` comments, unknown keys rejected):
```
allowed_uid = 501
max_session_hours = 12          # 1..24
hard_min_battery_pct = 10       # non-overridable floor, 5..50
default_min_battery_pct = 25    # used when the client omits it
thermal_cutoff = heavy          # heavy | trapping
lease_ttl_secs = 20             # client renews every 5 s
allow_battery = true            # false ⇒ C only while on AC; AC loss revokes
```

**launchd keys (MUST):**

| Plist | Keys |
|---|---|
| `awaked` | `Label`, `ProgramArguments`, `RunAtLoad=true`, `KeepAlive=true`, `ThrottleInterval=5`, `ProcessType=Interactive`, `AbandonProcessGroup=false`, `StandardErrorPath=/Library/Logs/awake/awaked.stderr` |
| `awaked-watchdog` | `StartInterval=30`, `RunAtLoad=true`, `ProgramArguments=[…, "--watchdog"]` |
| user `watchdog` | `StartInterval=10`, `RunAtLoad=true`, `LimitLoadToSessionType=Aqua` |
| `menubar` | `RunAtLoad=true`, `KeepAlive={SuccessfulExit=false}`, `LimitLoadToSessionType=Aqua`, `ProcessType=Interactive` |

### 8.2 Protocol (`/var/run/awake/awaked.sock`)

- Line-based ASCII, terminated by `\n`, at most 256 bytes per line. Longer lines ⇒ `ERR bad_request` and close.
- **Auth at accept, before reading:** `getpeereid` uid ∈ {`allowed_uid`, 0}, else close immediately. Peer PID comes from `LOCAL_PEERPID` and is watched with `EVFILT_PROC NOTE_EXIT` (an `ESRCH` at registration ⇒ treated as exited ⇒ drop the connection).
- Nonblocking sockets. At most 4 connections. Read deadline for `HELLO`: 2 s. Write deadline per reply: 2 s; a client that doesn't read is dropped, and dropping a lease holder = release. Guard evaluation never waits on a client.

| Request | Response | Notes |
|---|---|---|
| `HELLO 1` | `OK awaked 1 <version>` | must come first |
| `GRANT <total_secs> [<min_battery_pct>]` | `OK <lease_id>` or `ERR <code> <text>` | `total_secs` 60…cap. The floor is `max(hard, given or default)`. |
| `MODIFY <lease_id> <total_secs> [<min_battery_pct>]` | `OK <remaining_secs>` | changes an active lease **without** touching `SleepDisabled` |
| `RENEW <lease_id>` | `OK <remaining_secs>` or `ERR expired` | |
| `RELEASE <lease_id>` | `OK` | |
| `STATUS` | `OK k=v …` | `sleep_disabled_live= sleep_disabled_persisted= marker= lease= remaining= power= battery= thermal= lid= desktop_mode= cooldown_until= recovering= last_revoke=` |

- **Server events:** `EVENT revoked <reason>`, then the server closes. It can arrive at any time, including before the reply to a pending request. Clients MUST treat a line starting with `EVENT` as asynchronous.
- **Error codes:** `unauthorized`, `busy`, `recovering`, `foreign_sleep_disabled`, `guard_battery`, `guard_thermal`, `guard_telemetry`, `cooldown`, `not_allowed_on_battery`, `bad_request`, `internal`.
- One lease per connection, one active lease globally. A connection close, peer exit, or a missed renewal past `lease_ttl_secs` (measured with `MonoNs`) ⇒ release. The absolute deadline is also measured with `MonoNs`, so it keeps counting during sleep.

### 8.3 Enabling and disabling C (single serialized writer)

All `SleepDisabled` writes go through one **writer state machine** inside the event loop: `Idle | Enabling | Enabled | Disabling | Recovering`. It never blocks: the `pmset` child is tracked with `EVFILT_PROC` and the timeouts with `EVFILT_TIMER`. While in `Enabling`, `Disabling` or `Recovering`, new `GRANT`s get `ERR recovering`.

**Enable:**
1. Guards. The battery check is `battery_pct > floor`, or on AC (strictly greater, so the first tick doesn't immediately revoke). Telemetry must be valid and less than 10 s old; thermal < cutoff; not in cooldown; `allow_battery || source == Ac`.
2. `sleep_disabled_live() == false` and `sleep_disabled_persisted() == No`. Otherwise `ERR foreign_sleep_disabled`, or `ERR internal` for `Unknown`.
3. Write `c-active` (`v1 lease=<id> boot=<uuid> uid=<uid> pid=<pid> granted_wall=<…> deadline_mono=<…>`), fsync the file **and** the directory.
4. Spawn `pmset -a disablesleep 1` (5 s timeout).
5. Verify `sleep_disabled_live() == true` within 2 s (polled every 200 ms via a timer). On failure ⇒ disable path, then `ERR internal`.

**Disable:**
1. Spawn `pmset -a disablesleep 0` (5 s timeout).
2. Verify `sleep_disabled_live() == false` **and** `sleep_disabled_persisted() == No`, using token parsing: a line whose tokens are `["SleepDisabled", "1"]` means Yes; a missing line or `0` means No; a parse failure means Unknown, which counts as **not verified**.
3. Only then unlink `c-active` and fsync the directory.
4. On failure: keep the marker, retry every 5 s with backoff up to 60 s, log at error level, and report `recovering=1` in STATUS.
5. If the reason was a guard trip or the deadline, and the lid is closed, and `desktop_mode != true` ⇒ spawn `pmset sleepnow`. Clearing `SleepDisabled` does not re-evaluate clamshell sleep by itself.

### 8.4 Startup, recovery and watchdog

- **Startup (the recovery path):** if `c-active` exists ⇒ go to `Recovering` and run the disable path, whatever the boot UUID says. **Grants are never resumed.** If `SleepDisabled=1` and there is no marker ⇒ leave it, set `foreign_sleep_disabled`, and refuse grants until it is cleared externally.
- **Event loop:** a single thread with kqueue on the listen socket, clients, peer PIDs, `pmset` children, signals (`EVFILT_SIGNAL` for SIGTERM, SIGINT and SIGHUP ⇒ disable path, then exit 0), and a 1 s timer. There is no in-process hang thread and no heartbeat file.
- **Watchdog** (`awaked --watchdog`, every 30 s, root). It does nothing unless `c-active` exists:
  1. Connect to `awaked.sock` and send `HELLO 1` and `STATUS`, with a 3 s total timeout.
  2. On success ⇒ exit 0.
  3. If there is no answer and `launchctl print system/local.awake.awaked` shows the job loaded ⇒ `launchctl kickstart -k system/local.awake.awaked`. launchd kills the process group, including any `pmset` child, and the fresh instance runs the startup recovery path. **The watchdog never writes `SleepDisabled` while the daemon is loaded,** so there is a single writer and no race.
  4. If the job is **not loaded** (booted out, or disabled in Login Items / Background Task Management) ⇒ the watchdog itself runs the disable path.
- **Recovery bounds:**

| Event | Back to normal sleep within |
|---|---|
| Client crash or `kill -9` | ≤ 1 s |
| Client stopped (SIGSTOP) | ≤ 20 s (lease TTL) |
| `awaked` crash | ≤ ~5 s (launchd restart + recovery) |
| `awaked` hung | ≤ ~40 s (30 s watchdog interval + timeouts) |
| Reboot or power loss | at `awaked` load during the next boot |

  All of these assume launchd and powerd themselves work.

### 8.5 Daemon guards (authoritative for C)

| Guard | Check | Revoke reason |
|---|---|---|
| Thermal | every 1 s; ≥ cutoff | `guard_thermal`, then cooldown for 5 min **and** until ≤ Moderate |
| Battery | every 5 s; `source == Battery && battery_pct <= floor` | `guard_battery` |
| AC loss | `!allow_battery && source != Ac` | `not_allowed_on_battery` |
| Telemetry | power sample invalid, or older than 30 s; thermal `Unknown` for > 30 s | `guard_telemetry` |
| Deadline | `mono_now >= deadline` | `deadline` |

**Revoke** = send `EVENT revoked <reason>` (best effort, non-blocking), run the disable path (including `sleepnow` per §8.3 step 5), then close the connection.

---

## 9. Guards (summary)

| Guard | Lid off (A only) | B | C (`awaked`) |
|---|---|---|---|
| Battery floor (on battery) | off by default (macOS low-battery sleep still works); `--min-battery` MAY enable it | 20 % default | 25 % default; hard floor 10 % |
| Arm check | — | `pct > floor` | `pct > floor` |
| Thermal cutoff | Trapping | Heavy | Heavy |
| Cooldown after a thermal trip | — | 5 min and ≤ Moderate | 5 min and ≤ Moderate |
| Max duration | none | 12 h | 12 h (daemon cap) |
| Invalid or stale telemetry (> 30 s) | ignored | revoke | revoke |

A guard trip ends the session, records the reason in status and the log, and gives CLI exit code 3 (except in `-- CMD` mode, §6.1).

---

## 10. CLI

```
awake [run] [END] [DISPLAY] [LID] [GUARDS] [-q] [-- CMD ARGS...]
  END      -t, --for DURATION      90s | 45m | 4h | 1h30m | 2d   (max 7d for lid-off)
           --until HH:MM           next occurrence, local time
           -w, --pid PID
           --app NAME
           (none)                  indefinite (lid off) · capped at 12 h with --lid
  DISPLAY  --display-off | --display-on          default: may sleep
  LID      --lid                   mechanism B (gated by P0)
           --lid --no-sleep        mechanism C via awaked (requires -t/--until)
  GUARDS   --min-battery PCT   --thermal-cutoff heavy|trapping   --max DURATION

awake start [same, without -- CMD]   hand the session to the agent (starts `awake agent --headless` if neither agent nor menubar is running)
awake stop                           end the agent's session
awake status                         session + real system state (human-readable)
awake display-off                    display off now; no session change
awake menubar                        agent with menu bar UI (refuses if another agent is running: exit 5)
awake agent --headless
awake watchdog                       one-shot B orphan cleanup (LaunchAgent)
awake setup | awake unsetup          install/remove the user LaunchAgents (watchdog; menubar login item with --login)
awake doctor                         diagnostics + suggested commands (no automatic fixes)
sudo ./target/release/awake daemon install [--uid N] | uninstall | status
awake probe clamshell [--set 0|1] | thermal [--watch] | power | lid | sleepdisabled     (dev probes; print raw values)
```

**Exit codes:**

| Code | Meaning |
|---|---|
| 0 | ok |
| 1 | usage, or invalid target (no such PID or app) |
| 2 | mechanism unavailable, or B not validated |
| 3 | guard tripped, or cooldown |
| 4 | daemon unreachable or unauthorized |
| 5 | busy (another B/C owner, or another agent) |
| 129 / 130 / 143 | interrupted (SIGHUP / SIGINT / SIGTERM) |
| with `-- CMD` | the child's exit code, or 128+signal |

**Output:**
- At start: `awake: keeping awake for 4h · display may sleep · ends 01:12` (with `[lid: B]` or `[lid: C]` where relevant).
- On stderr: guard warnings, when the battery is within 5 % of the floor or thermal is Moderate.
- At the end: `awake: ended (deadline|stopped|guard_battery|…)`.

**User agent socket:** `~/Library/Application Support/awake/agent.sock`. The directory is 0700 and owned by the user, the socket is 0600, and peers are checked with `getpeereid` == own uid. If the path is ≥ 104 bytes, fall back to `/tmp/awake-<uid>/agent.sock` (0700, `lstat` ownership and no-symlink check, refuse otherwise).

**Agent protocol** (one line per message): `VERB key=value key=value…`. Values are percent-encoded (`%20`, `%3D`, `%25`, `%0A`).
- Verbs: `START`, `STOP`, `STATUS`, `DISPLAY_OFF`.
- Keys: `end=deadline|pid|app|indefinite`, `deadline_wall=<unix>`, `pid=`, `app=`, `display=`, `lid=off|b|c`, `min_battery=`, `thermal=`, `max_secs=`.
- Replies: `OK …` / `ERR <code> <text>`.

**Logs:** `~/Library/Logs/awake/awake.log` holds one line per event (`<RFC3339> <pid> <level> <event> k=v…`) and is truncated at 1 MiB. The daemon log uses the same format.

---

## 11. Menu bar (`awake menubar`, feature `menubar`)

- `NSApplication` with `NSApplicationActivationPolicyAccessory` (no Dock icon). The `NSStatusItem` image is a template image: one of three 21 × 18 pt SVGs in `crates/awake/assets/`, embedded in the binary with `include_bytes!` and loaded with `NSImage initWithData:`, or an SF Symbol via `NSImage imageWithSystemSymbolName:`. Tested on macOS 26 and later:

| State | Image |
|---|---|
| Idle | `assets/cup-idle.svg` (outline cup, no saucer) |
| Active | `assets/cup-active.svg` (filled cup) |
| Lid mode | `assets/cup-lid.svg` (filled cup, base split off by a gap) |
| Warning or unreliable | SF Symbol `exclamationmark.triangle` |

- **App Nap:** while any session is active, hold `NSProcessInfo.processInfo.beginActivityWithOptions(NSActivityUserInitiated | NSActivityLatencyCritical, reason)`, and end it when idle.
- **Threads:** the UI runs on the main thread and the engine thread is as in §6.3. A 0.5 s `NSTimer` refreshes the panel from the `Snapshot` (a hidden panel every other tick); the countdown is recomputed from the session's monotonic deadline, not the snapshot's `remaining`, because the engine publishes only on its own ticks (every 5 s for a plain session). Quit runs the same path as Stop, then exits.
- **Clicks:** the status item button sends its action on left and right mouse-up. Left-click toggles: stop if a session is active, else start "until stopped" with the current toggles (C ⇒ daemon cap). Right-click or Control-click opens the panel. The button tooltip uses the panel header's wording (e.g. `awake — 1:59:57 left · ends 14:53` / `display off after 20m · locks 5m later`, plus `stays awake with the lid closed` for C; idle: `awake — not active` / `click to keep awake · right-click for options`).
- **Panel:** an `NSPopover` (transient) with a hand-laid-out flipped `NSView`. Opening it activates the app and makes the popover key, so controls draw with accent colours from the start (an inactive popover draws them greyed out):

```
☕  Not active                            (active: 2:23:41 / "left · ends 13:31" /
    Battery 64 % · on battery               "display off after 20m · locks 5m later" or "display kept on ·
                                            won't lock by itself", then a progress bar of the remaining fraction;
                                            full and static when there is no end time)
──────────
        [ For | Until ]                    (idle only)
        ┌──┐    ┌──┐
        │ 3│    │50│                       (scroll wheels; Until: [15] : [00], next occurrence;
        └──┘    └──┘                        same positions in both modes)
        hours  minutes
[30m] [45m] [1h] [2h] [4h] [∞]             (set the picker; active: [+15m] [+30m] [+1h] [∞], applied now)
[        Keep awake for 3h 50m        ]    (∞: "Keep awake until stopped"; active: [Stop])
──────────
Keep display on                    ( )
 The display turns off after 20 min    (caption, idle only, wraps short of the switch;
 idle, password 5 min later.             on: "stays on, won't lock")
Lid-closed mode                    ( )      (B; only if compiled in)
Lid closed: block all sleep        ( )      (C; disabled if the daemon is missing)
──────────
 Display off         ⚙         Quit
 (the gear, collapsed whenever the panel opens and filled while open, expands a box pointing at it: Open at login ( ), then 7 rows: power, thermal, lid/desktop mode, B asserted,
  SleepDisabled live/persisted, unexpected sleeps, Mechanism A|A+B|A+C|none or Thermal cooldown)
```

- Wheels (`wheel.rs`): five visible values, the selection in a band; precise (trackpad) scrolling steps every 14 pt, a mouse wheel one step per notch; values wrap. *For*: 0–23 h and 0–55 min in 5-minute steps. *Until*: defaults to one hour from now, rounded to 5 minutes, and resolves with `resolve_local_hm` like `--until`.
- Presets switch to *For* and set the wheels; the matching preset is highlighted (accent bezel). `∞` fades the wheels and the button starts "until stopped"; stepping a wheel or switching to *Until* clears it.
- `∞` while C is on ⇒ C uses the daemon cap (12 h, or `max_session_hours` if lower), and the header says e.g. "left · ends 00:47 · 12h max". Extensions use the time left on the monotonic clock. For a PID or app session, they change the timer and keep watching the original process. With the lid open, ∞ removes the timer while retaining the process condition. An explicit `--max` disables ∞ and extensions that would exceed the original cap.

---

## 12. Security and safety

### 12.1 Threat model

| Threat | Mitigation |
|---|---|
| Another local user drives the daemon | `getpeereid` at accept; only `allowed_uid` or root |
| The daemon used for privilege escalation | Fixed verb set with integer arguments only. Exec only of `/usr/bin/pmset` and `/bin/launchctl`, with fixed argv and an empty env. Root-owned install paths with verified ancestors. No client-supplied paths. |
| Stuck awake (crash, hang, reboot, power loss) | Marker written before enabling; recovery at every start; lease TTL; peer-exit watch; watchdog → kickstart; assertion timeouts; B `flock` + heartbeat watchdog; uninstall clears only its own state |
| Heat or battery drain in a bag | Thermal and battery guards in the daemon (C) and agent (B); cooldown; `sleepnow` after revoke with the lid closed; B keeps kernel emergency sleep |
| Racing recovery | One serialized writer; the watchdog never writes while the daemon is loaded |
| Clobbering another C or B owner | One system-wide owner per mechanism; a foreign `SleepDisabled` is never touched |
| Symlink or tmp races | `O_NOFOLLOW`, `lstat` ownership checks, 0700 directories |
| Debug fakes reaching release | `FakePlatform` and any overrides compiled only under `cfg(test)`. The release `awaked` contains none. |

### 12.2 Recovery bounds (acceptance targets)

| Failure | Mechanism | Back to normal within |
|---|---|---|
| Owner crash or `kill -9` | A | immediate (kernel) |
| Owner hung or stopped | A | ≤ 60 s (assertion timeout) |
| Owner crash, kill or hang | B | ≤ 10 s via lock (crash) / ≤ 70 s via heartbeat (hang), **if the user watchdog is loaded** |
| Client crash / client stopped | C | ≤ 1 s / ≤ 20 s |
| `awaked` crash / hung | C | ≤ ~5 s / ≤ ~40 s |
| Reboot or power loss | C | at next boot when `awaked` loads (B and A clear by themselves) |

---

## 13. Testing

### 13.1 Hosts and permissions

| Host | Role | Notes |
|---|---|---|
| Build Mac | **Build and integration** | Apple Silicon Mac (a desktop is fine); Rust stable + Xcode CLT. On a desktop there is no lid and no battery: the B call returns success but no `AppleClamshell*` keys exist. C is safe to exercise here. |
| Test MacBook | **Hardware acceptance** | Apple Silicon MacBook, macOS 27.2.x, Rust stable + Xcode CLT. A human must close lids, unplug chargers and connect displays. |

Whoever runs the tests **MUST ask the machine's owner first** before any of the following on any host: `sudo`, installing the daemon, `pmset` writes, `launchctl bootstrap`/`bootout` of system jobs, or rebooting.

### 13.2 Unit tests (`cargo test`, no hardware)

`FakePlatform` drives virtual `MonoNs`/uptime clocks and sensor values. Required tables:
1. Duration and `--until` parsing, including a DST gap or overlap via a fake `resolve_local_hm`, and a time already passed ⇒ next day.
2. End conditions, including a PID that exits before watch registration.
3. Guards per mode: the arm `>` versus tick `<=` boundary, telemetry invalid or stale, thermal `Unknown`, AC loss with `allow_battery=false`.
4. Cooldown persistence and expiry.
5. Replacement rules (A-only gapless; B in-process; C via MODIFY; cross-owner busy).
6. B orphan decision table: lock free/held × heartbeat fresh/stale × boot match/mismatch.
7. Sleep detector.
8. The writer state machine: failure injected at every step (marker write, spawn, timeout, verify-live, verify-persisted, `Unknown`), concurrent GRANT while recovering, foreign `SleepDisabled`.
9. The protocol: malformed, oversized, unknown-verb, `EVENT` interleaving, write deadline.
10. The agent protocol with percent-encoding round-trips.
11. `awaked.conf` parsing (unknown keys rejected, ranges enforced).
12. `pmset -g` token parser on captured fixtures (tabs, missing line, garbage).

### 13.3 P0 probes (build first; results recorded in `docs/p0-results.md`)

| Probe | Host | Pass criteria |
|---|---|---|
| `probe thermal` | build Mac + MacBook | raw notify values match the 0–4 enum at idle; logs transitions under `yes > /dev/null` ×N load |
| `probe power` | both | desktop ⇒ AC/None; laptop ⇒ correct % and source on plug/unplug |
| `probe lid` | MacBook | `AppleClamshellState`, `AppleClamshellCausesSleep`, `DesktopMode` recorded in states: lid open/closed × AC/battery × external display yes/no |
| `probe clamshell --set 1/0` | build Mac | returns `KERN_SUCCESS` as uid 501 (call path only) |
| `probe sleepdisabled` | both | live and persisted values parsed |

### 13.4 Integration on the build Mac
1. A: `awake -t 2m` shows the assertion in `pmset -g assertions` with the timeout. Gone after exit. Gone after `kill -9`. Gone within ≤ 60 s after `kill -STOP`.
2. Display: `awake -t 5m --display-off` run **from the logged-in GUI session** (Terminal, or `launchctl asuser`) turns the display off and keeps the process alive. `-w`, `--app` and `-- cmd` end correctly; signal forwarding and the exit code are correct.
3. Agent: `start`/`stop`/`status`; A-only replacement without a gap (`pmset -g assertions` sampled at 100 ms); `kill -9` of the agent removes A.
4. B call path: `probe clamshell` succeeds. B orphan logic: arm B (with `B_SUPPORTED` forced in a test build), `kill -9` the owner ⇒ the watchdog clears it and removes the marker within 10 s; `kill -STOP` the owner ⇒ cleared within 70 s.
5. Daemon (**ask the owner for sudo first**):
   - install and uninstall, plus reinstall over a running daemon
   - an unauthorized uid is closed at accept
   - a second `awaked` instance is refused (exit 1, via `awaked.lock`) without touching the socket or marker
   - SIGSTOP the client ⇒ lease expiry ≤ 20 s
   - `kill -9` the client ⇒ cleared in ≤ 1 s
   - `kill -9 awaked` with an active lease ⇒ cleared after the restart
   - `kill -STOP awaked` ⇒ the watchdog kickstarts within ≤ 40 s and the state is cleared
   - delayed `pmset`: a test-only fake writer injected via `cfg(test)` integration; on real hardware use `kill -STOP` of the spawned `pmset` child
   - `bootout` while the marker exists ⇒ the watchdog clears it
   - a manual `SleepDisabled=1` ⇒ grants refused and the value is left untouched
   - reboot with an active lease (**ask first**) ⇒ cleared after boot
   - after every test: both the marker state **and** the live/persisted `SleepDisabled` are checked
6. `cargo tree -p awaked -e normal` lists only libc.
7. Second instance: starting a second `awake agent --headless` or `awake menubar` while another agent holds `agent.lock` exits 5 (`busy`); when `awake menubar` is launched by its login item (`XPC_SERVICE_NAME=local.awake.menubar`), it exits 0 instead so `KeepAlive{SuccessfulExit=false}` does not relaunch it in a loop.

### 13.5 Hardware acceptance on a MacBook (human; record `pmset -g log | grep -E "Sleep|Wake"` excerpts)

| # | Test | Pass |
|---|---|---|
| H1 (P0-B) | Baseline: on battery, no awake running, close the lid for 2 min | the log shows `Clamshell Sleep` |
| H2 (P0-B) | `awake run --lid -t 15m` (test build with B forced), on battery, lid closed 10 min | no sleep entry; the sleep detector reports 0 |
| H3 (P0-B) | During H2: plug in the charger, then unplug, with the lid closed | still no sleep |
| H4 (P0-B) | During H2: connect and disconnect an external display with the lid closed, if one is available | still no sleep (or document it) |
| H5 (P0-B) | End the B session with the lid closed on battery | sleeps within 10 s |
| H6 (P0-B) | Docked (AC + external display), lid closed, end the B session | stays awake (desktop mode) |
| H7 | Release B with the lid open, then close the lid | normal clamshell sleep is restored |
| H8 | C: `awake -t 30m --lid --no-sleep`, on battery, lid closed 10 min | awake |
| H9 | During H8, `kill -9` the client | `SleepDisabled` back to 0 within 2 s, and the Mac sleeps within 10 s |
| H10 | Battery guard: `--min-battery <current−1>` with C, lid closed | revoked at the threshold; the Mac sleeps |
| H11 | `awake -t 4h --display-off`, lid open | display off immediately; no idle sleep for the period (spot-check the log) |

**B ships (`B_SUPPORTED=1`) only if H1–H3, H5 and H7 pass.** H4 and H6 failures are documented, and deferred clear moves to v1.1.

---

## 14. Milestones

| Phase | Deliverable | Exit criteria |
|---|---|---|
| **P0** | workspace skeleton, `awake-sys`, `awake probe *` | §13.3 recorded; H1–H7 run on a MacBook with a B test build; `docs/p0-results.md` sets `B_SUPPORTED` |
| **P1** | core + platform + `awake run` (A, display, all end conditions, signals, logs) | §13.2 items 1–3, 7, 12 green; §13.4 items 1–2 |
| **P2** | agent, `start`/`stop`/`status`, `setup`, user watchdog, B mode (if supported), `doctor` | §13.2 items 4–6, 10; §13.4 items 3–4; H1–H7 re-run with the real build |
| **P3** | `awaked`, watchdog daemon, installer/uninstaller, C mode | §13.2 items 8–9, 11; §13.4 items 5–6; H8–H10 |
| **P4** | menu bar, login item | §13.4 item 7; manual UI pass; Quit releases everything; App Nap check (session survives 1 h with the menu bar hidden behind other apps) |
| **P5** | hardening + README | full §13 pass; uninstall leaves no files and no foreign state changed |

If P0 shows B doesn't work on macOS 27, B is compiled out. `--lid` then explains it and points to `--lid --no-sleep`; C is still explicit opt-in only.

---

## 15. Risks

| # | Risk | Mitigation |
|---|---|---|
| 1 | A macOS update adds a privilege check to selector 12 | `KERN_SUCCESS` check + sleep detector; C remains |
| 2 | powerd clears bit 0x02 while the lid is closed (display hot-plug, the first full wake after a dark wake) ⇒ immediate sleep that the 1 s re-assert can't beat | detected and reported as unreliable; H3/H4 measure it |
| 3 | C stuck on | layered recovery (§8.4); doctor detects it; uninstall clears its own marker |
| 4 | Heat in a bag | guards + cooldown + `sleepnow`; B preferred |
| 5 | Ad-hoc signature changes on rebuild | plain LaunchDaemon is unaffected; the reinstall flow does bootout → recover → copy → bootstrap |
| 6 | The daemon disabled in Login Items (BTM) | the watchdog runs the disable path if the job isn't loaded; doctor reports it |

---

## 16. Development rules

1. Build and test on macOS (Apple Silicon). Linux can't build this project; don't cross-compile.
2. Follow the milestones in order. Steps that need a human or root (§13.1, §13.5) are run by, or with the consent of, the machine's owner.
3. Keep `docs/p0-results.md`, `docs/decisions/ADR-*.md` (any deviation from this spec) and `CHANGELOG.md` up to date.
4. Definition of done: §13 fully passes, `cargo clippy -- -D warnings` is clean, `cargo tree` meets the policy, the README covers install, uninstall, every command, and the recovery commands (`sudo pmset -a disablesleep 0`, `awake doctor`).

---

## 17. Backlog (post-v1)
Triggers (on AC, while app X runs, when a display connects, schedule), deferred B clear (if H6 fails), global hotkey, drive-alive, notifications (needs a bundle), a Swift menu bar alternative, `status --json`, a user config file, a Homebrew tap.

---

## 18. Open questions for the owner (defaults chosen; change before P3 if needed)
1. Name and labels `awake` / `local.awake.*`. **Default: yes.**
2. Battery floors: B 20 %, C 25 %, hard 10 %; caps of 12 h. **Default: as listed.**
3. C on battery: `allow_battery = true`. **Default: yes**, after H8–H10 pass.
4. Any v1 triggers? **Default: none** (backlog).

---

## 19. Review resolution log

| Finding | Raised by | Resolution |
|---|---|---|
| `AppleClamshellCausesSleep` isn't refreshed by selector 12 and is absent on desktops ⇒ it can't verify or monitor B | Opus, Gemini, Sol | Verify by `KERN_SUCCESS` plus a hardware test; unconditional re-assert; sleep detector (§5.2, §6.3, §7.1); `B_SUPPORTED` gate |
| B shipped without proof that the lid behaviour changes | Sol | P0 H1–H7 gate (§13.5) |
| `std::time::Instant` pauses during sleep | Opus, Gemini, Sol | `MonoNs` = `CLOCK_MONOTONIC_RAW` (§5.1–5.2) |
| B orphan logic: PID reuse, stopped owner, a shared marker, deleting a needed marker | Opus, Gemini, Sol | `flock` owner + heartbeat; one system-wide owner; required watchdog LaunchAgent (§7.1) |
| Atomic replacement impossible for B and C | Opus, Gemini, Sol | Replacement rules + `MODIFY` (§4.1, §8.2) |
| Revoking C with the lid closed doesn't sleep | Opus | `pmset sleepnow` after revoke (§7.1, §8.3) |
| Watchdog recovery races the writer | Sol | Single writer; watchdog kickstarts through launchd; writes only if the job isn't loaded (§8.3–8.4) |
| Uninstaller clears a foreign `SleepDisabled` | Opus, Sol | Clears only with the marker (§8.1) |
| Cooldown both a session state and an exit | Opus, Gemini | Separate persisted policy (§6.2) |
| Arm `>=` versus tick `<=` battery conflict; telemetry definitions | Sol, Gemini | `>` at arm, `<=` at revoke; power telemetry rules (§5.2, §8.3) |
| `pmset -g` uses tabs | Gemini | Token parser (§8.3) |
| `/var/run` is group-writable; the helper directory may be missing | Gemini | `/var/run/awake/` + `install -d`; `/private/var/run` exempt (§8.1) |
| Missing Foundation/libobjc; CoreGraphics in the root daemon | Gemini, Opus | NSProcessInfo and CoreGraphics dropped from the core; `DesktopMode` used (§2, §5.1) |
| `--until` needs a local-time API | Gemini | `resolve_local_hm` (§5.2) |
| `start -- CMD` undefined; arguments with spaces | Gemini | Refused; percent-encoded agent protocol (§10) |
| A owner hang keeps the Mac awake forever | Sol | Assertion timeouts of 60 s, renewed (§6.1) |
| Blocking `pmset` stalls the loop; unbounded children | Gemini, Opus | Non-blocking writer, 5 s timeout + SIGKILL (§5.1, §8.3) |
| `EVENT` interleaving; slow-client DoS; auth before read | Gemini, Sol | Rules in §8.2 |
| Heartbeat file causes SSD writes and false kills | Gemini | Removed; watchdog uses a STATUS probe (§8.4) |
| App Nap can starve lease renewal | Opus | `beginActivityWithOptions`; TTL 20 s, renew 5 s (§11, §8.1) |
| launchd keys unspecified | Opus | Specified (§8.1) |
| BTM can disable the daemon | Opus | Watchdog fallback + doctor (§8.4, §15) |
| FFI details (assertion level 255, `mach_task_self`, `SOL_LOCAL`, CFBoolean, `ESRCH`, `EVFILT_SIGNAL`) | Gemini, Opus | §5.1, §6.3, §8.2 |
| `/tmp` agent-socket squatting | Gemini | `~/Library/Application Support/awake/agent.sock` with fallback (§10) |
| `proc_name` truncation | Opus, Gemini | `proc_pidpath` basename fallback (§6.1) |
| Cuts: user config, `--json`, doctor `--fix`, rate limit, log rotation, NSProcessInfo, CoreGraphics, heartbeat file, in-process hang thread, deferred clear | Opus, Gemini, Sol | Cut or moved to backlog (§17) |
| Not adopted: cut `--app` (Gemini) | — | Kept: the owner asked for "while app X runs"; the truncation fallback addresses the edge case |
| Not adopted: C AC-only by default (Sol) | — | Kept on battery (the owner wants lid-closed on battery), but behind `allow_battery` and the H8–H10 acceptance gate |
