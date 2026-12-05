# Hardware acceptance on test-macbook (SPEC §13.5)

A human has to do these: they involve closing the lid, unplugging the charger and
connecting displays. For each test, keep the `pmset -g log` excerpt:

```sh
pmset -g log | grep -E "Sleep|Wake" | tail -20
```

## 0. Build on test-macbook

```sh
cd awake && git pull           # or: git clone https://github.com/kristofsbe/awake.git
AWAKE_FORCE_B=1 cargo build --release   # B test build: only for H1–H7
./target/release/awake --version        # must say "B enabled"
./target/release/awake setup            # loads the B orphan watchdog (needed for --lid)
./target/release/awake doctor
```

P0 probes to record in `docs/p0-results.md`:

```sh
A=./target/release/awake
$A probe thermal; $A probe power; $A probe sleepdisabled
$A probe lid    # repeat for: lid open/closed × AC/battery × external display yes/no
                # (with the lid closed, run it over ssh, or as: sleep 20; $A probe lid > /tmp/lid.txt)
```

## B gate (H1–H7)

| # | Do this | Pass if |
|---|---|---|
| H1 | No awake running, on battery: close the lid for 2 min, then open it | the log shows `Clamshell Sleep` |
| H2 | `$A run --lid -t 15m`, on battery, close the lid for 10 min | no sleep entry; afterwards `grep unexpected_sleep ~/Library/Logs/awake/awake.log` finds nothing new |
| H3 | During H2, with the lid closed: plug in the charger, then unplug it | still no sleep |
| H4 | During H2, with the lid closed: connect and disconnect an external display (if you have one) | still no sleep (if it sleeps, write that down) |
| H5 | Start `$A run --lid -t 3m` on battery, close the lid, wait for the deadline | the Mac sleeps within 10 s of the deadline |
| H6 | Docked (AC + external display), lid closed: run `$A run --lid -t 2m` and let it end | stays awake (desktop mode) |
| H7 | `$A run --lid -t 1m` with the lid open and let it end; then close the lid | normal clamshell sleep |

**B ships only if H1, H2, H3, H5 and H7 pass.** If they do:

1. Change `B_SUPPORTED=0` to `B_SUPPORTED=1` in `docs/p0-results.md`, and fill in the
   table there.
2. Rebuild normally (`cargo build --release`, no `AWAKE_FORCE_B`). `awake --version`
   should now say "B enabled".

If H4 or H6 fail, write it down there; deferred clear moves to v1.1.

## C (H8–H10): needs the daemon

```sh
cargo build --release                       # normal build
sudo ./target/release/awake daemon install   # asks for your password
./target/release/awake doctor
```

| # | Do this | Pass if |
|---|---|---|
| H8 | `$A -t 30m --lid --no-sleep`, on battery, close the lid for 10 min | stays awake |
| H9 | During H8: `kill -9` the awake client (from another machine: `ssh test-macbook pkill -9 -x awake`) | `pmset -g \| grep SleepDisabled` is gone or 0 within 2 s, and the Mac sleeps within 10 s |
| H10 | `$A -t 30m --lid --no-sleep --min-battery <current% − 1>`, lid closed, on battery | revoked at the threshold (`guard_battery` in `/Library/Logs/awake/awaked.log`), and the Mac sleeps |

## Display (H11)

| # | Do this | Pass if |
|---|---|---|
| H11 | `$A -t 4h --display-off` with the lid open (run it from Terminal in the GUI session) | the display turns off at once; no idle sleep during the period (spot-check the log) |

## If anything goes wrong

```sh
sudo pmset -a disablesleep 0     # always restores normal sleep
$A probe clamshell --set 0       # clears the B bit
$A doctor
```
