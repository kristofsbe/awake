# awake

A small, fail-safe macOS keep-awake utility in Rust, written to replace Amphetamine on
Apple Silicon. It has a CLI, a native menu bar and an optional root daemon for keeping
the Mac awake with the lid closed. The spec is in [`docs/SPEC.md`](docs/SPEC.md).

- **Keep awake** (mechanism A): an IOKit power assertion. No root. It is released when
  awake exits or crashes, and within 60 s if awake hangs (the assertion has a timeout
  that awake renews every 20 s).
- **Lid closed, default** (mechanism B, `--lid`): the unprivileged clamshell selector,
  re-asserted every second. The kernel's emergency sleep keeps working. **This mode is
  turned off until the P0 hardware test passes** (see `docs/p0-results.md`).
- **Lid closed, block all sleep** (mechanism C, `--lid --no-sleep`): `SleepDisabled`
  through `awaked`, protected by a lease, battery and thermal guards, a durable marker,
  recovery every time the daemon starts, and a watchdog.

If anything ever looks stuck: **`sudo pmset -a disablesleep 0`** always restores normal
sleep, and **`awake doctor`** explains what is going on.

## Build

Requirements: macOS 14 or later on Apple Silicon, Rust stable and the Xcode command-line
tools. You don't need an Xcode project or a Developer ID; the binaries are ad-hoc signed.

```sh
cargo build --release            # target/release/awake and target/release/awaked
cargo install --path crates/awake   # optional: puts awake in ~/.cargo/bin (stable path for LaunchAgents)
```

To build without the menu bar (for example over SSH): `cargo build --release --no-default-features -p awake`.

## Install

```sh
# 1. User LaunchAgents: the B orphan watchdog (needed for --lid) and, with --login,
#    the menu bar as a login item.
awake setup --login              # or: scripts/setup-user.sh

# 2. Optional, only for --lid --no-sleep: the root daemon.
cargo build --release
sudo target/release/awake daemon install   # or: scripts/install-daemon.sh
awake doctor
```

`sudo awake daemon install` takes the allowed user from `SUDO_UID` (or `--uid N`). It
copies `awaked` to `/Library/PrivilegedHelperTools/local.awake.awaked`, ad-hoc signs it,
writes `/Library/Application Support/awake/awaked.conf` and loads two LaunchDaemons
(`local.awake.awaked` and `local.awake.awaked-watchdog`). Running it again over an
existing install is safe: it stops the old daemon, runs the recovery path, then replaces
the files.

## Uninstall

```sh
sudo awake daemon uninstall      # or: scripts/uninstall-daemon.sh
awake unsetup                    # or: scripts/uninstall-user.sh
rm -rf ~/Library/Application\ Support/awake ~/Library/Logs/awake   # optional: state and logs
```

The daemon uninstaller only clears `SleepDisabled` if awake set it (that is, if the C
marker exists). If something else set it, it is left alone and you get a warning.

## Commands

```
awake [run] [END] [DISPLAY] [LID] [GUARDS] [-q] [-- CMD ARGS...]
```

| Option | Meaning |
|---|---|
| `-t, --for 90s\|45m\|4h\|1h30m\|2d` | stay awake for a duration (max 7 days without `--lid`) |
| `--until HH:MM` | until the next occurrence of a local clock time (DST-safe) |
| `-w, --pid PID` | while a process runs |
| `--app NAME` | while a process with this name runs (exact `proc_name`, or the executable name for names over 31 bytes) |
| `-- CMD ARGS…` | run a command and stay awake while it runs. Its stdio is inherited, signals are forwarded, and awake exits with the command's exit code |
| `-t`/`--until` + `-w`/`--app`/`--` | one deadline plus one process end: whichever comes first (this is how `--lid --no-sleep` watches a process) |
| (no end) | indefinitely (with `--lid`: up to the 12 h cap) |
| `--display-off` | turn the display off now and stay awake |
| `--display-on` | keep the display on too |
| `--lid` | lid-closed mode B (turned off until P0 passes; needs `awake setup`) |
| `--lid --no-sleep` | lid-closed mode C through `awaked` (needs `-t` or `--until`, optionally with `-w`/`--app`/`--`) |
| `--min-battery PCT` | battery floor (defaults: off without `--lid`, 20 % for B, 25 % for C; the daemon never goes below 10 %) |
| `--thermal-cutoff heavy\|trapping` | thermal level that ends the session (defaults: trapping without `--lid`, heavy for B and C) |
| `--max DURATION` | cap (lid modes: default 12 h, at most 24 h) |
| `-q` | quiet |

Other commands:

| Command | What it does |
|---|---|
| `awake start [options]` | hands the session to the background agent (starts `awake agent --headless` if no agent or menu bar is running) |
| `awake stop` | ends the agent's session |
| `awake status` | the agent's session plus the real system state: assertions, `SleepDisabled`, whether B is asserted by awake, lid, AC, battery, thermal, cooldown and the daemon |
| `awake display-off` | turns the display off now without changing the session |
| `awake menubar` | the agent with the menu bar UI (refuses with exit 5 if another agent is running) |
| `awake agent --headless` | the agent without a UI (exits after 10 min without a session) |
| `awake watchdog` | one-shot cleanup of an orphaned B owner (run by the LaunchAgent every 10 s) |
| `awake setup [--login]` / `awake unsetup` | installs or removes the user LaunchAgents |
| `awake doctor` | diagnostics and suggested fix commands (never fixes anything itself) |
| `sudo awake daemon install [--uid N]` / `uninstall` / `awake daemon status` | the root daemon |
| `awake probe clamshell [--set 0\|1]` / `thermal [--watch]` / `power` / `lid` / `sleepdisabled` | P0 developer probes that print raw values |

Examples:

```sh
awake -t 4h --display-off            # display off now, stay awake 4 h
awake --until 23:30                  # until 23:30
awake -- cargo build --release       # stay awake while the build runs
awake --app "Final Cut Pro"          # while an app runs
awake start -t 2h && awake status    # background session
awake --lid --no-sleep -t 3h         # lid closed, all sleep blocked, with guards
awake --lid --no-sleep -t 3h -- ./render.sh   # lid closed while a job runs, 3 h at most
```

### Exit codes

| Code | Meaning |
|---|---|
| 0 | ok (deadline reached, stopped, or the watched process exited) |
| 1 | usage error, or invalid target (no such PID or app) |
| 2 | mechanism unavailable, or B not validated |
| 3 | a guard tripped (battery, thermal, telemetry), or the thermal cooldown is active |
| 4 | daemon unreachable or unauthorized, or the lease was lost |
| 5 | busy: another B or C owner, or another agent |
| 130 / 143 / 129 | interrupted by SIGINT / SIGTERM / SIGHUP |
| with `-- CMD` | the command's exit code, or 128+signal |

## How it fails safe

| Failure | Mechanism | Back to normal within |
|---|---|---|
| awake crash or `kill -9` | A | immediately (the kernel drops the assertion) |
| awake hung or stopped | A | 60 s (assertion timeout) |
| awake crash / hang | B | 10 s (lock) / 70 s (heartbeat), as long as `awake setup` has loaded the watchdog |
| Client crash / client stopped | C | 1 s / 20 s (lease TTL) |
| `awaked` crash / hang | C | about 5 s (launchd restart + recovery) / about 40 s (watchdog → kickstart) |
| Reboot or power loss | C | when `awaked` loads at the next boot (A and B clear by themselves) |

Guards end lid sessions on low battery, high thermal pressure, or invalid or stale
telemetry. A thermal trip also blocks new lid sessions for 5 min (the cooldown). When C
ends with the lid closed (a guard, the deadline, `awake stop`, a crashed client), the
daemon runs `pmset sleepnow` once it has verified the clear, because clearing
`SleepDisabled` alone does not make the Mac sleep.

## Files

| Path | What |
|---|---|
| `~/Library/Application Support/awake/` | `agent.sock`, `agent.lock`, `b-owner` (B marker), `cooldown`, `state` (B reliability) |
| `~/Library/Logs/awake/awake.log` | user log (`<RFC3339> <pid> <level> <event> k=v…`, truncated at 1 MiB) |
| `~/Library/LaunchAgents/local.awake.{watchdog,menubar}.plist` | user LaunchAgents |
| `/Library/PrivilegedHelperTools/local.awake.awaked` | the daemon binary |
| `/Library/LaunchDaemons/local.awake.awaked{,-watchdog}.plist` | daemon jobs |
| `/Library/Application Support/awake/` | `awaked.conf`, `c-active` (C marker), `cooldown` |
| `/var/run/awake/awaked.sock` | daemon socket (owned by the allowed user, mode 0600; connections are also authorized with `getpeereid` when accepted) |
| `/var/run/awake/awaked.lock` | single-instance lock (one `SleepDisabled` writer) |
| `/Library/Logs/awake/awaked.log` | daemon log |

## Recovery commands

```sh
awake doctor                                        # what is wrong, and the fix
sudo pmset -a disablesleep 0                        # clear SleepDisabled no matter who set it
awake probe clamshell --set 0                       # clear the B bit by hand
sudo launchctl kickstart -k system/local.awake.awaked   # restart the daemon (it recovers on start)
pmset -g assertions | grep awake                    # what awake holds right now
```

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo tree -p awaked -e normal                      # must list only libc + workspace crates
AWAKE_FORCE_B=1 cargo build --release               # B test build (P0 hardware tests only)
```

Debug builds can run `awaked` without root, against a fake `pmset`, for exercising the
event loop (see `docs/decisions/ADR-0006-debug-dev-harness.md`). Release builds contain
none of these overrides.

Project layout: `crates/awake-sys` (raw FFI), `awake-core` (pure logic, no I/O),
`awake-platform` (macOS implementation), `awake` (CLI, agent, menu bar), `awaked` (daemon).
