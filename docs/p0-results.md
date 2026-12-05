# P0 results

This file gates mechanism B. `crates/awake/build.rs` compiles B in only if the line
below reads `B_SUPPORTED=1` (SPEC §7.1, §13.5). Test builds can force it with
`AWAKE_FORCE_B=1 cargo build --release`.

B_SUPPORTED=0

## Status (2026-12-05)

| Probe / test | Host | Result |
|---|---|---|
| `probe thermal` | build-mac | pending |
| `probe thermal` | test-macbook | pending |
| `probe power` | build-mac | pending |
| `probe power` | test-macbook | pending |
| `probe lid` (open/closed × AC/battery × display) | test-macbook | pending (human) |
| `probe clamshell --set 1/0` | build-mac | pending |
| `probe sleepdisabled` | build-mac | pending |
| `probe sleepdisabled` | test-macbook | pending |
| H1–H7 (B hardware gate) | test-macbook | pending (human, see `scripts/acceptance-mbp.md`) |

B ships (`B_SUPPORTED=1`) only if H1–H3, H5 and H7 pass. H4 and H6 failures are documented
here and deferred clear moves to v1.1.
