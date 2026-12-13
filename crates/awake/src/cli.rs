//! Hand-written argument parsing (no `clap`, SPEC §4.3).

use awake_core::platform::{Platform, unix_secs};
use awake_core::session::{DisplayPolicy, EndRequest, LidMode, Request};
use awake_core::time::{parse_duration, parse_hhmm};
use awake_core::types::Thermal;
use awake_core::{Error, Result};
use std::ffi::OsString;

pub const USAGE: &str = "\
awake — keep this Mac awake, safely

USAGE
  awake [run] [END] [DISPLAY] [LID] [GUARDS] [-q] [-- CMD ARGS...]
  awake start [END] [DISPLAY] [LID] [GUARDS] [-q]   hand the session to the background agent
  awake stop                                        end the agent's session
  awake status                                      session + real system state
  awake display-off                                 turn the display off now (no session change)
  awake menubar                                     agent with menu bar UI
  awake agent --headless                            agent without UI
  awake watchdog                                    one-shot B orphan cleanup (LaunchAgent)
  awake setup [--login] | awake unsetup             install/remove the user LaunchAgents
  awake doctor                                      diagnostics + suggested fix commands
  sudo ./target/release/awake daemon install [--uid N] | uninstall | status
  awake probe clamshell [--set 0|1] | thermal [--watch] | power | lid | sleepdisabled

END       -t, --for DURATION     90s | 45m | 4h | 1h30m | 2d   (max 7d without --lid)
          --until HH:MM          next occurrence, local time
          -w, --pid PID          while PID runs
          --app NAME             while an app/process named NAME runs
          (none)                 indefinite (capped at 12h with --lid)
          one of -t/--until may be combined with one of -w/--app/--: whichever ends first
DISPLAY   --display-off | --display-on       default: display may sleep
LID       --lid                  experimental lid mode (disabled in standard builds)
          --lid --no-sleep       block all sleep via awaked (mechanism C; needs -t/--until)
GUARDS    --min-battery PCT   --thermal-cutoff heavy|trapping   --max DURATION
OTHER     -q, --quiet   -h, --help   -V, --version

EXIT CODES
  0 ok · 1 usage/invalid target · 2 mechanism unavailable · 3 guard tripped or cooldown
  4 daemon unreachable · 5 busy · 129/130/143 SIGHUP/SIGINT/SIGTERM
  with -- CMD: the command's exit code (or 128+signal)
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndArg {
    None,
    For(u64),
    Until(u8, u8, String),
    Pid(i32),
    App(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunArgs {
    pub end: EndArg,
    /// `-t`/`--until` given together with `-w`/`--app`/`--` (whichever comes first).
    pub deadline: Option<EndArg>,
    pub display: DisplayPolicy,
    pub lid: bool,
    pub no_sleep: bool,
    pub min_battery: Option<u8>,
    pub thermal_cutoff: Option<Thermal>,
    pub max_secs: Option<u64>,
    pub quiet: bool,
    pub command: Vec<OsString>,
}

impl Default for RunArgs {
    fn default() -> Self {
        RunArgs {
            end: EndArg::None,
            deadline: None,
            display: DisplayPolicy::MaySleep,
            lid: false,
            no_sleep: false,
            min_battery: None,
            thermal_cutoff: None,
            max_secs: None,
            quiet: false,
            command: vec![],
        }
    }
}

impl RunArgs {
    pub fn lid_mode(&self) -> LidMode {
        match (self.lid, self.no_sleep) {
            (true, true) => LidMode::NoSleep,
            (true, false) => LidMode::Clamshell,
            _ => LidMode::Off,
        }
    }

    /// Resolves `--until` against the local clock and produces a [`Request`].
    pub fn to_request(&self, p: &dyn Platform) -> Result<Request> {
        let resolve = |e: &EndArg| -> Result<EndRequest> {
            Ok(match e {
                EndArg::None if !self.command.is_empty() => {
                    EndRequest::Command(self.command.clone())
                }
                EndArg::None => EndRequest::Indefinite,
                EndArg::For(s) => EndRequest::For(*s),
                EndArg::Until(h, m, text) => {
                    let now = p.wall_now();
                    let t = p.resolve_local_hm(*h, *m, now)?;
                    EndRequest::Until {
                        wall_unix: unix_secs(t),
                        desc: format!("until {text}"),
                    }
                }
                EndArg::Pid(pid) => EndRequest::Pid(*pid),
                EndArg::App(a) => EndRequest::App(a.clone()),
            })
        };
        let (end, deadline) = match (&self.end, self.command.is_empty()) {
            (EndArg::Pid(_) | EndArg::App(_), false) => {
                return Err(Error::usage("-- CMD cannot be combined with -w/--app"));
            }
            // `-t 1h -- cmd`: the command decides, the deadline caps it (SPEC §6.1).
            (EndArg::For(_) | EndArg::Until(..), false) => (
                EndRequest::Command(self.command.clone()),
                Some(resolve(&self.end)?),
            ),
            (e, _) => (
                resolve(e)?,
                self.deadline.as_ref().map(&resolve).transpose()?,
            ),
        };
        Ok(Request {
            end,
            deadline,
            display: self.display,
            lid: self.lid_mode(),
            min_battery: self.min_battery,
            thermal_cutoff: self.thermal_cutoff,
            max_secs: self.max_secs,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DaemonCmd {
    Install { uid: Option<u32> },
    Uninstall,
    Status,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeCmd {
    Clamshell { set: Option<bool> },
    Thermal { watch: bool },
    Power,
    Lid,
    SleepDisabled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Run(RunArgs),
    Start(RunArgs),
    Stop,
    Status,
    DisplayOff,
    Menubar,
    Agent { headless: bool },
    Watchdog,
    Setup { login: bool },
    Unsetup,
    Doctor,
    Daemon(DaemonCmd),
    Probe(ProbeCmd),
    Help,
    Version,
}

fn str_arg(a: &OsString) -> Result<&str> {
    a.to_str()
        .ok_or_else(|| Error::usage(format!("argument is not valid UTF-8: {a:?}")))
}

fn parse_run_args(args: &[OsString], allow_command: bool) -> Result<RunArgs> {
    let mut r = RunArgs::default();
    let mut i = 0;
    let mut display_set = false;
    // At most one deadline (-t/--until) and one process end (-w/--app); given both,
    // the process end is `end` and the deadline caps it.
    let set_end = |r: &mut RunArgs, e: EndArg| -> Result<()> {
        let is_deadline = |e: &EndArg| matches!(e, EndArg::For(_) | EndArg::Until(..));
        let have_deadline = is_deadline(&r.end) || r.deadline.is_some();
        let have_proc = matches!(r.end, EndArg::Pid(_) | EndArg::App(_));
        if is_deadline(&e) {
            if have_deadline {
                return Err(Error::usage("only one of -t/--for, --until may be given"));
            }
            if have_proc {
                r.deadline = Some(e)
            } else {
                r.end = e
            }
        } else {
            if have_proc {
                return Err(Error::usage("only one of -w/--pid, --app may be given"));
            }
            if is_deadline(&r.end) {
                r.deadline = Some(std::mem::replace(&mut r.end, e));
            } else {
                r.end = e;
            }
        }
        Ok(())
    };
    while i < args.len() {
        let raw = str_arg(&args[i]);
        // After `--` everything is the command (may be non-UTF-8).
        if args[i] == "--" {
            if !allow_command {
                return Err(Error::usage(
                    "`awake start -- CMD` is not supported: commands run in the foreground only",
                ));
            }
            r.command = args[i + 1..].to_vec();
            if r.command.is_empty() {
                return Err(Error::usage("-- needs a command"));
            }
            break;
        }
        let raw = raw?;
        let (flag, inline) = match raw.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (raw, None),
        };
        let mut value = |name: &str| -> Result<String> {
            if let Some(v) = &inline {
                return Ok(v.clone());
            }
            i += 1;
            args.get(i)
                .map(|a| str_arg(a).map(str::to_string))
                .transpose()?
                .ok_or_else(|| Error::usage(format!("{name} needs a value")))
        };
        match flag {
            "-t" | "--for" => {
                let v = value(flag)?;
                set_end(&mut r, EndArg::For(parse_duration(&v)?))?;
            }
            "--until" => {
                let v = value(flag)?;
                let (h, m) = parse_hhmm(&v)?;
                set_end(&mut r, EndArg::Until(h, m, format!("{h:02}:{m:02}")))?;
            }
            "-w" | "--pid" => {
                let v = value(flag)?;
                let pid: i32 = v
                    .parse()
                    .map_err(|_| Error::usage(format!("invalid PID '{v}'")))?;
                if pid <= 0 {
                    return Err(Error::usage(format!("invalid PID '{v}'")));
                }
                set_end(&mut r, EndArg::Pid(pid))?;
            }
            "--app" => {
                let v = value(flag)?;
                if v.is_empty() {
                    return Err(Error::usage("--app needs a name"));
                }
                set_end(&mut r, EndArg::App(v))?;
            }
            "--display-off" | "--display-on" => {
                if display_set {
                    return Err(Error::usage(
                        "only one of --display-off, --display-on may be given",
                    ));
                }
                display_set = true;
                r.display = if flag == "--display-off" {
                    DisplayPolicy::OffNow
                } else {
                    DisplayPolicy::KeepOn
                };
            }
            "--lid" => r.lid = true,
            "--no-sleep" => r.no_sleep = true,
            "--min-battery" => {
                let v = value(flag)?;
                let v = v.trim_end_matches('%');
                let p: u8 = v
                    .parse()
                    .map_err(|_| Error::usage(format!("invalid --min-battery '{v}'")))?;
                r.min_battery = Some(p);
            }
            "--thermal-cutoff" => {
                let v = value(flag)?;
                r.thermal_cutoff = Some(match v.as_str() {
                    "heavy" => Thermal::Heavy,
                    "trapping" => Thermal::Trapping,
                    _ => return Err(Error::usage("--thermal-cutoff must be heavy or trapping")),
                });
            }
            "--max" => {
                let v = value(flag)?;
                r.max_secs = Some(parse_duration(&v)?);
            }
            "-q" | "--quiet" => r.quiet = true,
            other => {
                return Err(Error::usage(format!(
                    "unknown option '{other}' (see awake --help)"
                )));
            }
        }
        i += 1;
    }
    if r.no_sleep && !r.lid {
        return Err(Error::usage(
            "--no-sleep only makes sense with --lid (use: awake --lid --no-sleep -t 2h)",
        ));
    }
    if r.display == DisplayPolicy::OffNow && r.lid {
        // Allowed and sensible: the display goes off, the lid logic is independent.
    }
    Ok(r)
}

pub fn parse(args: &[OsString]) -> Result<Command> {
    let Some(first) = args.first() else {
        return Ok(Command::Run(RunArgs::default()));
    };
    let first_s = first.to_str().unwrap_or("");
    let rest = &args[1..];
    let no_more = |cmd: Command| -> Result<Command> {
        if let Some(a) = rest.first() {
            return Err(Error::usage(format!(
                "unexpected argument '{}'",
                a.to_string_lossy()
            )));
        }
        Ok(cmd)
    };
    match first_s {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "-V" | "--version" | "version" => Ok(Command::Version),
        "run" => Ok(Command::Run(parse_run_args(rest, true)?)),
        "start" => Ok(Command::Start(parse_run_args(rest, false)?)),
        "stop" => no_more(Command::Stop),
        "status" => no_more(Command::Status),
        "display-off" => no_more(Command::DisplayOff),
        "menubar" => no_more(Command::Menubar),
        "agent" => {
            let headless = rest.iter().any(|a| a == "--headless");
            if rest.iter().any(|a| a != "--headless") {
                return Err(Error::usage("usage: awake agent --headless"));
            }
            if !headless {
                return Err(Error::usage(
                    "usage: awake agent --headless (or awake menubar for the UI)",
                ));
            }
            Ok(Command::Agent { headless })
        }
        "watchdog" => no_more(Command::Watchdog),
        "setup" => match rest
            .iter()
            .map(|a| a.to_str().unwrap_or(""))
            .collect::<Vec<_>>()
            .as_slice()
        {
            [] => Ok(Command::Setup { login: false }),
            ["--login"] => Ok(Command::Setup { login: true }),
            _ => Err(Error::usage("usage: awake setup [--login]")),
        },
        "unsetup" => no_more(Command::Unsetup),
        "doctor" => no_more(Command::Doctor),
        "daemon" => {
            let r: Vec<&str> = rest.iter().map(|a| a.to_str().unwrap_or("")).collect();
            match r.as_slice() {
                ["install"] => Ok(Command::Daemon(DaemonCmd::Install { uid: None })),
                ["install", "--uid", n] => {
                    let uid: u32 = n
                        .parse()
                        .map_err(|_| Error::usage(format!("invalid uid '{n}'")))?;
                    Ok(Command::Daemon(DaemonCmd::Install { uid: Some(uid) }))
                }
                ["uninstall"] => Ok(Command::Daemon(DaemonCmd::Uninstall)),
                ["status"] => Ok(Command::Daemon(DaemonCmd::Status)),
                _ => Err(Error::usage(
                    "usage: sudo ./target/release/awake daemon install [--uid N] | uninstall | status",
                )),
            }
        }
        "probe" => {
            let r: Vec<&str> = rest.iter().map(|a| a.to_str().unwrap_or("")).collect();
            Ok(Command::Probe(match r.as_slice() {
                ["clamshell"] => ProbeCmd::Clamshell { set: None },
                ["clamshell", "--set", "1"] => ProbeCmd::Clamshell { set: Some(true) },
                ["clamshell", "--set", "0"] => ProbeCmd::Clamshell { set: Some(false) },
                ["thermal"] => ProbeCmd::Thermal { watch: false },
                ["thermal", "--watch"] => ProbeCmd::Thermal { watch: true },
                ["power"] => ProbeCmd::Power,
                ["lid"] => ProbeCmd::Lid,
                ["sleepdisabled"] => ProbeCmd::SleepDisabled,
                _ => {
                    return Err(Error::usage(
                        "usage: awake probe clamshell [--set 0|1] | thermal [--watch] | power | lid | sleepdisabled",
                    ));
                }
            }))
        }
        _ => Ok(Command::Run(parse_run_args(args, true)?)),
    }
}

/// `awake: keeping awake for 4h · display may sleep · ends 01:12 [lid: B]`
pub fn start_line(
    end_desc: &str,
    display: DisplayPolicy,
    lid: LidMode,
    end_wall: Option<u64>,
    hm: impl Fn(u64) -> String,
) -> String {
    let mut s = format!("awake: keeping awake {end_desc} · {}", display.describe());
    if let Some(w) = end_wall
        && !end_desc.starts_with("until")
    {
        s.push_str(&format!(" · ends {}", hm(w)));
    }
    match lid {
        LidMode::Clamshell => s.push_str(" [lid: B]"),
        LidMode::NoSleep => s.push_str(" [lid: C]"),
        LidMode::Off => {}
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Command> {
        let v: Vec<OsString> = s.split_whitespace().map(OsString::from).collect();
        parse(&v)
    }

    #[test]
    fn run_forms() {
        assert_eq!(p("").unwrap(), Command::Run(RunArgs::default()));
        let Command::Run(r) = p("-t 4h --display-off").unwrap() else {
            panic!()
        };
        assert_eq!(r.end, EndArg::For(14_400));
        assert_eq!(r.display, DisplayPolicy::OffNow);
        let Command::Run(r) = p("run --for=1h30m --lid --no-sleep --min-battery 30%").unwrap()
        else {
            panic!()
        };
        assert_eq!(r.end, EndArg::For(5400));
        assert_eq!(r.lid_mode(), LidMode::NoSleep);
        assert_eq!(r.min_battery, Some(30));
        let Command::Run(r) = p("-q -- make -j8").unwrap() else {
            panic!()
        };
        assert_eq!(
            r.command,
            vec![OsString::from("make"), OsString::from("-j8")]
        );
        assert!(r.quiet);
        // A deadline plus a process end (SPEC §6.1): either order.
        let Command::Run(r) = p("--until 7:05 --app Safari").unwrap() else {
            panic!()
        };
        assert_eq!(r.end, EndArg::App("Safari".into()));
        assert_eq!(r.deadline, Some(EndArg::Until(7, 5, "07:05".into())));
        let Command::Run(r) = p("-w 42 -t 3h --lid --no-sleep").unwrap() else {
            panic!()
        };
        assert_eq!(r.end, EndArg::Pid(42));
        assert_eq!(r.deadline, Some(EndArg::For(10_800)));
        let Command::Run(r) = p("-t 1h -- make").unwrap() else {
            panic!()
        };
        assert_eq!(r.end, EndArg::For(3600));
        let Command::Run(r) = p("--until 7:05").unwrap() else {
            panic!()
        };
        assert_eq!(r.end, EndArg::Until(7, 5, "07:05".into()));
        let Command::Run(r) = p("--app Safari --display-on").unwrap() else {
            panic!()
        };
        assert_eq!(r.end, EndArg::App("Safari".into()));
        assert_eq!(r.display, DisplayPolicy::KeepOn);
    }

    #[test]
    fn errors() {
        for bad in [
            "-t",
            "-t 0m",
            "-t 4h --until 23:00",
            "--no-sleep",
            "--display-on --display-off",
            "-w abc",
            "-w 0",
            "--thermal-cutoff moderate",
            "start -- ls",
            "--bogus",
            "-w 5 --app X",
            "-t 1h -t 2h",
            "--app X -w 5",
            "stop now",
            "daemon",
            "probe clamshell --set 2",
            "agent",
        ] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn subcommands() {
        assert_eq!(p("status").unwrap(), Command::Status);
        assert_eq!(p("setup --login").unwrap(), Command::Setup { login: true });
        assert_eq!(
            p("daemon install --uid 501").unwrap(),
            Command::Daemon(DaemonCmd::Install { uid: Some(501) })
        );
        assert_eq!(
            p("probe clamshell --set 1").unwrap(),
            Command::Probe(ProbeCmd::Clamshell { set: Some(true) })
        );
        assert_eq!(
            p("agent --headless").unwrap(),
            Command::Agent { headless: true }
        );
        let Command::Start(r) = p("start -t 2h --lid").unwrap() else {
            panic!()
        };
        assert_eq!(r.lid_mode(), LidMode::Clamshell);
    }

    #[test]
    fn start_line_format() {
        let l = start_line(
            "for 4h",
            DisplayPolicy::MaySleep,
            LidMode::Clamshell,
            Some(0),
            |_| "01:12".into(),
        );
        assert_eq!(
            l,
            "awake: keeping awake for 4h · display may sleep · ends 01:12 [lid: B]"
        );
        let l = start_line(
            "until 23:30",
            DisplayPolicy::OffNow,
            LidMode::Off,
            Some(0),
            |_| "23:30".into(),
        );
        assert_eq!(l, "awake: keeping awake until 23:30 · display off");
    }
}
