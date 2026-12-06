# P0 results

This file gates mechanism B. `crates/awake/build.rs` compiles B in only if the line
below reads `B_SUPPORTED=1` (SPEC §7.1, §13.5). Test builds can force it with
`AWAKE_FORCE_B=1 cargo build --release`.

B_SUPPORTED=0

## Status (2026-12-05)

| Probe / test | Host | Result |
|---|---|---|
| `probe thermal` | build Mac (desktop) | raw=0 nominal at idle; stayed 0 under 10× `yes` for 2 min (no transition on the desktop) |
| `probe thermal` | test MacBook | pass: raw=0 nominal at idle (2026-12-06) |
| `probe power` | build Mac (desktop) | pass: no internal battery ⇒ `source=ac battery_pct=None valid=true` |
| `probe power` | test MacBook | pass: AC ⇒ `source=ac battery_pct=Some(100) valid=true`; battery ⇒ `Battery Power` 100 % discharging |
| `probe lid` (open/closed × AC/battery × display) | test MacBook | pass for the 4 no-display cells (see below); the 4 external-display cells not run (no display available) |
| `probe clamshell --set 1/0` | build Mac (desktop) | pass: `KERN_SUCCESS` (0x0) for both, as an unprivileged user |
| `probe sleepdisabled` | build Mac (desktop) | pass: live=false; `pmset -g` has no SleepDisabled line ⇒ persisted 0 |
| `probe sleepdisabled` | test MacBook | pass: live=false; no SleepDisabled line ⇒ persisted 0 |
| H1–H7 (B hardware gate) | test MacBook | **B does not ship**: H1, H2, H5, H7 pass; H3 fails (charger plug/unplug with the lid closed ⇒ clamshell sleep); H4, H6 not run (no display). Details below |

Other build-Mac observations: `probe lid` shows `AppleClamshellState`/`AppleClamshellCausesSleep` missing and `DesktopMode = false`, as expected on a desktop. B orphan recovery (forced test build): marker cleared 8 s after `kill -9`; hung owner cleared 59 s after SIGSTOP.

B ships (`B_SUPPORTED=1`) only if H1–H3, H5 and H7 pass. H4 and H6 failures are documented
here and deferred clear moves to v1.1.

## Hardware acceptance on the test MacBook (2026-12-06)

Apple Silicon MacBook Pro, macOS 27.2, test build
`AWAKE_FORCE_B=1 cargo build --release` (`awake 1.0.0 (B enabled)`). `awake setup` loaded
`local.awake.watchdog`; `awake doctor`: no problems found.

### `probe lid`

Sampled every 0.5 s by a background loop (a single `sleep 20; probe lid` doesn't work:
the Mac clamshell-sleeps 4–5 s after the lid closes, and `sleep` pauses during sleep).

| Lid | Power | Ext. display | AppleClamshellState | AppleClamshellCausesSleep | DesktopMode | SleepDisabled |
|---|---|---|---|---|---|---|
| open | AC | no | false | false | false | false |
| closed | AC | no | true | true until sleep; false in the DarkWake that followed | false | false |
| open | battery | no | false | **true** | false | false |
| closed | battery | no | true | true | false | false |
| any | any | yes | not run (no external display) | | | |

Lid closed on AC: `Clamshell Sleep` 5 s after closing, then a network DarkWake
(`wifibt … E_RX_IP_PACKET`) 4 s later that lasted until the lid opened. The user saw no
lock screen and thought the Mac hadn't slept: **judge sleep from `pmset -g log`
"Entering Sleep state" entries, not from the user experience or sample gaps.**
Lid closed on battery: `Clamshell Sleep` 4 s after closing, no DarkWake, woke on lid open.

### B gate (H1–H7)

| # | Result | Evidence (`pmset -g log`) |
|---|---|---|
| H1 | **pass** | battery, no awake process, no B marker; lid closed 20:43:58–20:46:51: `20:44:02 Entering Sleep state due to 'Clamshell Sleep' … Using Batt (Charge:100%) 169 secs`, `20:46:51 Wake from Deep Idle … lid` |
| H2 | **inconclusive (run 1)**: held 3 min 33 s, then spoiled by the H3 charger event; clean re-run below | `awake run --lid -t 15m` started 20:47:47 on battery, lid closed 20:49:29: no sleep entry until the charger was plugged in at 20:53:02. awake.log: `unexpected_sleep secs=6` (20:54:05), `unexpected_sleep secs=255` (20:59:06), `b_failed`, `session_end reason=deadline unexpected_sleeps=2` |
| H3 | **fail** | charger plugged in with the lid closed during H2 at 20:53:02 → `20:53:03 Display is turned off` → `20:53:08 Entering Sleep state due to 'Clamshell Sleep' … Using AC (Charge:100%) 3 secs`, although awake was re-asserting B every second. Then `20:53:11 DarkWake … wifibt`, `20:53:56 Maintenance Sleep`, `20:54:04 DarkWake … USB-C_plug` (unplug), `20:54:49 Maintenance Sleep … 257 secs` until the lid opened at 20:59:06. SPEC §15 risk 2; the sleep detector reported it and marked lid mode unreliable as designed |
| H2 | **pass (run 2, clean)** | `awake run --lid -t 11m` started 21:06:19 on battery, lid closed 21:06:45, no power events: no sleep entry until the deadline (10 min 34 s closed). awake.log: `session_end reason=deadline lid=b secs=660 unexpected_sleeps=0`; no new `unexpected_sleep` |
| H5 | **pass** | same session, lid kept closed past the deadline: `21:17:19 b_released` → `21:17:24 Entering Sleep state due to 'Clamshell Sleep' … Using Batt (Charge:100%) 180 secs` (5 s), `21:20:24 Wake … lid` |
| H4 | not run | no external display available |
| H6 | not run | no external display available |
| H7 | **pass** | `awake run --lid -t 1m` with the lid open on battery, `b_released` 21:32:08; lid closed 21:32:51 → `21:32:55 Entering Sleep state due to 'Clamshell Sleep' … Using Batt (Charge:100%) 112 secs`, `21:34:47 Wake … lid`; `AppleClamshellCausesSleep` read `true` again while closed |

**B gate verdict (test MacBook, macOS 27.2): B does not ship; `B_SUPPORTED` stays 0.**
H1, H2, H5 and H7 pass, H3 fails: plugging in or unplugging the charger with the lid
closed makes powerd clamshell-sleep despite B (see the experiment below). B holds only
while the power source doesn't change, which isn't a property users can rely on.

Notes from H2/H3:
- awake reported 2 unexpected sleeps; `pmset -g log` has 3 sleep entries (the 3 s clamshell
  sleep, 8 s and 257 s maintenance sleeps). The detector logged the first one late and
  merged it (`secs=6` at 20:54:05).
- `AppleClamshellCausesSleep` read `false` for the whole session, including the moment
  powerd clamshell-slept, and also read `false` after B was released with the lid open on
  battery (it read `true` before the session). As `probe clamshell` says, it is not
  refreshed by selector 12; it can't confirm the bit either way.

### H3 mitigation experiment: B + `PreventSystemSleep` (`caffeinate -s`)

Idea: hold a `PreventSystemSleep` assertion (honored by powerd only on AC) next to B.
`awake run --lid -t 10m` + `caffeinate -s -t 660`, started 21:21:02 on battery (system-wide
`PreventSystemSleep` count 0 on battery, as expected); lid closed 21:21:45.

- Charger plugged in 21:23:38 → `21:23:39 Entering DarkWake state due to 'Clamshell Sleep' … Using AC`:
  powerd still made the clamshell decision, but the assertion turned it into DarkWake
  (display off, CPU running; no gap in the 0.5 s samples). **Plug-in survived.**
- Charger unplugged 21:25:28 → `21:25:28 Entering Sleep state due to 'Clamshell Sleep' … Using Batt 148 secs`,
  in the same second. **Unplug failed.** awake.log: `unexpected_sleep secs=145`, `b_failed`.

Conclusion: on a power-source change powerd re-evaluates clamshell sleep and ignores the
selector-12 bit; the 1 s re-assert doesn't undo it (run 1 slept 6 s after the plug-in,
after ~5 re-asserts). `PreventSystemSleep` only defers it while on AC. Not a fix for H3.

### C (H8–H10): normal build (`awake 1.0.0 (B not validated)`), `sudo awake daemon install`

Install: `awaked installed (allowed_uid = 501) and loaded`; doctor: awaked reachable, both
jobs loaded, SleepDisabled 0 (persisted 0). Socket `/var/run/awake/awaked.sock` is `srw-------`, owned by the allowed user.
Cosmetic: the install's first status line printed `sleep_disabled_persisted=?` (`daemon status` right after: 0).

| # | Result | Evidence |
|---|---|---|
| H8 | **pass** | `awake -t 30m --lid --no-sleep` 21:37:54 on battery: `lease_granted`, `pmset -a disablesleep 1`, live SleepDisabled=Yes, persisted 1, `c-active` marker. Lid closed 21:38:25–21:48:55 (10 min 30 s) with no sleep entry in `pmset -g log` |
| H9 | **pass** | `pkill -9 -x awake` (timed from lid close) at 21:48:55.682, client exit 137. 0.5 s samples: 21:48:55.275 `sd_live=Yes sd_pmset=1` → 21:48:55.871 `sd_live=No sd_pmset=0` (**≤ 0.2 s**). awaked.log: `lease_holder_gone reason=eof`, `lease_end reason=client_eof`, `disablesleep 0`, `lid closed after revoke: pmset sleepnow`, `disable_done`; marker removed. `21:49:01 Entering Sleep state due to 'Software Sleep pid=16181'` (the daemon's sleepnow) = **5.3 s** after the kill |
