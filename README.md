# awake

Keep your Mac awake through a download, a build, or a presentation. Pick a time in the menu bar or run a command in Terminal. When the session ends, macOS follows its usual idle sleep settings again. The display can sleep independently.

<img src="docs/images/walkthrough.gif" width="660" alt="Right-click the cup, select 1h, click Keep awake for 1h, then use Stop or let the timer finish. The cup returns to an outline.">

*Walkthrough made from macOS screenshots.* [Menu bar icons](docs/images/menubar.png) · [Idle panel](docs/images/menu.png) · [Active panel](docs/images/menu-active.png)

## Try it

You need an Apple Silicon Mac with macOS 26 or later, Rust stable and Xcode Command Line Tools. You can try the menu bar without installing a login item or a privileged helper.

```sh
git clone https://github.com/kristofsbe/awake.git
cd awake
cargo build --release --locked -p awake
./target/release/awake menubar
```

1. **Right-click** or Control-click the cup. For a long download, choose **1h** and click **Keep awake for 1h**. Enable **Keep display on** only if you want the screen to stay lit, as in the walkthrough.
2. The filled cup means a session is active. Open the panel to see the countdown, add time, or click **Stop**. **Quit** ends the background session and exits the menu bar.
3. For a quick session with no timer, **left-click** the cup. Click again to stop. This uses the current display and lid switches.

To keep the menu bar at login, quit the trial and run the following from the checkout. The script assumes Cargo installs to `~/.cargo/bin`.

```sh
scripts/setup-user.sh --login
```

## From Terminal

The setup script includes the CLI. For the CLI alone, run `cargo install --locked --path crates/awake`.

```sh
awake -- cargo build --release       # keep awake until the build exits
awake -t 45m --display-on            # keep the screen on for a presentation
awake --until 23:30                  # until the next 23:30 local time
awake start -t 2h --app "Final Cut Pro"  # until the app quits or 2 hours pass
awake status                         # check the background session
awake stop                           # end the background session early
```

**Foreground** sessions run in the current terminal. Use Ctrl+C to interrupt one. With `-- COMMAND`, awake returns the command's exit status. If a timer expires first, the command keeps running and can be interrupted by normal sleep.

**Background** sessions share one agent with the menu bar. `awake start` replaces its current session. `awake status` shows that session and system power information. `awake stop` only stops the agent's session. If the menu bar isn't running, `start` launches a headless agent that exits after about ten idle minutes. Wait for it to exit before starting `awake menubar`.

<details>
<summary>Command reference</summary>

Run `awake --help` for syntax and exit codes. You can combine one deadline with one process or command. The first to finish ends the session.

| Command or option | Effect |
| --- | --- |
| `awake [run]` | Start in the foreground. With no end condition the default session lasts until interrupted. |
| `-t`, `--for` / `--until` | Duration such as `90s`, `1h30m` or `2d` (up to 7 days with the lid open), or local `HH:MM` |
| `-w`, `--pid` / `--app` | Watch an existing PID or all processes matching an exact name |
| `--display-off` / `--display-on` | Turn the screen off once from a GUI session, or keep it on |
| `awake display-off` | Turn off the display now without changing the session |
| `--max` / `--min-battery` / `--thermal-cutoff` | Cap duration (minimum 1 minute), set a battery floor (0–95%), or end at `heavy` or `trapping` thermal pressure |
| `-q` / `-V` | Quiet output / show version |
| `awake agent --headless` | Run the agent without the panel |
| `awake setup [--login]` / `awake unsetup` | Install the user watchdog and optionally the login item, or remove both |
| `awake watchdog` / `awake probe` | Experimental lid cleanup and hardware diagnostics. See the [specification](docs/SPEC.md) for probe options. |

</details>

## Optional closed-lid mode

With the default setup, closing a MacBook can still put it to sleep. If a job must continue with the lid closed, the optional root helper `awaked` temporarily **blocks all sleep** system-wide. Use a short deadline and keep the Mac ventilated.

```sh
scripts/install-daemon.sh             # builds both binaries and installs the helper with sudo
awake daemon status
awake --lid --no-sleep -t 1h
```

The panel's **Lid closed: block all sleep** switch uses the same helper. By default the session ends after 12 hours, at 25% battery or under heavy thermal pressure, whichever comes first. Even **∞** has a limit in this mode. The CLI requires `-t` or `--until` and at least one minute. Plain `--lid` is disabled because plugging in or unplugging the charger put the test MacBook to sleep.

When a closed-lid session ends, the helper checks that it cleared `SleepDisabled` before requesting sleep if the lid is still closed and the Mac isn't docked.

## Troubleshooting and removal

If sleep hasn't returned, check `awake status` for other assertions and `awake doctor` for diagnostics. A foreground command or another app may still be keeping the Mac awake. Only use `sudo pmset -a disablesleep 0` for a confirmed stuck helper setting after the session ends. It changes a system-wide setting that another app or administrator may own.

To uninstall, stop foreground sessions and quit the menu bar. Run the following in the checkout, skipping anything you didn't install.

```sh
awake stop
scripts/uninstall-daemon.sh           # also removes the helper's config and logs
awake unsetup                         # keeps user state and logs
cargo uninstall awake
```

## How it works

The default session holds a temporary macOS power assertion. The kernel releases it when the owner exits. If the owner hangs, the assertion expires within 60 seconds. Closed-lid mode adds a renewable lease, a recovery marker and a watchdog because its setting can survive a reboot.

![The foreground CLI and background agent each run a session engine. Both use a macOS assertion. Closed-lid sessions also contact awaked.](docs/diagrams/architecture.svg)

[Design and limits](docs/SPEC.md) · [Implementation decisions](docs/decisions) · [MacBook results](docs/p0-results.md) · [Hardware checklist](docs/hardware-acceptance.md)

## Development

On a Mac, run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`. The portable logic also runs with `cargo test -p awake-core`. Build the CLI without AppKit using `cargo build --release -p awake --no-default-features`.

The hardware notes cover a closed-lid run on battery and recovery after killing the client. Battery cutoff, display-off endurance, external display cases, daemon failure drills and the full menu bar and App Nap checks still need hands-on verification.

[CI](https://github.com/kristofsbe/awake/actions/workflows/ci.yml) · [Changelog](CHANGELOG.md) · [Security](SECURITY.md) · [MIT license](LICENSE)
