//! Parsers for `pmset -g` and `pmset -g assertions` output (SPEC §8.3: token parsing,
//! because pmset separates names and values with tabs).

use crate::types::Tri;

/// `SleepDisabled` as persisted in PowerManagement preferences, from `pmset -g`.
///
/// - a line whose tokens are exactly `["SleepDisabled", "1"]` ⇒ `Yes`
/// - `["SleepDisabled", "0"]`, or no such line under a `System-wide power settings:`
///   header ⇒ `No`
/// - a malformed `SleepDisabled` line, or output without that header (pmset prints the
///   "Currently in use" section independently, so its presence proves nothing) ⇒ `Unknown`
pub fn parse_sleep_disabled(output: &str) -> Tri {
    let recognised = output
        .lines()
        .any(|l| l.trim().starts_with("System-wide power settings"));
    let mut found = None;
    for line in output.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.first() != Some(&"SleepDisabled") {
            continue;
        }
        let v = match toks.as_slice() {
            ["SleepDisabled", "1"] => Tri::Yes,
            ["SleepDisabled", "0"] => Tri::No,
            _ => Tri::Unknown,
        };
        // Conflicting lines are a parse failure.
        match found {
            None => found = Some(v),
            Some(prev) if prev == v => {}
            Some(_) => return Tri::Unknown,
        }
    }
    match found {
        Some(v) => v,
        None if recognised => Tri::No,
        None => Tri::Unknown,
    }
}

/// System-wide assertion counters from `pmset -g assertions` (`name -> value`).
pub fn parse_assertion_summary(output: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let mut in_summary = false;
    for line in output.lines() {
        let t = line.trim();
        if t.starts_with("Assertion status system-wide") {
            in_summary = true;
            continue;
        }
        if in_summary {
            let toks: Vec<&str> = t.split_whitespace().collect();
            match toks.as_slice() {
                [name, val] => match val.parse::<u32>() {
                    Ok(v) => out.push((name.to_string(), v)),
                    Err(_) => break,
                },
                _ => break,
            }
        }
    }
    out
}

/// Lines describing assertions whose name starts with `prefix` (e.g. `"awake:`).
pub fn assertions_named(output: &str, prefix: &str) -> Vec<String> {
    output
        .lines()
        .filter(|l| l.contains(&format!("named: \"{prefix}")))
        .map(|l| l.trim().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: &str = "System-wide power settings:\n SleepDisabled\t\t1\nCurrently in use:\n standby              1\n sleep                0 (sleep prevented by powerd)\n";
    const OFF: &str =
        "System-wide power settings:\n SleepDisabled\t\t0\nCurrently in use:\n sleep 1\n";
    const MISSING: &str = "System-wide power settings:\nCurrently in use:\n standby              1\n sleep                1\n";

    #[test]
    fn sleep_disabled_tokens() {
        assert_eq!(parse_sleep_disabled(ON), Tri::Yes);
        assert_eq!(parse_sleep_disabled(OFF), Tri::No);
        assert_eq!(parse_sleep_disabled(MISSING), Tri::No);
        assert_eq!(parse_sleep_disabled(""), Tri::Unknown);
        assert_eq!(parse_sleep_disabled("garbage\nmore garbage"), Tri::Unknown);
        assert_eq!(
            parse_sleep_disabled("Currently in use:\n SleepDisabled yes\n"),
            Tri::Unknown
        );
        assert_eq!(
            parse_sleep_disabled("Currently in use:\n SleepDisabled\t1\n SleepDisabled\t0\n"),
            Tri::Unknown
        );
        assert_eq!(
            parse_sleep_disabled("System-wide power settings:\n SleepDisabledX\t1\n"),
            Tri::No
        );
        // Without the System-wide section the persisted value is unknown, not cleared.
        assert_eq!(
            parse_sleep_disabled("Currently in use:\n sleep 1\n"),
            Tri::Unknown
        );
    }

    #[test]
    fn assertion_summary() {
        let out = "2026-12-05 22:00:00 +0100 \nAssertion status system-wide:\n   BackgroundTask                 0\n   PreventUserIdleSystemSleep     1\n   PreventUserIdleDisplaySleep    0\nListed by owning process:\n   pid 123(awake): [0x0001] 00:00:05 PreventUserIdleSystemSleep named: \"awake: for 4h\" \n";
        let s = parse_assertion_summary(out);
        assert!(s.contains(&("PreventUserIdleSystemSleep".to_string(), 1)));
        assert_eq!(s.len(), 3);
        assert_eq!(assertions_named(out, "awake:").len(), 1);
    }
}
