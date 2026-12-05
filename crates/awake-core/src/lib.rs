//! Pure logic for awake. No I/O and no dependencies: everything that touches the OS goes
//! through the [`platform::Platform`] trait or a small I/O trait owned by the module that
//! needs it (see [`writer::WriterIo`]).

pub mod agent_proto;
pub mod bmarker;
pub mod cmarker;
pub mod conf;
pub mod cooldown;
pub mod daemon_proto;
pub mod error;
pub mod guards;
pub mod kv;
pub mod platform;
pub mod pmset;
pub mod session;
pub mod sleepdet;
pub mod time;
pub mod types;
pub mod writer;

#[cfg(test)]
pub mod fake;

pub use error::{Error, ErrorKind, Result};
pub use time::MonoNs;
