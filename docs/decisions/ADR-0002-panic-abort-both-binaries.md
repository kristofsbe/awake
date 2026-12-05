# ADR-0002: `panic = "abort"` for both binaries

**Status:** accepted (2026-12-05)

**Context.** SPEC §4.2 asks for `panic = "abort"` in the release profile for `awaked`.
Cargo cannot set `panic` per package.

**Decision.** The workspace release profile sets `panic = "abort"` for both binaries.

**Consequence.** A panic in `awake` kills the process. The kernel drops A at once, the
watchdog clears B through the `flock` marker, and the daemon releases C when the peer
exits. These are the same paths as a crash, and they are all designed for. Debug and test
builds keep unwinding.
