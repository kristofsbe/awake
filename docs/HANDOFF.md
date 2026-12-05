# Handoff: what is done, what needs you

Built and verified on build-mac on 2026-12-05 (see CHANGELOG.md). Code: https://github.com/kristofsbe/awake (private).

## Needs a human

1. **Daemon tests with sudo (SPEC §13.4 item 5), on build-mac.**
   `scripts/install-daemon.sh`, then `awake -t 2m --lid --no-sleep` and check
   `pmset -g | grep SleepDisabled`. Then go through the list in SPEC §13.4 item 5:
   reinstall over a running daemon, `kill -9 awaked` with an active lease,
   `kill -STOP awaked` (the watchdog kickstarts it within 40 s), `bootout` while the
   marker exists, a manual `sudo pmset -a disablesleep 1` (grants are refused and the
   value is left alone), and a reboot with an active lease. After each test, check both
   the marker and the live and persisted `SleepDisabled`.
   New since the second review: `ls -l /var/run/awake/awaked.sock` should show your user
   as owner and mode `srw-------`; a second `sudo /Library/PrivilegedHelperTools/local.awake.awaked`
   while the daemon runs must exit 1 ("another awaked instance is running").
   The same lifecycle already passed in the debug harness without root (ADR-0006).
   What is new with sudo is the real `pmset` and IORegistry path.
2. **test-macbook hardware acceptance:** follow `scripts/acceptance-mbp.md`. H1–H7 decide
   whether B ships (`B_SUPPORTED=1` in `docs/p0-results.md`).
3. **P4 manual UI pass:** click through every menu item, and check that a session
   survives 1 h with the menu bar hidden behind other apps (App Nap).
4. **Optional:** `awake setup --login` to make the menu bar a login item.

## Known gaps

- **Not exercised on real hardware:** the guard trips (battery, thermal), the
  `pmset sleepnow` after a revoke or a final release with the lid closed (now done by the
  daemon after the verified clear, ADR-0007), and the sleep detector. The logic has unit
  tests. On test-macbook, H9 and an `awake stop` with the lid closed exercise it.
- **Engine tests cover only the A paths** (fake platform and clock). B and C at the
  engine level were verified end to end on build-mac instead (forced B build, daemon debug
  harness).
