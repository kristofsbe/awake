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
- **`pmset sleepnow` after every involuntary lease end, not only guard and deadline
  revokes.** SPEC §8.3 step 5 lists only guard trips and the deadline, but H9 expects
  the Mac to sleep within 10 s after the client is `kill -9`'d with the lid closed, and
  clearing `SleepDisabled` alone does not trigger a re-evaluation. The daemon therefore
  runs `sleepnow` (lid closed, not in desktop mode) for every end except an explicit
  `RELEASE` (which may be part of a C→B replacement) and a daemon shutdown.
- **`RELEASE <lease> sleep`** (a protocol extension) asks the daemon to run `sleepnow`
  after the *verified* clear when the lid is closed. The client sends it for a final
  release (deadline, `awake stop`, Ctrl+C, client-side guard trip) and for a replacement
  that cannot hold the lid (C→A); a C→B replacement sends a plain `RELEASE`. The client
  no longer runs `sleepnow` itself: the clear is asynchronous, and a forced sleep while
  `SleepDisabled` is still 1 is refused, so the client's attempt could be lost.
- **A failed `sleepnow`** (spawn error, non-zero exit, timeout) is retried up to 3 times,
  2 s apart, while the lid stays closed. A queued disable keeps its sleep-now through the
  enable-failure paths.
- **The socket is `0600`, owned by `allowed_uid`** (SPEC §8.2 says 0666 + `getpeereid`).
  Other local users get `EACCES` from `connect()` and never reach the event loop: with
  0666, any local user could flood connect/close, starve the single-threaded loop (no
  guards, TTL or deadline checks) and wipe the 1 MiB-truncated log. `getpeereid` at
  accept stays the authorization check. Without a valid conf, the socket stays root-only.
  The accept loop is also bounded (16 per wakeup), `unauthorized` log lines are
  rate-limited (one per 10 s with a count), and an accept error (EMFILE) pauses the
  listener for 1 s instead of spinning.
- **Connection limits:** 4 for the allowed user plus 2 slots only root can use, so the
  watchdog's probe is never refused (a refusal reads as a hung daemon and triggers
  `kickstart -k`, ending a healthy lease). Connections that hold no lease and send
  nothing for 60 s are dropped.
- **Single instance:** the daemon holds `flock` on `/var/run/awake/awaked.lock` before it
  touches the socket or the marker; a second instance exits 1. `--watchdog` and
  `--recover` take the same lock for their synchronous disable, so there is only ever
  one writer. Only a lock *held by another process* refuses: if the lock file cannot be
  opened at all, the daemon and the synchronous disable run unlocked, because recovery
  must never be blocked.
- **`sleepnow` starts before the marker is unlinked** (after the clear is verified), so a
  daemon crash in between still leaves the marker and the restart sleeps again. While a
  `sleepnow` is running or owed a retry, grants get `ERR recovering`.
- **Persisted `SleepDisabled` = 0 needs the `System-wide power settings:` header** in
  `pmset -g`; output with only the "Currently in use" section is `unknown` (pmset prints
  the two sections independently).
- **Clients that do not read** are dropped once 64 KiB of replies are queued; a client
  being closed is no longer read; `conn_refused` is rate-limited; only resource errors
  (EMFILE, ENFILE, ENOBUFS…) pause the listener (ECONNABORTED and EINTR do not).
- **The watchdog probes twice, 5 s apart, before `kickstart -k`**: at boot both jobs start
  together and the daemon may still be binding its socket or running recovery.
- **A failed `--recover` during install or uninstall** reloads the watchdog (its fallback
  keeps retrying the disable while the daemon is not loaded) and prints the manual fix.
- **A RENEW or MODIFY after the TTL or deadline** (before the 1 s tick noticed) ends the
  lease (`EVENT revoked`) instead of reviving it.
- **The STATUS `pmset -g` child** has its own 5 s timeout measured from its spawn; a
  timeout backs off a full refresh period. A grant invalidates the cached value.
- **The installer** checks the socket's directory (the socket itself is the daemon's),
  accepts `/var/run` under both spellings (it is root:daemon 0775 on stock macOS),
  loads the watchdog before the daemon (and unloads it if the daemon fails to load),
  and stops if a job is still loaded 15 s after `bootout`.
