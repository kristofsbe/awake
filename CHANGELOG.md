# Changelog

## Unreleased

### Fixed
- Menu bar extensions keep watching the original app or PID and respect the remaining
  `--max` limit. A stale Stop button can no longer start a session just after expiry.
- Session status shows the earlier limit when `--max` caps a process timer.
- Doctor reports failed assertion releases and unknown sleep state. It no longer
  recommends resetting system-wide sleep settings for unrelated problems.

### Changed
- Menu bar icon: bundled minimalist cup (no saucer) template images: outline when idle,
  filled when active, filled with the base split off by a gap in lid-closed mode. Replaces
  the SF Symbols cup-and-saucer and laptop.
- Menu bar: left-click the icon toggles "until stopped"; right-click or Control-click opens a
  new panel (`NSPopover`) replacing the menu: For/Until scroll wheels (hours and 5-minute steps,
  or a clock time), presets `30m` `45m` `1h` `2h` `4h` `∞` that set the picker, a live countdown with progress and
  `+15m` `+30m` `+1h` `∞` extend buttons while active, switches for the toggles, and a
  gear that expands Open at login and the status details.
- Menu bar: a caption under "Keep display on" shows the macOS display-sleep time and
  screen-lock delay (read from `pmset -g` and `sysadminctl -screenLock status` when the
  panel opens); while active, a second header line says e.g. "display off after 20m ·
  locks 5m later" or "display kept on · won't lock by itself" instead. The menu bar
  tooltip uses the same wording as the panel header (no more "lid: C"), and a capped
  lid-closed "until stopped" session shows "12h max" instead of "daemon cap". When idle,
  the panel and tooltip say "Not active".
- Minimum macOS is now 26 (the only version the bundled-SVG icon loading is tested on).

## 1.0.0 (2026-12-05, first build)

Implemented SPEC v1.0 milestones P0–P5 in code.

Hardware acceptance on a test MacBook (2026-12-06, see `docs/p0-results.md`): mechanism B
passes H1, H2, H5 and H7 but fails H3 (plugging in or unplugging the charger with the lid
closed makes macOS sleep), so B stays compiled out (`B_SUPPORTED=0`). Mechanism C passes
H8 and H9. Still pending: H10, H11 and the sudo daemon failure drills (SPEC §13.4 item 5).

### Added
- `awake-sys` (raw FFI), `awake-core` (pure logic with 42 table-driven tests),
  `awake-platform` (macOS implementation), the `awake` binary (CLI, agent, menu bar,
  watchdog, setup, doctor, probes, daemon installer) and `awaked` (root daemon, watchdog
  and recovery modes).
- Mechanism A with a 60 s renewable assertion timeout, display policies, every end
  condition (`-t`, `--until`, `-w`, `--app`, `-- CMD`), signal forwarding and the spec's
  exit codes.
- Mechanism B behind the P0 gate (`docs/p0-results.md`, currently `B_SUPPORTED=0`): a
  `flock` owner marker with a heartbeat, a re-assert every second, orphan recovery, and
  the sleep detector that marks B unreliable when it fails.
- Mechanism C through `awaked`: a kqueue event loop, connections authorized with
  `getpeereid` when accepted, leases with TTL and MODIFY, guards, a non-blocking
  serialized writer, a durable marker, recovery at startup, a watchdog with kickstart and
  a fallback, and `pmset sleepnow` after a revoke with the lid closed.
- The menu bar (objc2): SF Symbols icon states, a 1 s refresh, an App Nap activity, and
  the login item.

### Verified on the build Mac (2026-12-05)
- `cargo test --workspace` (59 tests, including engine tests against a fake platform and clock), `cargo clippy --workspace --all-targets -D warnings`,
  and `cargo tree -p awaked -e normal` lists only libc. `awaked` links only
  CoreFoundation, IOKit and libSystem.
- A: the assertion appears with the right name; it is released at the deadline, on
  SIGTERM (exit 143) and on `kill -9`. `-- CMD` passes through exit codes and 128+signal.
- Agent: `start`, `status` and `stop`; replacement without a gap (sampled every 100 ms,
  the assertion count never reached 0); `kill -9` of the agent releases A; a second agent
  is refused with exit 5.
- B (forced test build): `probe clamshell --set 1/0` returns `KERN_SUCCESS` as uid 501; a
  second B owner gets exit 5; after `kill -9` the watchdog cleared the marker in 8 s;
  after SIGSTOP the hung owner was cleared in 59 s.
- C (debug harness, no root): `HELLO` ordering, range checks, an oversized line, the 2 s
  `HELLO` timeout and the 4-connection limit; grant then `kill -9` of the client clears C
  in under 1 s; a stopped client's lease expires at the TTL with `EVENT revoked`; C→C
  MODIFY keeps `SleepDisabled` set; the deadline revokes and clears; after `awaked` is
  killed with a lease active, the restart recovers; a foreign `SleepDisabled` is refused
  and left alone; the watchdog fallback and `--recover` clear and verify; and with the
  real non-root `pmset` failing, the writer rolls back and keeps the marker until the
  disable is verified.
- Menu bar (debug and release builds): renders and refreshes; SIGTERM (the same path as Quit) releases everything.

### Fixed after an independent code review (all re-verified on the build Mac)
- awaked: EOF with a partial line put the root daemon in a 100% CPU loop; EOF now always drops the client.
- Client: dropped daemon connections leaked (the reader thread held a cloned fd), exhausting the 4 slots and making the watchdog kickstart a live lease; `Conn` now shuts the socket down on drop.
- awaked: if daemon setup failed (bad `/var/run/awake`, bind error), startup recovery never ran; it now runs `sync_disable` when the marker exists.
- B: a failed clear in `release` deleted the marker (bit stuck, no recovery record); the marker is now kept for the watchdog.
- B: `recover_orphans` could act on a new owner's marker after an unlink race; it now checks the inode after locking.
- Watchdog and `--recover`: a failed or timed-out `launchctl print` counted as "not loaded" (writer race); only exit 113 counts now.
- `sleepnow` was missing after startup recovery, `sync_disable`, a pending-grant client vanishing, and C→A replacement with the lid closed.
- awaked: the peer-exit watch is now reference-counted per pid (kqueue keys `EVFILT_PROC` by pid).

### Fixed after a second review (Fable 5.2, GPT 6.2 Astra, Gemini 4 Neon; all high effort)
Every finding was checked against the code before fixing; the debug harness re-ran the
daemon changes on the build Mac (2026-12-06).
- Installer: `sudo awake daemon install` always failed (`/var/run` is root:daemon 0775,
  and the exemption only matched `/private/var/run`); a reinstall also rejected the
  daemon's own socket. It now checks the socket's directory and accepts both spellings.
- Closed-lid release: the client ran `sleepnow` right after `RELEASE` returned, while the
  daemon was still clearing `SleepDisabled`, so the forced sleep was refused and the Mac
  stayed awake after `awake stop` or the deadline. New `RELEASE <lease> sleep`: the daemon
  sleeps after the verified clear. Failed `sleepnow` attempts are retried (3×), and two
  enable-failure paths no longer drop a queued sleep-now.
- awaked: any local user could freeze the event loop with a connect/close flood (and
  wipe the log). The socket is now 0600 owned by the allowed user, accepts are bounded
  per wakeup, `unauthorized` logging is rate-limited, and accept errors pause the
  listener instead of spinning.
- awaked: four idle connections made the watchdog's probe fail and kickstart a healthy
  daemon. Root gets 2 reserved slots, and idle lease-less connections are dropped after 60 s.
- awaked: no single-instance guard (a second instance would unlink the socket and run
  recovery under a live lease). `flock` on `/var/run/awake/awaked.lock`, shared with
  `--watchdog`/`--recover`.
- awaked: a RENEW or MODIFY after the TTL could revive an expired lease; the STATUS
  `pmset -g` child could enter a spawn/kill loop; `err_line` could panic on a multi-byte
  cut; shutdown did not wait for a pending `sleepnow`.
- Installer/uninstaller: a failed watchdog load left the daemon serving grants without a
  watchdog (the watchdog now loads first); `bootout` failures and timeouts were ignored.
- Power telemetry: a failed power-source list (or "Battery Power" without a battery
  entry) read as a valid desktop on AC, bypassing the battery floor and
  `allow_battery=false`. It is now invalid telemetry. A failed IORegistry lookup of
  `SleepDisabled` is now an error, not "cleared".
- Menu bar: toggling an option during a PID-bound session made it indefinite (and
  dropped custom guards); toggles now re-apply the session's own request. "Until
  stopped" with C respects a lower daemon `max_session_hours`.
- B (gated): the watchdog deleted the marker when its clear failed; the heartbeat used a
  clock that counts sleep, so a healthy owner looked hung after a long sleep (ADR-0008);
  status/doctor/watchdog lock contention gave `arm` a spurious "busy".
- Agent: the client trusted a `/tmp` fallback socket without checking the peer's uid; the
  headless idle exit could stop a session whose START was in flight; stopped PID sessions
  leaked a watcher thread and kqueue fd; `-t 1m` through the agent could lose a second
  and fall under C's minimum; accept errors spun.
- CLI: SPEC §6.1 allows a deadline combined with `-w`, `--app` or `--` (required for C
  with a process end); it was refused. `awake doctor`/`status` no longer run B orphan
  recovery (doctor must diagnose, not fix). `awake setup` waits for `bootout` before
  `bootstrap`. The C client waits up to 15 s for a GRANT reply (worst case 12 s).

### Fixed after a third review (GPT 6.2 Sol, Gemini 4 Neon, Fable 5.2; all high effort)
Checked against the code first; daemon changes re-run in the debug harness on the build Mac.
- awaked: an unusable instance-lock file made startup exit before recovery, and the
  watchdog fallback refused too (a regression from the second round); both now run
  unlocked. Reproduced and fixed in the harness.
- awaked: `pmset -g` output without the System-wide section counted as "persisted 0"
  and could remove the marker; it is now unknown.
- awaked: the marker was unlinked before `sleepnow` started (a crash in between lost the
  sleep); grants could start while a `sleepnow` was running; a client that stopped
  reading could grow the write buffer without bound (40 MB reproduced); refused
  connections were logged unthrottled; ECONNABORTED paused the listener.
- Watchdog: probes twice before kickstarting (boot race with recovery).
- Installer: a failed daemon bootout or a failed `--recover` left the watchdog unloaded;
  it is reloaded and the manual fix is printed. Unknown launchctl state counts as loaded.
  The socket is created 0600 directly.
- Client: a reply timeout now drops the connection (no second 15 s wait on RELEASE while
  A is held, no desynchronised replies).
- Engine/agent: due ticks run before queued commands (STATUS traffic could postpone
  deadlines and A renewals); the snapshot is published before START/STOP reply; a lid
  session started from idle ticks within 1 s; `--app` is polled every 2 s; capped
  requests are refused by older agents; `awake start` retries once when an idle agent
  closes without replying; dead stderr no longer ends a foreground session.
- Menu bar: toggles could extend a session (`--max` re-based on now, wall-clock moves).
- Platform: a failed thermal registration is retried instead of cached; status and
  doctor also show the daemon's cooldown; `HELLO` rejects versions above u32.
- B (gated): marker format `v2` for the uptime heartbeat (ADR-0008).

### Changed after review
- The daemon runs `pmset sleepnow` after every involuntary lease end (client crash, stop or timeout), not only after guard and deadline revokes, so H9 can pass (ADR-0007).
