# ADR-0005: CLI and agent choices the spec left open

**Status:** accepted (2026-12-05)

- **A lid deadline beyond the cap is refused (exit 1), not shortened.** `awake --lid -t 20h`
  explains the 12 h cap and `--max`. Silently clamping would contradict "report honestly".
- **A bare number is rejected as a duration** (`-t 90`): caffeinate treats it as seconds
  and Amphetamine as minutes, so it is ambiguous.
- **One deadline (`-t` or `--until`) may be combined with one process end (`-w`,
  `--app` or `--`)**; whichever comes first ends the session (SPEC §6.1). This is how
  `--lid --no-sleep` watches a process: `awake --lid --no-sleep -t 3h -w 4242`. `-w` and
  `--app` together, or either with `--`, are refused.
- **The headless agent exits after 10 min without a session**, so `awake start` does not
  leave a process behind for ever. The menu bar agent never exits on its own.
- **A menu bar started by its login item exits 0 when another agent is already running**,
  so `KeepAlive{SuccessfulExit=false}` does not relaunch it in a loop. Started by hand,
  it exits 5 as the spec says.
- **"Until stopped" with C in the menu uses the daemon cap (12 h, or the daemon's
  `max_session_hours` if lower).** SPEC §11 says both "picks 2 h" (in the menu sketch)
  and "uses the daemon cap (12 h)" (in the text); the text wins. The status line says
  "daemon cap".
- **Menu toggles re-apply the active session's own request**: the end condition (PID,
  app) and any custom guards from `awake start` are kept; every deadline and cap becomes
  the time left on the monotonic clock at the moment of the click (rounded down), so a
  toggle never extends a session. In the last minute of a C session a toggle is refused
  (C sessions last at least 1 min) rather than extending it.
- **The agent socket protocol** sends `-t` as `end=deadline deadline_wall=<unix>` plus a
  `desc=` key (for example `for 4h`) so status keeps the original wording, and `secs=`
  with the exact length (re-deriving it from whole wall seconds could drop `-t 1m` under
  C's 1 min minimum). A combined deadline travels as `cap_secs=`/`cap_wall=`/`cap_desc=`
  with `end=pid_capped` or `end=app_capped`, so an older agent refuses it ("bad START")
  instead of dropping the deadline. If the agent closes the connection without a reply
  (a headless agent exiting idle), `awake start` starts a new one and sends again once.
- **The headless agent never idles out while a request is in flight** (a C grant can
  take seconds); requests and the idle-exit check share a lock. `ERR` replies are
  `ERR <code> <percent-encoded text>`.
