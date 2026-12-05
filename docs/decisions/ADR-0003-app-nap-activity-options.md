# ADR-0003: App Nap activity without a second sleep assertion

**Status:** accepted (2026-12-05)

**Context.** SPEC §11 asks the menu bar to hold
`beginActivityWithOptions(NSActivityUserInitiated | NSActivityLatencyCritical)` while a
session is active. `NSActivityUserInitiated` includes `NSActivityIdleSystemSleepDisabled`,
so it creates its own system-sleep assertion. That assertion has no timeout and lives
as long as the process, so a hung menu bar would keep the Mac awake indefinitely. That
breaks the fail-safe rule of SPEC §6.1 (a hung owner loses A within 60 s).

**Decision.** Use `NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical`.
This still exempts the process from App Nap and timer coalescing, but leaves sleep
prevention entirely to mechanism A and its renewable timeout.

**Consequence.** The App Nap check in P4 (a session survives 1 h with the menu bar hidden)
still applies and is still expected to pass.
