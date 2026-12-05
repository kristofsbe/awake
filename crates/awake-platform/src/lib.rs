//! macOS implementation of [`awake_core::platform::Platform`] and the OS utilities both
//! binaries share: bounded `posix_spawn`, kqueue, private files and locks, peer
//! credentials, logging and well-known paths.
#![cfg(target_os = "macos")]

pub mod cf;
pub mod clock;
pub mod exec;
pub mod files;
pub mod iokit;
pub mod kq;
pub mod localtime;
pub mod log;
pub mod mac;
pub mod paths;
pub mod power;
pub mod procs;
pub mod signals;
pub mod sock;

pub use mac::MacPlatform;
