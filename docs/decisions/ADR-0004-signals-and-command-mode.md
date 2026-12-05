# ADR-0004: Signal handling details

**Status:** accepted (2026-12-05)

1. **Inherited `SIG_IGN` is respected.** A non-interactive shell starts `awake &` with
   SIGINT ignored, and `nohup` ignores SIGHUP. awake blocks the handled signals and
   reads them with `sigwait`, but it does not reset ignored dispositions, so those
   conventions keep working.
2. **SIGINT forwarding in `-- CMD` mode.** When awake is in the terminal's foreground
   process group, a Ctrl+C typed at the terminal has already reached the child, and
   forwarding it would deliver it twice. awake skips forwarding SIGINT in that case.
   SIGTERM and SIGHUP are always forwarded.
3. **The child starts with a clean signal mask.** awake blocks SIGINT, SIGTERM and SIGHUP
   in every thread, so the child unblocks them in `pre_exec`. Without this, the child
   could not be interrupted.
4. **All awake messages go to stderr**, so the child's stdout and pipelines stay clean.
