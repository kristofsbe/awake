# ADR-0008: The B heartbeat uses the uptime clock

**Status:** accepted (2026-12-06)

**Context.** SPEC §7.1 writes `heartbeat=<mono>` and treats a held lock with
`mono_now − heartbeat > 60 s` as a hung owner. `MonoNs` is `CLOCK_MONOTONIC_RAW`, which
keeps counting during system sleep. After any sleep longer than 60 s (a thermal
emergency sleep, a manual sleep) the owner has had no chance to beat, so the watchdog's
first run after wake could see a "hung" owner and clear the clamshell bit. With the lid
closed, that puts the Mac straight back to sleep, although the owner is healthy.

**Decision.** The `heartbeat` field holds `CLOCK_UPTIME_RAW` nanoseconds (which stop
during sleep), written by the owner and compared by `recover_orphans` against
`Platform::uptime_now()`. `started` stays on the monotonic clock. The marker version is
bumped to `v2`, so a v1 marker (monotonic heartbeat) never parses as v2 and its age is
never misread; an unparseable marker is handled as SPEC §7.1 says (lock free: unlink
only; lock held: nothing). The boot UUID check still guards against comparing values
from another boot.

**Consequence.** "Hung" now means 60 s of awake time without a heartbeat. A stopped or
hung owner is still cleared within about 70 s of awake time.

Also for B (gated off until P0 passes): `arm` retries a busy lock for about 500 ms,
because status, doctor and the watchdog take the lock for a few milliseconds when there
is no owner. The watchdog keeps the marker when its clear fails, so the next run retries.
