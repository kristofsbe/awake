//! Bounded child processes (SPEC §5.1): `posix_spawn` of absolute paths only, with an
//! empty environment, stdio on `/dev/null` (stdout optionally captured through a pipe),
//! signal mask and dispositions reset, and a timeout followed by SIGKILL. Every child is
//! reaped.

use awake_sys::libc;
use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

pub const PMSET: &CStr = c"/usr/bin/pmset";
pub const LAUNCHCTL: &CStr = c"/bin/launchctl";
pub const CODESIGN: &CStr = c"/usr/bin/codesign";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct Output {
    /// Raw wait status.
    pub status: i32,
    pub stdout: String,
}

impl Output {
    pub fn success(&self) -> bool {
        libc::WIFEXITED(self.status) && libc::WEXITSTATUS(self.status) == 0
    }
    pub fn exit_code(&self) -> Option<i32> {
        libc::WIFEXITED(self.status).then(|| libc::WEXITSTATUS(self.status))
    }
}

/// A running child. Dropping it without waiting kills and reaps it.
#[derive(Debug)]
pub struct Child {
    pid: libc::pid_t,
    out: Option<OwnedFd>,
    buf: Vec<u8>,
    status: Option<i32>,
}

fn cvt(r: libc::c_int) -> io::Result<()> {
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(r))
    }
}

/// Spawns `path args…`. `path` must be absolute.
pub fn spawn(path: &CStr, args: &[&str], capture: bool) -> io::Result<Child> {
    if path.to_bytes().first() != Some(&b'/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "spawn requires an absolute path",
        ));
    }
    let cargs: Vec<CString> = args
        .iter()
        .map(|a| {
            CString::new(*a)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in argument"))
        })
        .collect::<io::Result<_>>()?;
    let mut argv: Vec<*mut libc::c_char> = Vec::with_capacity(cargs.len() + 2);
    argv.push(path.as_ptr() as *mut _);
    argv.extend(cargs.iter().map(|c| c.as_ptr() as *mut libc::c_char));
    argv.push(std::ptr::null_mut());
    let envp: [*mut libc::c_char; 1] = [std::ptr::null_mut()];

    let (read_end, write_end) = if capture {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: fds is a valid 2-element array.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both fds were just created and are owned here.
        let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        for fd in [&r, &w] {
            // SAFETY: valid fd.
            unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        // SAFETY: valid fd; reads become non-blocking.
        unsafe {
            let fl = libc::fcntl(r.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(r.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK);
        }
        (Some(r), Some(w))
    } else {
        (None, None)
    };

    // SAFETY: standard posix_spawn attribute / file-action lifecycle; all pointers are
    // valid for the duration of the call and destroyed afterwards.
    unsafe {
        let mut fa: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
        cvt(libc::posix_spawn_file_actions_init(&mut fa))?;
        if let Err(e) = cvt(libc::posix_spawnattr_init(&mut attr)) {
            libc::posix_spawn_file_actions_destroy(&mut fa);
            return Err(e);
        }
        let devnull = c"/dev/null";
        let mut r =
            libc::posix_spawn_file_actions_addopen(&mut fa, 0, devnull.as_ptr(), libc::O_RDONLY, 0);
        if r == 0 {
            r = match &write_end {
                Some(w) => libc::posix_spawn_file_actions_adddup2(&mut fa, w.as_raw_fd(), 1),
                None => libc::posix_spawn_file_actions_addopen(
                    &mut fa,
                    1,
                    devnull.as_ptr(),
                    libc::O_WRONLY,
                    0,
                ),
            };
        }
        if r == 0 {
            r = libc::posix_spawn_file_actions_addopen(
                &mut fa,
                2,
                devnull.as_ptr(),
                libc::O_WRONLY,
                0,
            );
        }
        let mut empty: libc::sigset_t = std::mem::zeroed();
        let mut all: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut empty);
        libc::sigfillset(&mut all);
        if r == 0 {
            r = libc::posix_spawnattr_setsigmask(&mut attr, &empty);
        }
        if r == 0 {
            r = libc::posix_spawnattr_setsigdefault(&mut attr, &all);
        }
        if r == 0 {
            let flags = libc::POSIX_SPAWN_SETSIGMASK
                | libc::POSIX_SPAWN_SETSIGDEF
                | libc::POSIX_SPAWN_CLOEXEC_DEFAULT;
            r = libc::posix_spawnattr_setflags(&mut attr, flags as libc::c_short);
        }
        let mut pid: libc::pid_t = 0;
        if r == 0 {
            r = libc::posix_spawn(
                &mut pid,
                path.as_ptr(),
                &fa,
                &attr,
                argv.as_ptr(),
                envp.as_ptr(),
            );
        }
        libc::posix_spawn_file_actions_destroy(&mut fa);
        libc::posix_spawnattr_destroy(&mut attr);
        cvt(r)?;
        drop(write_end);
        Ok(Child {
            pid,
            out: read_end,
            buf: Vec::new(),
            status: None,
        })
    }
}

impl Child {
    pub fn pid(&self) -> libc::pid_t {
        self.pid
    }

    fn drain(&mut self) {
        let Some(fd) = &self.out else { return };
        let mut chunk = [0u8; 4096];
        loop {
            // SAFETY: reading into a local buffer from a non-blocking fd we own.
            let n =
                unsafe { libc::read(fd.as_raw_fd(), chunk.as_mut_ptr() as *mut _, chunk.len()) };
            if n > 0 {
                if self.buf.len() < 1 << 20 {
                    self.buf.extend_from_slice(&chunk[..n as usize]);
                }
            } else {
                break; // 0 = EOF, <0 = EAGAIN or error
            }
        }
    }

    /// Non-blocking: `Some(status)` once the child has exited and been reaped.
    pub fn try_wait(&mut self) -> io::Result<Option<i32>> {
        if let Some(s) = self.status {
            return Ok(Some(s));
        }
        self.drain();
        let mut status = 0;
        // SAFETY: waiting on our own child.
        let r = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
        if r == 0 {
            return Ok(None);
        }
        if r < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ECHILD) {
                self.status = Some(-1);
                return Ok(Some(-1));
            }
            return Err(e);
        }
        self.drain();
        self.status = Some(status);
        Ok(Some(status))
    }

    /// SIGKILL and reap (blocking, but a SIGKILLed child exits promptly).
    pub fn kill(&mut self) {
        if self.status.is_some() {
            return;
        }
        let mut status = 0;
        // SAFETY: signalling and reaping our own child.
        unsafe {
            libc::kill(self.pid, libc::SIGKILL);
            libc::waitpid(self.pid, &mut status, 0);
        }
        self.status = Some(status);
    }

    pub fn output(&self) -> Option<Output> {
        self.status.map(|status| Output {
            status,
            stdout: String::from_utf8_lossy(&self.buf).into_owned(),
        })
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if self.status.is_none() && matches!(self.try_wait(), Ok(None)) {
            self.kill();
        }
    }
}

/// Runs a child to completion with a timeout (then SIGKILL). Blocking; polls every 10 ms.
pub fn run_bounded(
    path: &CStr,
    args: &[&str],
    capture: bool,
    timeout: Duration,
) -> io::Result<Output> {
    let mut child = spawn(path, args, capture)?;
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return Ok(child.output().expect("status set"));
        }
        if start.elapsed() >= timeout {
            child.kill();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{} timed out after {:?}", path.to_string_lossy(), timeout),
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn pmset(args: &[&str], capture: bool) -> io::Result<Output> {
    run_bounded(PMSET, args, capture, DEFAULT_TIMEOUT)
}

pub fn launchctl(args: &[&str]) -> io::Result<Output> {
    run_bounded(LAUNCHCTL, args, true, DEFAULT_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_and_times_out() {
        let out = run_bounded(c"/bin/echo", &["hello", "world"], true, DEFAULT_TIMEOUT).unwrap();
        assert!(out.success());
        assert_eq!(out.stdout, "hello world\n");
        // Empty environment.
        let env = run_bounded(c"/usr/bin/env", &[], true, DEFAULT_TIMEOUT).unwrap();
        assert_eq!(env.stdout, "");
        let t = run_bounded(c"/bin/sleep", &["5"], false, Duration::from_millis(200));
        assert_eq!(t.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(spawn(c"sleep", &[], false).is_err());
        let f = run_bounded(c"/usr/bin/false", &[], false, DEFAULT_TIMEOUT).unwrap();
        assert!(!f.success());
    }
}
