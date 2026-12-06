//! `awake probe …`: P0 developer probes that print raw values (SPEC §13.3).

use crate::cli::ProbeCmd;
use awake_core::platform::Platform;
use awake_core::types::Thermal;
use awake_platform::{MacPlatform, exec, iokit, localtime, mac, power};

fn opt_bool(v: Option<bool>) -> String {
    v.map(|b| b.to_string()).unwrap_or_else(|| "missing".into())
}

pub fn run(cmd: ProbeCmd) -> i32 {
    let p = MacPlatform::new();
    match cmd {
        ProbeCmd::Thermal { watch } => {
            let show = || {
                let raw = mac::thermal_raw();
                let t = raw.map(Thermal::from_raw).unwrap_or(Thermal::Unknown);
                println!(
                    "{} thermal raw={} level={t}",
                    localtime::rfc3339_now(),
                    raw.map(|r| r.to_string()).unwrap_or_else(|| "error".into())
                );
                raw
            };
            let mut last = show();
            if watch {
                eprintln!("watching thermal pressure (Ctrl+C to stop)…");
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    let now = mac::thermal_raw();
                    if now != last {
                        last = show();
                    }
                }
            }
            0
        }
        ProbeCmd::Power => match power::raw() {
            Ok(r) => {
                println!("providing_power_source_type = {:?}", r.providing);
                println!("internal_battery            = {}", r.has_battery);
                println!("current_capacity            = {:?}", r.current_capacity);
                println!("max_capacity                = {:?}", r.max_capacity);
                println!("is_charging                 = {:?}", r.is_charging);
                println!("power_source_state          = {:?}", r.power_source_state);
                let i = power::interpret(&r, p.mono_now());
                println!(
                    "interpreted                 = source={} battery_pct={:?} valid={}",
                    i.source.as_str(),
                    i.battery_pct,
                    i.is_valid()
                );
                0
            }
            Err(e) => {
                eprintln!("awake: {e}");
                1
            }
        },
        ProbeCmd::Lid => {
            println!(
                "AppleClamshellState       = {}",
                opt_bool(iokit::root_bool("AppleClamshellState"))
            );
            println!(
                "AppleClamshellCausesSleep = {}",
                opt_bool(iokit::root_bool("AppleClamshellCausesSleep"))
            );
            println!(
                "DesktopMode               = {}",
                opt_bool(iokit::root_bool("DesktopMode"))
            );
            println!(
                "SleepDisabled             = {}",
                opt_bool(iokit::root_bool("SleepDisabled"))
            );
            0
        }
        ProbeCmd::Clamshell { set } => {
            println!(
                "B compiled in (B_SUPPORTED) = {}",
                crate::bowner::compiled_in()
            );
            println!(
                "AppleClamshellCausesSleep   = {} (diagnostic only: not refreshed by selector 12)",
                opt_bool(iokit::root_bool("AppleClamshellCausesSleep"))
            );
            let Some(v) = set else {
                println!(
                    "use `awake probe clamshell --set 1` then `--set 0` to exercise the call path"
                );
                return 0;
            };
            match mac::clamshell_raw(v) {
                Ok(kr) => {
                    println!(
                        "IOConnectCallScalarMethod(selector 12, [{}]) = 0x{:08x}{}",
                        v as u8,
                        kr as u32,
                        if kr == 0 { " (KERN_SUCCESS)" } else { "" }
                    );
                    if v && kr == 0 {
                        println!(
                            "note: the bit stays set until `awake probe clamshell --set 0` (nothing owns it)"
                        );
                    }
                    if kr == 0 { 0 } else { 2 }
                }
                Err(e) => {
                    eprintln!("awake: {e}");
                    2
                }
            }
        }
        ProbeCmd::SleepDisabled => {
            println!(
                "live (IORegistry)    = {}",
                p.sleep_disabled_live()
                    .map(|b| b.to_string())
                    .unwrap_or_else(|e| e.msg)
            );
            match exec::pmset(&["-g"], true) {
                Ok(out) => {
                    let line = out
                        .stdout
                        .lines()
                        .find(|l| l.split_whitespace().next() == Some("SleepDisabled"))
                        .unwrap_or("(no SleepDisabled line)");
                    println!(
                        "persisted (pmset -g) = {:?} → {}",
                        line,
                        awake_core::pmset::parse_sleep_disabled(&out.stdout).as_str()
                    );
                }
                Err(e) => println!("persisted (pmset -g) = error: {e}"),
            }
            0
        }
    }
}
