# Changelog

## 1.0.0 (2026-12-05, first build)

Implemented SPEC v1.0 milestones P0–P5 in code. Hardware acceptance (H1–H11 on test-macbook)
and the sudo daemon tests are still pending; they need a human.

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

### Verified on build-mac (2026-12-05)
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

### Fixed after an independent code review (all re-verified on build-mac)
- awaked: EOF with a partial line put the root daemon in a 100% CPU loop; EOF now always drops the client.
- Client: dropped daemon connections leaked (the reader thread held a cloned fd), exhausting the 4 slots and making the watchdog kickstart a live lease; `Conn` now shuts the socket down on drop.
- awaked: if daemon setup failed (bad `/var/run/awake`, bind error), startup recovery never ran; it now runs `sync_disable` when the marker exists.
- B: a failed clear in `release` deleted the marker (bit stuck, no recovery record); the marker is now kept for the watchdog.
- B: `recover_orphans` could act on a new owner's marker after an unlink race; it now checks the inode after locking.
- Watchdog and `--recover`: a failed or timed-out `launchctl print` counted as "not loaded" (writer race); only exit 113 counts now.
- `sleepnow` was missing after startup recovery, `sync_disable`, a pending-grant client vanishing, and C→A replacement with the lid closed.
- awaked: the peer-exit watch is now reference-counted per pid (kqueue keys `EVFILT_PROC` by pid).

### Changed after review
- The daemon runs `pmset sleepnow` after every involuntary lease end (client crash, stop or timeout), not only after guard and deadline revokes, so H9 can pass (ADR-0007).
