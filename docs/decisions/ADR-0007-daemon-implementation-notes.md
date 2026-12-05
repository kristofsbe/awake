# ADR-0007: Daemon implementation notes

**Status:** accepted (2026-12-05)

- **`pmset` children are reaped by polling** `waitpid(WNOHANG)` on the 200 ms writer tick,
  not through `EVFILT_PROC`. The effect is the same and non-blocking, the 5 s timeout and
  SIGKILL still apply, and it needs no extra kqueue bookkeeping. Peer PIDs still use
  `EVFILT_PROC NOTE_EXIT` as specified.
- **The persisted `SleepDisabled` value shown in STATUS** comes from a non-blocking
  `pmset -g` child. It is refreshed at most every 30 s, and only while clients are
  asking for STATUS, so an idle daemon spawns no processes. The writer always reads
  persisted values fresh when verifying.
- **`awaked --recover`** is an extra mode. It runs the blocking disable path and refuses
  while the daemon job is loaded (single writer). The installer uses it after bootout,
  and the uninstaller uses it when a marker exists.
- **The installer creates directories in Rust** (mkdir, chown root:wheel, 0755) rather than
  running `/usr/bin/install`, so the exec allow-list stays `pmset`, `launchctl` and
  `codesign`.
- **`/var/run/awake` is recreated by the daemon at every start**, because `/var/run` is
  emptied at boot.
- **The uninstaller also removes `/Library/Logs/awake`**, so uninstalling leaves no files
  (P5).
- **An invalid `awaked.conf` does not stop the daemon.** It keeps running so it can do
  recovery and answer the watchdog, but refuses grants (`ERR internal daemon config invalid`).
