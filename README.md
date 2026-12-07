# awake

[![CI](https://github.com/kristofsbe/awake/actions/workflows/ci.yml/badge.svg)](https://github.com/kristofsbe/awake/actions/workflows/ci.yml)

A small, fail-safe keep-awake utility for Apple Silicon Macs, written in Rust. It bundles a CLI, a native menu bar panel, and an optional root helper (`awaked`) for lid-closed sessions.

- **Fail-safe by design** — every mechanism releases on its own after a crash, hang or reboot, and lid-closed sessions end on low battery or high thermal pressure, so your Mac is not left stuck awake.
- **Honest status** — reports the real macOS power, thermal, lid, and `SleepDisabled` state rather than what it asked for.
- **CLI and menu bar in one binary** — native AppKit popover (`objc2`) and a scriptable CLI sharing one background agent, with no Xcode project or Developer ID required.
- **Guarded lid-closed mode** — optional root daemon (`awaked`) with mandatory time caps, battery and thermal cutoffs, cooldowns, and automatic `pmset sleepnow` on end.

<p>
  <img src="docs/images/menu.png" width="288" alt="awake panel (idle): Not active header with battery status, For/Until scroll wheels set to 1 hour, preset buttons 30m to 4h and ∞ with 1h highlighted, Keep awake for 1h button, Keep display on switch with a caption explaining the display won't lock, Lid closed: block all sleep switch, and a footer with Display off, a settings gear, and Quit">&nbsp;&nbsp;<img src="docs/images/menu-active.png" width="288" alt="awake panel (active): live countdown (59:47 left, ends 14:07, display kept on, won't lock by itself) with progress bar, extend buttons (+15m, +30m, +1h, ∞), a red Stop button, display and lid-closed switches, and the footer">
</p>

For full design details, see [`docs/SPEC.md`](docs/SPEC.md).

## Install

**Requirements:** macOS 26 or later on Apple Silicon, Rust stable, and Xcode Command Line Tools. Binaries are ad-hoc signed.

```sh
# 1. Install awake (CLI + menu bar) into ~/.cargo/bin (stable path for LaunchAgents)
cargo install --path crates/awake

# 2. Load the user LaunchAgents (B orphan watchdog + menu bar login item)
awake setup --login

# 3. Optional — only needed for lid-closed mode (--lid --no-sleep): build and install awaked
cargo build --release
sudo target/release/awake daemon install

# 4. Verify the installation
awake doctor
```

- **Headless / SSH build** (no menu bar UI): `cargo build --release --no-default-features -p awake`.
- **About `daemon install`:** reads the allowed user from `SUDO_UID` (or `--uid N`), installs and ad-hoc signs `/Library/PrivilegedHelperTools/local.awake.awaked`, writes `/Library/Application Support/awake/awaked.conf`, and loads both LaunchDaemons (`local.awake.awaked-watchdog` and `local.awake.awaked`). Run it via `target/release/awake` so it copies the sibling `awaked` binary. Safe to re-run over an existing install.

### Uninstall

```sh
sudo "$(command -v awake)" daemon uninstall                       # if awaked was installed (sudo's PATH lacks ~/.cargo/bin)
awake stop && awake unsetup                                       # stop session and remove LaunchAgents
cargo uninstall awake                                             # if installed via cargo install
rm -rf ~/Library/Application\ Support/awake ~/Library/Logs/awake  # optional: remove state and logs
```

`daemon uninstall` clears `SleepDisabled` only when awake's marker is present; a foreign `SleepDisabled` is left untouched with a warning.

## Usage

### Common examples

```sh
awake -t 4h --display-off                      # turn display off now, stay awake 4 h
awake --until 23:30                            # stay awake until 23:30 local time
awake -- cargo build --release                 # stay awake while a command runs
awake --app "Final Cut Pro"                    # stay awake while an app/process runs
awake start -t 2h && awake status              # run in the background and inspect real system state
awake stop                                     # stop the background session
awake --lid --no-sleep -t 3h                   # lid closed via awaked (with battery & thermal guards)
awake --lid --no-sleep -t 3h -- ./render.sh    # lid closed while a job runs, 3 h at most
```

### Menu bar

<p>
  <img src="docs/images/menubar.png" width="84" alt="awake menu bar icons: outline cup when idle and filled cup when active">
</p>

Launch with `awake menubar` or install as a login item via `awake setup --login`.

- **Icons** — outline cup (idle), filled cup (active), filled cup with its base split off by a gap (lid-closed mode), or warning triangle (warning or error).
- **Clicks** — left-click toggles an "until stopped" session (using the current switches); right-click or Control-click opens the panel. Hover for the same status as the panel header (time left, end time, what the display does), or *awake — not active* when idle.

**Inside the panel:**
- **Header** — *Not active* with battery and power source when idle; live countdown, end time, what the display does (e.g. *display off after 20m · locks 5m later*), and a progress bar while active. Errors appear here for 15 s.
- **For | Until** — scroll wheels (trackpad, mouse wheel, or click above/below). *For* picks hours and 5-minute steps; *Until* picks the next occurrence of a 24-hour clock time.
- **Presets / Extend** — `30m`, `45m`, `1h`, `2h`, `4h` set the wheels without starting (matching preset highlighted); `∞` fades the wheels to select "until stopped" (turning a wheel leaves `∞`). While a timed session is active, the row becomes `+15m`, `+30m`, `+1h`, and `∞` to extend immediately.
- **Keep awake / Stop** — starts the selected duration or stops the running session.
- **Switches** — **Keep display on** (re-applied live to an active session; a caption underneath shows what macOS does otherwise, read from your settings, e.g. "The display turns off after 20 min idle, password 5 min later.") and **Lid closed: block all sleep** (mechanism C; disabled until `awaked` is installed; with C on, `∞` is limited to 12 h, or `max_session_hours` if lower, shown as *12h max*). A mechanism B switch appears only in builds with `B_SUPPORTED=1`.
- **Display off · ⚙ · Quit** — turns the display off now without changing any session; the gear (collapsed whenever the panel opens, filled while open) expands a box with **Open at login** and live status details (battery/AC, thermal pressure, lid & desktop mode, B state, live and persisted `SleepDisabled`, unexpected sleeps, and active mechanism or thermal cooldown); **Quit** stops any active session before exiting.

### CLI reference

Syntax: `awake [run] [END] [DISPLAY] [LID] [GUARDS] [-q] [-- CMD ARGS...]`

| Option | Meaning |
|---|---|
| `-t, --for DURATION` | Duration: `90s`, `45m`, `4h`, `1h30m`, `2d` (max `7d` without `--lid`; min `1m` for `--lid --no-sleep`) |
| `--until HH:MM` | Next occurrence of local 24-hour clock time (DST-safe) |
| `-w, --pid PID` | While process `PID` runs |
| `--app NAME` | While a process named `NAME` runs (exact `proc_name`, or executable basename for long names) |
| `-- CMD ARGS…` | Foreground only: run command, inherit stdio, forward signals, exit with its status (`128+sig` on signal) |
| `-t`/`--until` + `-w`/`--app`/`--` | Combine one deadline with one process end: whichever finishes first (required for C with a process) |
| *(no end)* | Indefinite without `--lid` (mechanism C always requires `-t` or `--until`) |
| `--display-off` / `--display-on` | Turn display off immediately (GUI session) / keep display on (default: display may sleep) |
| `--lid` | Mechanism B (compiled out; refuses with exit 2 and points to `--lid --no-sleep`) |
| `--lid --no-sleep` | Mechanism C through `awaked` (requires `-t` or `--until`, optionally with `-w`/`--app`/`--`) |
| `--min-battery PCT` | Battery floor `0..95` (optional `%`). Defaults: off (A), 20% (B), 25% (C); daemon hard floor 10% |
| `--thermal-cutoff heavy\|trapping` | Thermal level that ends the session. Defaults: `trapping` (A), `heavy` (B and C) |
| `--max DURATION` | Session cap (min `1m`; lid modes default `12h`, max `24h`) |
| `-q, --quiet` | Quiet output (`-h`/`--help`, `-V`/`--version` also supported) |

**Subcommands:**

| Command | Purpose |
|---|---|
| `awake start [options]` / `stop` / `status` | Control the background agent (auto-starts `awake agent --headless` if needed) and inspect live system state |
| `awake display-off` | Turn the display off now without changing any session |
| `awake menubar` / `awake agent --headless` | Run the agent with the menu bar UI, or headless (exits after 10 min idle) |
| `awake setup [--login]` / `unsetup` | Install or remove the user LaunchAgents |
| `awake doctor` | Read-only diagnostics and suggested fix commands |
| `sudo awake daemon install [--uid N]` / `uninstall` / `status` | Install, remove, or check `awaked` |
| `awake watchdog` | One-shot B orphan cleanup (run every 10 s by LaunchAgent) |
| `awake probe clamshell [--set 0\|1] \| thermal [--watch] \| power \| lid \| sleepdisabled` | Raw hardware telemetry probes |

**Exit codes:** `0` ok · `1` usage/invalid target · `2` mechanism unavailable (or B not validated) · `3` guard tripped or thermal cooldown · `4` daemon unreachable/unauthorized or lease lost · `5` busy (another B/C owner or agent) · `129`/`130`/`143` SIGHUP/SIGINT/SIGTERM · with `-- CMD`: the command's exit code.

## Mechanisms and status

| Mechanism | Purpose | Status |
|---|---|---|
| **A** (default) | Keep awake with the lid open (IOKit power assertion, no root) | **Works.** Released immediately on exit/crash and within 60 s if hung. |
| **B** (`--lid`) | Unprivileged clamshell selector for lid-closed use | **Compiled out (`B_SUPPORTED=0`).** Passed H1, H2, H5, and H7 on a MacBook, but failed H3: plugging in or unplugging the charger with the lid closed causes macOS to sleep anyway. `--lid` alone refuses (exit 2) and points to `--lid --no-sleep`. |
| **C** (`--lid --no-sleep`) | Lid-closed keep-awake via `awaked` (`SleepDisabled` with lease, guards, recovery, and watchdog) | **H8 & H9 pass** (10 min lid-closed on battery; `kill -9` of client clears `SleepDisabled` in ≤ 0.2 s and sleeps the Mac 5.3 s later). Remaining drills listed in [Testing status](#testing-status). |

## Safety and recovery

![awake architecture: processes, privileges, and mechanisms](docs/diagrams/architecture.svg)

| Failure | Mechanism | Back to normal within |
|---|---|---|
| `awake` crash or `kill -9` | A | Immediate (kernel releases assertion) |
| `awake` hung or stopped | A | ≤ 60 s (assertion timeout, renewed every 20 s) |
| `awake` crash / hang | B | ≤ 10 s (lock) / ≤ 70 s (heartbeat), with `awake setup` loaded |
| Client crash / stopped | C | ≤ 1 s (peer exit) / ≤ 20 s (lease TTL, renewed every 5 s) |
| `awaked` crash / hang | C | ~5 s (launchd restart + recovery) / ~40 s (watchdog → kickstart) |
| Reboot or power loss | C | Next boot when `awaked` loads (A and B clear automatically) |

Lid sessions end automatically on low battery, high thermal pressure, or invalid/stale telemetry (> 30 s). A thermal trip enforces a 5 min cooldown before another lid session can start. Whenever C ends with the lid closed (deadline, guard, `awake stop`, or client crash), `awaked` verifies `SleepDisabled` is cleared and runs `pmset sleepnow` so the Mac actually sleeps.

### Recommended settings

- **Prefer mechanism A** (the default) unless you specifically need the lid closed.
- **Keep C sessions bounded** to the shortest practical `-t` or `--until`, or pair a deadline with `-- CMD`, `--app`, or `-w`.
- **Keep the default guards** for lid-closed use: 25% battery floor for C (20% for B; `awaked` enforces a 10% hard floor), `heavy` thermal cutoff, and a 12 h cap.
- **AC-only lid-closed mode:** set `allow_battery = false` in `/Library/Application Support/awake/awaked.conf` (applies when `awaked` restarts).

### Recovery commands

```sh
sudo pmset -a disablesleep 0                            # always restores normal sleep
awake doctor                                            # diagnose issues and print exact fixes
awake probe clamshell --set 0                           # clear mechanism B bit manually
sudo launchctl kickstart -k system/local.awake.awaked   # restart awaked (triggers recovery)
```

Logs: `~/Library/Logs/awake/awake.log` (user) and `/Library/Logs/awake/awaked.log` (daemon), each truncated at 1 MiB. See [`docs/SPEC.md`](docs/SPEC.md) for the complete file and state layout.

## Testing status

Unit and integration tests pass (`cargo test --workspace`), mechanism A is verified, and MacBook hardware results are recorded in [`docs/p0-results.md`](docs/p0-results.md) (checklist in [`docs/hardware-acceptance.md`](docs/hardware-acceptance.md)): **H8 and H9 pass** for C; **B remains compiled out** after failing H3.

Remaining hardware and manual tests:
- **H10**: C battery guard revokes the lease at the battery floor and sleeps the Mac.
- **H11**: `--display-off` turns the display off immediately and prevents idle sleep for the full duration.
- **H4 / H6** *(requires an external display)*: clamshell behaviour on display hot-plug during B (H4) and staying awake in docked desktop mode after B ends (H6).
- **Root daemon failure drills** ([`docs/SPEC.md`](docs/SPEC.md) §13.4 item 5): reinstall over a running daemon, `kill -9` / `kill -STOP` `awaked`, `bootout` with the marker present, foreign `SleepDisabled` left untouched, second `awaked` instance refused, and reboot with an active lease—each confirming `SleepDisabled` is restored (or left alone when foreign).
- **P4 menu bar pass**: manual check of every panel control and Quit cleanup, plus an App Nap test proving a session survives 1 h with the menu bar hidden.

## Development

```sh
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo tree -p awaked -e normal                          # policy: only libc + workspace crates
AWAKE_FORCE_B=1 cargo build --release                   # B test build (hardware testing only)
```

Debug builds include non-root daemon testing overrides ([`docs/decisions/ADR-0006-debug-dev-harness.md`](docs/decisions/ADR-0006-debug-dev-harness.md)); release builds contain none. CI runs the format, lint, test, and dependency checks on every push. Security reports: see [`SECURITY.md`](SECURITY.md).

**Workspace layout:**
- `crates/awake-sys` — raw Darwin/IOKit/CoreFoundation FFI bindings
- `crates/awake-core` — pure session, guard, protocol, and state logic (no I/O)
- `crates/awake-platform` — macOS implementation (IOKit, kqueue, signals, telemetry, logging)
- `crates/awake` — CLI, background agent, menu bar (`objc2`), setup, doctor, probes, daemon installer
- `crates/awaked` — minimal root daemon, watchdog, and recovery binary

## License

MIT — see [`LICENSE`](LICENSE).
