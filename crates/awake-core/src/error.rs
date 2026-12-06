//! One error type for the whole project. The kind decides the CLI exit code (SPEC §10).

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Bad arguments, or an invalid target (no such PID or app). Exit 1.
    Usage,
    /// Mechanism unavailable, or B not validated. Exit 2.
    Unavailable,
    /// A guard refused or tripped. Exit 3.
    Guard,
    /// Lid sessions refused during the thermal cooldown. Exit 3.
    Cooldown,
    /// `awaked` unreachable or unauthorized. Exit 4.
    Daemon,
    /// Another B/C owner or another agent. Exit 5.
    Busy,
    /// Anything else (I/O, OS call failed). Exit 1.
    Internal,
}

impl ErrorKind {
    pub fn exit_code(self) -> i32 {
        match self {
            ErrorKind::Usage | ErrorKind::Internal => 1,
            ErrorKind::Unavailable => 2,
            ErrorKind::Guard | ErrorKind::Cooldown => 3,
            ErrorKind::Daemon => 4,
            ErrorKind::Busy => 5,
        }
    }

    /// Wire name used by the agent protocol (`ERR <code> <text>`).
    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::Usage => "usage",
            ErrorKind::Unavailable => "unavailable",
            ErrorKind::Guard => "guard",
            ErrorKind::Cooldown => "cooldown",
            ErrorKind::Daemon => "daemon",
            ErrorKind::Busy => "busy",
            ErrorKind::Internal => "internal",
        }
    }

    pub fn from_code(s: &str) -> ErrorKind {
        match s {
            "usage" => ErrorKind::Usage,
            "unavailable" => ErrorKind::Unavailable,
            "guard" => ErrorKind::Guard,
            "cooldown" => ErrorKind::Cooldown,
            "daemon" => ErrorKind::Daemon,
            "busy" => ErrorKind::Busy,
            _ => ErrorKind::Internal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub msg: String,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn new(kind: ErrorKind, msg: impl Into<String>) -> Self {
        Error {
            kind,
            msg: msg.into(),
        }
    }
    pub fn usage(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Usage, msg)
    }
    pub fn unavailable(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unavailable, msg)
    }
    pub fn guard(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Guard, msg)
    }
    pub fn cooldown(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Cooldown, msg)
    }
    pub fn daemon(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Daemon, msg)
    }
    pub fn busy(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Busy, msg)
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, msg)
    }
    pub fn exit_code(&self) -> i32 {
        self.kind.exit_code()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::internal(e.to_string())
    }
}
