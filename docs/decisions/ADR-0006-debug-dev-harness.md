# ADR-0006: Debug-only harness for running `awaked` without root

**Status:** accepted (2026-12-05)

**Context.** The daemon is the riskiest component, and `sudo` needs a human (SPEC §13.1).
We still want to exercise its real event loop: auth, HELLO and write deadlines, leases,
MODIFY, expiry, revoke events, recovery and the watchdog fallback.

**Decision.** Builds with `debug_assertions` honour:

| Variable | Effect |
|---|---|
| `AWAKED_DEV_PREFIX=/tmp/x` | prefixes every daemon path and skips the root check |
| `AWAKED_DEV_PMSET=/abs/fake-pmset` | uses this script instead of `/usr/bin/pmset`; the live value comes from `<prefix>/sleepdisabled` |
| `AWAKE_DEV_DAEMON_SOCK=…` | where the client connects |
| `AWAKE_DEBUG_OPEN_MENU=1` | the menu bar opens its menu once at startup (for screenshots) |

Release builds compile all of these out (`strings target/release/awaked | grep AWAKED_DEV`
finds nothing), in line with SPEC §12.1.

**Consequence.** The lease lifecycle was verified end to end on a build Mac without root (see
CHANGELOG). The real `pmset` and IORegistry paths still need the §13.4 item 5 tests with
sudo.
