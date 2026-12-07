# awake

[![CI](https://github.com/kristofsbe/awake/actions/workflows/ci.yml/badge.svg)](https://github.com/kristofsbe/awake/actions/workflows/ci.yml)

A small, fail-safe macOS keep-awake utility written in Rust for Apple Silicon. It provides a CLI, a native menu bar app, and an optional root daemon (`awaked`) for keeping a MacBook awake with the lid closed—designed so crashes, hangs, reboots, low battery, or high thermal pressure never leave your Mac stuck awake. For full design details, see [`docs/SPEC.md`](docs/SPEC.md).

<p>
  <img src="docs/images/menubar.png" width="84" alt="awake in the macOS menu bar: idle (outline cup) and active (filled cup)">
</p>
<p>
  <img src="docs/images/menu.png" width="523" alt="The awake menu with the Keep awake submenu open: 30 min, 1 h, 2 h, 4 h, 8 h, Until stopped">
</p>

## Status

| Mechanism | Purpose | Status |
|---|---|---|
| **A** (default) | Keep awake with the lid open (IOKit power assertion, no root) | **Works.** Released immediately on exit/crash and within 60 s if hung. |
| **B** (`--lid`) | Unprivileged clamshell selector for lid-closed use | **Compiled out (`B_SUPPORTED=0`).** Passed H1, H2, H5, and H7 on a MacBook, but failed H3: plugging in or unplugging the charger with the lid closed causes macOS to sleep anyway. `--lid` alone refuses (exit 2) and points to `--lid --no-sleep`. |
| **C** (`--lid --no-sleep`) | Lid-closed keep-awake via `awaked` (`SleepDisabled` with lease, guards, recovery, and watchdog) | **H8 & H9 pass** (10 min lid-closed on battery; `kill -9` of client clears `SleepDisabled` in ≤ 0.2 s and sleeps the Mac 5.3 s later). Remaining drills listed in [Testing status](#testing-status). |

## Install

**Requirements:** macOS 26 or later on Apple Silicon, Rust stable, and Xcode command-line tools. No Xcode project or Developer ID is required (binaries are ad-hoc signed).

```sh
# 1. Install the awake CLI and menu bar binary into ~/.cargo/bin (stable path for LaunchAgents)
cargo install --path crates/awake

# 2. Load the user LaunchAgents (B orphan watchdog + menu bar login item)
awake setup --login

# 3. Optional — only needed for lid-closed mode (--lid --no-sleep): build and install awaked
cargo build --release
sudo target/release/awake daemon install

# 4. Verify the installation
awake doctor
```

- Headless / SSH build without the menu bar UI: `cargo build --release --no-default-features -p awake`.
- `sudo target/release/awake daemon install` reads the allowed user from `SUDO_UID` (or `--uid N`), installs `awaked` to `/Library/PrivilegedHelperTools/local.awake.awaked`, ad-hoc signs it, writes `/Library/Application Support/awake/awaked.conf`, and loads both LaunchDaemons (`local.awake.awaked-watchdog` and `local.awake.awaked`). Run it from `target/release/awake` because it copies the sibling `awaked` binary. Re-running over an existing install is safe.

### Uninstall

```sh
sudo "$(command -v awake)" daemon uninstall                       # if the daemon was installed (sudo's PATH lacks ~/.cargo/bin)
awake stop && awake unsetup                                       # stop session and remove LaunchAgents
cargo uninstall awake                                             # if installed via cargo install
rm -rf ~/Library/Application\ Support/awake ~/Library/Logs/awake  # optional: remove state and logs
```

`daemon uninstall` clears `SleepDisabled` only if awake's marker is present; if something else set `SleepDisabled`, it is left untouched with a warning.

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

### Options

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

### Subcommands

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

### Menu bar

Start with `awake menubar` or install as a login item via `awake setup --login`. The icon reflects state: outline cup (idle), filled cup (active), filled cup with its base split off by a gap (lid-closed mode), or warning triangle (warning or error).

Menu items:
- **Status line** — current session, remaining time/end clock, or recent error.
- **Keep awake** — `30 min`, `1 h`, `2 h`, `4 h`, `8 h`, or `Until stopped` (with C enabled, `Until stopped` uses the daemon cap: 12 h, or `max_session_hours` if lower).
- **Turn display off now** — immediately sleeps the display without changing the session.
- **Keep display on** — toggles display-sleep prevention (re-applied live to an active session).
- **Lid-closed mode** — mechanism B toggle (hidden in default builds while `B_SUPPORTED=0`).
- **Lid-closed: block all sleep (needs awaked)** — mechanism C toggle (disabled until `awaked` is installed).
- **Stop** — ends the active session.
- **Details** — live battery/AC, thermal pressure, lid & desktop mode, B state, `SleepDisabled` (live & persisted), unexpected sleeps, and active mechanism or thermal cooldown.
- **Open at login** / **Quit** — toggles the login item; Quit stops any active session before exiting.

## Recommended settings

- **Prefer mechanism A** (the default) unless you specifically need the lid closed.
- **Always bound C sessions** with the shortest practical `-t` or `--until`, or pair a deadline with `-- CMD`, `--app`, or `-w`.
- **Keep the default guards** for lid-closed use: 25% battery floor for C (20% for B; `awaked` enforces a 10% hard floor), `heavy` thermal cutoff, and a 12 h cap.
- To restrict lid-closed mode C to AC power only, set `allow_battery = false` in `/Library/Application Support/awake/awaked.conf` (changes apply when `awaked` restarts).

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

Lid sessions end automatically on low battery, high thermal pressure, or invalid/stale telemetry (> 30 s). A thermal trip enforces a 5 min cooldown before another lid session can start. Whenever C ends with the lid closed (deadline, guard, `awake stop`, or client crash), `awaked` verifies `SleepDisabled` is cleared and then runs `pmset sleepnow` so the Mac actually sleeps.

### Recovery commands

```sh
sudo pmset -a disablesleep 0                            # always restores normal sleep
awake doctor                                            # diagnose issues and print exact fixes
awake probe clamshell --set 0                           # clear mechanism B bit manually
sudo launchctl kickstart -k system/local.awake.awaked   # restart awaked (triggers recovery)
```

Logs: `~/Library/Logs/awake/awake.log` (user) and `/Library/Logs/awake/awaked.log` (daemon), each truncated at 1 MiB. See [`docs/SPEC.md`](docs/SPEC.md) for the complete file and state layout.

## Testing status

Unit and integration tests pass (`cargo test --workspace`), mechanism A is verified, and hardware results on a MacBook are recorded in [`docs/p0-results.md`](docs/p0-results.md) (checklist in [`docs/hardware-acceptance.md`](docs/hardware-acceptance.md)): **H8 and H9 pass** for C; **B remains compiled out** after failing H3.

Remaining hardware and manual tests:
- **H10**: C battery guard revokes the lease at the battery floor and sleeps the Mac.
- **H11**: `--display-off` turns the display off immediately and prevents idle sleep for the full duration.
- **H4 / H6** *(requires an external display)*: clamshell behavior on display hot-plug during B (H4) and staying awake in docked desktop mode after B ends (H6).
- **Root daemon failure drills** ([`docs/SPEC.md`](docs/SPEC.md) §13.4 item 5): reinstall over a running daemon, `kill -9` / `kill -STOP` `awaked`, `bootout` with the marker present, foreign `SleepDisabled` left untouched, second `awaked` instance refused, and reboot with an active lease—each confirming `SleepDisabled` is restored (or left alone when foreign).
- **P4 menu bar pass**: manual check of every menu item and Quit cleanup, plus an App Nap test proving a session survives 1 h with the menu bar hidden.

## Development

```sh
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo tree -p awaked -e normal                          # policy: only libc + workspace crates
AWAKE_FORCE_B=1 cargo build --release                   # B test build (hardware testing only)
```

Debug builds include non-root daemon testing overrides ([`docs/decisions/ADR-0006-debug-dev-harness.md`](docs/decisions/ADR-0006-debug-dev-harness.md)); release builds contain none.

CI runs the format, lint, test and dependency checks on every push. Security reports: see [`SECURITY.md`](SECURITY.md).

**Project layout:**
- `crates/awake-sys` — raw Darwin/IOKit/CoreFoundation FFI bindings
- `crates/awake-core` — pure session, guard, protocol, and state logic (no I/O)
- `crates/awake-platform` — macOS implementation (IOKit, kqueue, signals, telemetry, logging)
- `crates/awake` — CLI, background agent, menu bar (`objc2`), setup, doctor, probes, daemon installer
- `crates/awaked` — minimal root daemon, watchdog, and recovery binary

## License

MIT — see [`LICENSE`](LICENSE).
