# ADR-0005: CLI and agent choices the spec left open

**Status:** accepted (2026-12-05)

- **A lid deadline beyond the cap is refused (exit 1), not shortened.** `awake --lid -t 20h`
  explains the 12 h cap and `--max`. Silently clamping would contradict "report honestly".
- **A bare number is rejected as a duration** (`-t 90`): caffeinate treats it as seconds
  and Amphetamine as minutes, so it is ambiguous.
- **`-- CMD` cannot be combined with `-t`, `--until`, `-w` or `--app`.** Use `--max` to cap
  a command.
- **The headless agent exits after 10 min without a session**, so `awake start` does not
  leave a process behind for ever. The menu bar agent never exits on its own.
- **A menu bar started by its login item exits 0 when another agent is already running**,
  so `KeepAlive{SuccessfulExit=false}` does not relaunch it in a loop. Started by hand,
  it exits 5 as the spec says.
- **"Until stopped" with C in the menu uses the daemon cap (12 h).** SPEC §11 says both
  "picks 2 h" (in the menu sketch) and "uses the daemon cap (12 h)" (in the text); the
  text wins. The status line says "daemon cap".
- **The agent socket protocol** sends `-t` as `end=deadline deadline_wall=<unix>` plus a
  `desc=` key (for example `for 4h`) so status keeps the original wording. `ERR` replies are
  `ERR <code> <percent-encoded text>`.
