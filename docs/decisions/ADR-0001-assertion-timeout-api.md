# ADR-0001: Assertion timeouts via properties, not `IOPMAssertionSetTimeout`

**Status:** accepted (2026-12-05)

**Context.** SPEC §5.1 names `IOPMAssertionSetTimeout(id, secs)`. The public IOKit SDK
(Xcode 27.2) has no such function.

**Decision.** Assertions are created with `IOPMAssertionCreateWithProperties` using
`AssertType`, `AssertName`, `AssertLevel = 255`, `TimeoutSeconds = 60` and
`TimeoutAction = TimeoutActionRelease`. They are renewed every 20 s with
`IOPMAssertionSetProperty(id, "TimeoutSeconds", 60)`, which IOPMLib.h documents as
resetting the timer. If a renewal fails (powerd already released the assertion), the
engine creates a new one.

**Consequence.** Same behaviour as the spec: a hung or stopped owner loses A within 60 s.
