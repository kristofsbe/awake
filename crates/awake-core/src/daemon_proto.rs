//! The `awaked.sock` protocol (SPEC §8.2): line-based ASCII, `\n`-terminated, at most
//! 256 bytes per line.

pub const MAX_LINE: usize = 256;
pub const PROTO_VERSION: u32 = 1;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ErrCode {
    Unauthorized,
    Busy,
    Recovering,
    ForeignSleepDisabled,
    GuardBattery,
    GuardThermal,
    GuardTelemetry,
    Cooldown,
    NotAllowedOnBattery,
    BadRequest,
    Expired,
    Internal,
}

impl ErrCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrCode::Unauthorized => "unauthorized",
            ErrCode::Busy => "busy",
            ErrCode::Recovering => "recovering",
            ErrCode::ForeignSleepDisabled => "foreign_sleep_disabled",
            ErrCode::GuardBattery => "guard_battery",
            ErrCode::GuardThermal => "guard_thermal",
            ErrCode::GuardTelemetry => "guard_telemetry",
            ErrCode::Cooldown => "cooldown",
            ErrCode::NotAllowedOnBattery => "not_allowed_on_battery",
            ErrCode::BadRequest => "bad_request",
            ErrCode::Expired => "expired",
            ErrCode::Internal => "internal",
        }
    }
    pub fn parse(s: &str) -> ErrCode {
        match s {
            "unauthorized" => ErrCode::Unauthorized,
            "busy" => ErrCode::Busy,
            "recovering" => ErrCode::Recovering,
            "foreign_sleep_disabled" => ErrCode::ForeignSleepDisabled,
            "guard_battery" => ErrCode::GuardBattery,
            "guard_thermal" => ErrCode::GuardThermal,
            "guard_telemetry" => ErrCode::GuardTelemetry,
            "cooldown" => ErrCode::Cooldown,
            "not_allowed_on_battery" => ErrCode::NotAllowedOnBattery,
            "bad_request" => ErrCode::BadRequest,
            "expired" => ErrCode::Expired,
            _ => ErrCode::Internal,
        }
    }
    /// Maps to the client's error kind / exit code.
    pub fn kind(self) -> crate::ErrorKind {
        use crate::ErrorKind as K;
        match self {
            ErrCode::Unauthorized => K::Daemon,
            ErrCode::Busy => K::Busy,
            ErrCode::Recovering | ErrCode::ForeignSleepDisabled => K::Unavailable,
            ErrCode::GuardBattery
            | ErrCode::GuardThermal
            | ErrCode::GuardTelemetry
            | ErrCode::NotAllowedOnBattery => K::Guard,
            ErrCode::Cooldown => K::Cooldown,
            ErrCode::BadRequest => K::Usage,
            ErrCode::Expired | ErrCode::Internal => K::Internal,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Hello(u32),
    Grant {
        total_secs: u64,
        min_battery: Option<u8>,
    },
    Modify {
        lease: u64,
        total_secs: u64,
        min_battery: Option<u8>,
    },
    Renew(u64),
    /// `RELEASE <lease> [sleep]`: with `sleep`, the daemon runs `pmset sleepnow` after the
    /// verified clear if the lid is closed (the client cannot: a forced sleep while
    /// `SleepDisabled` is still set is refused, and the clear is asynchronous).
    Release {
        lease: u64,
        sleep: bool,
    },
    Status,
}

impl Request {
    pub fn to_line(&self) -> String {
        match self {
            Request::Hello(v) => format!("HELLO {v}\n"),
            Request::Grant {
                total_secs,
                min_battery: Some(b),
            } => format!("GRANT {total_secs} {b}\n"),
            Request::Grant {
                total_secs,
                min_battery: None,
            } => format!("GRANT {total_secs}\n"),
            Request::Modify {
                lease,
                total_secs,
                min_battery: Some(b),
            } => format!("MODIFY {lease} {total_secs} {b}\n"),
            Request::Modify {
                lease,
                total_secs,
                min_battery: None,
            } => format!("MODIFY {lease} {total_secs}\n"),
            Request::Renew(l) => format!("RENEW {l}\n"),
            Request::Release {
                lease,
                sleep: false,
            } => format!("RELEASE {lease}\n"),
            Request::Release { lease, sleep: true } => format!("RELEASE {lease} sleep\n"),
            Request::Status => "STATUS\n".to_string(),
        }
    }
}

/// Parses one request line (without the trailing `\n`). Integer arguments only.
pub fn parse_request(line: &str) -> Result<Request, ErrCode> {
    if line.len() > MAX_LINE || !line.is_ascii() {
        return Err(ErrCode::BadRequest);
    }
    let toks: Vec<&str> = line.trim_end_matches('\r').split(' ').collect();
    let n = |s: &str| s.parse::<u64>().map_err(|_| ErrCode::BadRequest);
    let pct = |s: &str| match s.parse::<u8>() {
        Ok(p) if p <= 100 => Ok(p),
        _ => Err(ErrCode::BadRequest),
    };
    Ok(match toks.as_slice() {
        ["HELLO", v] => Request::Hello(v.parse::<u32>().map_err(|_| ErrCode::BadRequest)?),
        ["GRANT", t] => Request::Grant {
            total_secs: n(t)?,
            min_battery: None,
        },
        ["GRANT", t, b] => Request::Grant {
            total_secs: n(t)?,
            min_battery: Some(pct(b)?),
        },
        ["MODIFY", l, t] => Request::Modify {
            lease: n(l)?,
            total_secs: n(t)?,
            min_battery: None,
        },
        ["MODIFY", l, t, b] => Request::Modify {
            lease: n(l)?,
            total_secs: n(t)?,
            min_battery: Some(pct(b)?),
        },
        ["RENEW", l] => Request::Renew(n(l)?),
        ["RELEASE", l] => Request::Release {
            lease: n(l)?,
            sleep: false,
        },
        ["RELEASE", l, "sleep"] => Request::Release {
            lease: n(l)?,
            sleep: true,
        },
        ["STATUS"] => Request::Status,
        _ => return Err(ErrCode::BadRequest),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerLine {
    Ok(String),
    Err {
        code: ErrCode,
        text: String,
    },
    /// Asynchronous: `EVENT <kind> <rest>`.
    Event {
        kind: String,
        rest: String,
    },
}

pub fn ok_line(rest: &str) -> String {
    if rest.is_empty() {
        "OK\n".to_string()
    } else {
        format!("OK {rest}\n")
    }
}

pub fn err_line(code: ErrCode, text: &str) -> String {
    let mut s = format!("ERR {} {}", code.as_str(), text.replace('\n', " "));
    // Truncate on a char boundary (a byte cut inside a multi-byte char would panic).
    let mut cut = s.len().min(MAX_LINE - 1);
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s.truncate(cut);
    s.push('\n');
    s
}

pub fn event_line(kind: &str, rest: &str) -> String {
    format!("EVENT {kind} {rest}\n")
}

pub fn parse_server_line(line: &str) -> Option<ServerLine> {
    let line = line.trim_end_matches(['\n', '\r']);
    if line == "OK" {
        return Some(ServerLine::Ok(String::new()));
    }
    if let Some(rest) = line.strip_prefix("OK ") {
        return Some(ServerLine::Ok(rest.to_string()));
    }
    if let Some(rest) = line.strip_prefix("ERR ") {
        let (code, text) = rest.split_once(' ').unwrap_or((rest, ""));
        return Some(ServerLine::Err {
            code: ErrCode::parse(code),
            text: text.to_string(),
        });
    }
    if let Some(rest) = line.strip_prefix("EVENT ") {
        let (kind, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        return Some(ServerLine::Event {
            kind: kind.to_string(),
            rest: rest.to_string(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_roundtrip() {
        let reqs = [
            Request::Hello(1),
            Request::Grant {
                total_secs: 3600,
                min_battery: None,
            },
            Request::Grant {
                total_secs: 3600,
                min_battery: Some(30),
            },
            Request::Modify {
                lease: 5,
                total_secs: 60,
                min_battery: Some(10),
            },
            Request::Modify {
                lease: 5,
                total_secs: 60,
                min_battery: None,
            },
            Request::Renew(5),
            Request::Release {
                lease: 5,
                sleep: false,
            },
            Request::Release {
                lease: 5,
                sleep: true,
            },
            Request::Status,
        ];
        for r in reqs {
            let line = r.to_line();
            assert_eq!(parse_request(line.trim_end_matches('\n')), Ok(r));
        }
    }

    #[test]
    fn malformed() {
        let long = "GRANT ".to_string() + &"9".repeat(300);
        for bad in [
            "",
            "HELLO",
            "GRANT",
            "GRANT x",
            "GRANT 60 101",
            "RENEW -1",
            "FROB 1",
            "status",
            "GRANT  60",
            "STATUS extra",
            long.as_str(),
            "GRANT 60 é",
        ] {
            assert_eq!(parse_request(bad), Err(ErrCode::BadRequest), "{bad:?}");
        }
    }

    #[test]
    fn server_lines() {
        assert_eq!(
            parse_server_line("OK 42\n"),
            Some(ServerLine::Ok("42".into()))
        );
        assert_eq!(parse_server_line("OK"), Some(ServerLine::Ok(String::new())));
        assert_eq!(
            parse_server_line("ERR busy another lease is active"),
            Some(ServerLine::Err {
                code: ErrCode::Busy,
                text: "another lease is active".into()
            })
        );
        assert_eq!(
            parse_server_line(&event_line("revoked", "guard_battery")),
            Some(ServerLine::Event {
                kind: "revoked".into(),
                rest: "guard_battery".into()
            })
        );
        assert_eq!(parse_server_line("garbage"), None);
        assert!(err_line(ErrCode::Internal, &"x".repeat(500)).len() <= MAX_LINE);
    }
}
