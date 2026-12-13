//! Client side of `awaked.sock` (mechanism C, SPEC §7.2, §8.2). One lease per
//! connection; `RENEW` every 5 s; `EVENT` lines are asynchronous and may arrive before a
//! pending reply.

use awake_core::daemon_proto::{PROTO_VERSION, Request, ServerLine, parse_server_line};
use awake_core::{Error, Result};
use awake_platform::{log, paths};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

/// GRANT may wait for two `pmset` children (5 s each) plus the 2 s live verify.
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

enum Incoming {
    Line(ServerLine),
    Closed,
}

pub struct Conn {
    stream: UnixStream,
    rx: Receiver<Incoming>,
    /// Set when an `EVENT revoked <reason>` arrived or the server closed.
    pub revoked: Option<String>,
}

/// The daemon socket. Debug builds honour `AWAKE_DEV_DAEMON_SOCK` (testing a non-root
/// `awaked` started with `AWAKED_DEV_PREFIX`); release builds contain no override.
fn daemon_sock() -> String {
    #[cfg(debug_assertions)]
    if let Ok(s) = std::env::var("AWAKE_DEV_DAEMON_SOCK") {
        return s;
    }
    paths::DAEMON_SOCK.to_string()
}

fn unreachable_hint(e: &std::io::Error) -> Error {
    let installed =
        std::path::Path::new(paths::DAEMON_PLIST).exists() || daemon_sock() != paths::DAEMON_SOCK;
    if installed {
        Error::daemon(format!(
            "awaked is installed but unreachable ({e}); try `awake doctor`"
        ))
    } else {
        Error::daemon(
            "--lid --no-sleep needs awaked; run scripts/install-daemon.sh from the awake source folder",
        )
    }
}

impl Conn {
    pub fn connect() -> Result<Conn> {
        let stream = UnixStream::connect(daemon_sock()).map_err(|e| unreachable_hint(&e))?;
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let reader = stream
            .try_clone()
            .map_err(|e| Error::daemon(e.to_string()))?;
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("awaked-reader".into())
            .spawn(move || {
                let mut r = BufReader::new(reader);
                let mut line = String::new();
                loop {
                    line.clear();
                    match r.read_line(&mut line) {
                        Ok(0) | Err(_) => {
                            let _ = tx.send(Incoming::Closed);
                            return;
                        }
                        Ok(_) => {
                            if let Some(l) = parse_server_line(&line)
                                && tx.send(Incoming::Line(l)).is_err()
                            {
                                return;
                            }
                        }
                    }
                }
            })
            .map_err(|e| Error::internal(e.to_string()))?;
        let mut c = Conn {
            stream,
            rx,
            revoked: None,
        };
        match c.request(&Request::Hello(PROTO_VERSION)) {
            Ok(_) => Ok(c),
            Err(e) if e.kind == awake_core::ErrorKind::Daemon => Err(Error::daemon(format!(
                "awaked refused the connection ({}); is this user the daemon's allowed_uid?",
                e.msg
            ))),
            Err(e) => Err(e),
        }
    }

    /// Sends one request and waits for its reply, recording any `EVENT` seen meanwhile.
    pub fn request(&mut self, req: &Request) -> Result<String> {
        if let Some(r) = &self.revoked {
            return Err(Error::daemon(format!("lease revoked: {r}")));
        }
        self.stream
            .write_all(req.to_line().as_bytes())
            .map_err(|e| Error::daemon(format!("awaked write failed: {e}")))?;
        loop {
            match self.rx.recv_timeout(REPLY_TIMEOUT) {
                Ok(Incoming::Line(ServerLine::Ok(rest))) => return Ok(rest),
                Ok(Incoming::Line(ServerLine::Err { code, text })) => {
                    return Err(Error::new(
                        code.kind(),
                        format!("awaked: {} ({})", text, code.as_str()),
                    ));
                }
                Ok(Incoming::Line(ServerLine::Event { kind, rest })) => {
                    if kind == "revoked" {
                        self.revoked = Some(rest.clone());
                        log::warn("c_revoked", &format!("reason={}", log::field(&rest)));
                    }
                }
                Ok(Incoming::Closed) => {
                    let r = self
                        .revoked
                        .clone()
                        .unwrap_or_else(|| "connection closed".into());
                    self.revoked = Some(r.clone());
                    return Err(Error::daemon(format!("awaked closed the connection: {r}")));
                }
                Err(RecvTimeoutError::Timeout) => {
                    // The reply may still arrive later and desynchronise the framing, and a
                    // hung daemon would make RELEASE wait again: treat the connection as
                    // lost (dropping it closes the socket; the daemon then ends the lease).
                    self.revoked = Some("reply timeout".into());
                    return Err(Error::daemon("awaked did not reply in time"));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::daemon("awaked connection lost"));
                }
            }
        }
    }

    /// Non-blocking: drains pending asynchronous lines. Returns the revoke reason if the
    /// lease is gone.
    pub fn poll_events(&mut self) -> Option<String> {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Incoming::Line(ServerLine::Event { kind, rest }) if kind == "revoked" => {
                    self.revoked = Some(rest);
                }
                Incoming::Closed if self.revoked.is_none() => {
                    self.revoked = Some("connection closed".into());
                }
                _ => {}
            }
        }
        self.revoked.clone()
    }
}

impl Drop for Conn {
    /// The reader thread holds a clone of the socket: shut it down so the daemon sees
    /// EOF (releasing anything we hold) and the reader thread wakes and exits.
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

pub struct CLease {
    conn: Conn,
    pub lease: u64,
    pub floor: Option<u8>,
}

impl CLease {
    pub fn grant(total_secs: u64, min_battery: Option<u8>) -> Result<CLease> {
        let mut conn = Conn::connect()?;
        let rest = conn.request(&Request::Grant {
            total_secs,
            min_battery,
        })?;
        let lease: u64 = rest
            .split_whitespace()
            .next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| Error::daemon(format!("awaked: bad GRANT reply '{rest}'")))?;
        log::info("c_granted", &format!("lease={lease} secs={total_secs}"));
        Ok(CLease {
            conn,
            lease,
            floor: min_battery,
        })
    }

    /// Changes the lease without touching `SleepDisabled`.
    pub fn modify(&mut self, total_secs: u64, min_battery: Option<u8>) -> Result<()> {
        self.conn.request(&Request::Modify {
            lease: self.lease,
            total_secs,
            min_battery,
        })?;
        self.floor = min_battery;
        Ok(())
    }

    pub fn renew(&mut self) -> Result<u64> {
        let rest = self.conn.request(&Request::Renew(self.lease))?;
        Ok(rest.trim().parse().unwrap_or(0))
    }

    pub fn poll_revoked(&mut self) -> Option<String> {
        self.conn.poll_events()
    }

    /// `sleep`: ask the daemon to run `pmset sleepnow` after the verified clear if the lid
    /// is closed (final release, or replacement by a session that cannot hold the lid).
    pub fn release(mut self, sleep: bool) {
        if self.conn.revoked.is_none() {
            let _ = self.conn.request(&Request::Release {
                lease: self.lease,
                sleep,
            });
        }
        log::info(
            "c_released",
            &format!("lease={} sleep={}", self.lease, sleep as u8),
        );
    }
}

/// `STATUS` as key/value pairs.
pub fn daemon_status() -> Result<Vec<(String, String)>> {
    let mut c = Conn::connect()?;
    let rest = c.request(&Request::Status)?;
    Ok(rest
        .split_whitespace()
        .filter_map(|t| t.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect())
}

/// Maps a revoke reason to the CLI exit code.
pub fn revoke_exit_code(reason: &str) -> i32 {
    match reason {
        "deadline" => 0,
        r if r.starts_with("guard_") || r == "not_allowed_on_battery" || r == "cooldown" => 3,
        _ => 4,
    }
}
