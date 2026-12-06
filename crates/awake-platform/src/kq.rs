//! A thin kqueue wrapper: read/write readiness, process exit, signals, timers.

use awake_sys::libc;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Read,
    Write,
    Proc,
    Signal,
    Timer,
    Other(i16),
}

#[derive(Debug, Clone, Copy)]
pub struct Event {
    pub ident: usize,
    pub filter: Filter,
    pub udata: usize,
    pub eof: bool,
    pub error: bool,
    pub data: isize,
}

pub struct Kqueue {
    fd: OwnedFd,
}

fn kev(
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: usize,
) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data,
        udata: udata as *mut libc::c_void,
    }
}

impl Kqueue {
    pub fn new() -> io::Result<Kqueue> {
        // SAFETY: kqueue() returns a new fd or -1.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: we own the new fd.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: valid fd.
        unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        Ok(Kqueue { fd })
    }

    fn change(&self, ev: libc::kevent) -> io::Result<()> {
        // Use EV_RECEIPT so per-change errors come back as events instead of being lost.
        let mut ev = ev;
        ev.flags |= libc::EV_RECEIPT;
        let mut out: libc::kevent = kev(0, 0, 0, 0, 0, 0);
        // SAFETY: one change, one receipt slot.
        let n = unsafe { libc::kevent(self.fd.as_raw_fd(), &ev, 1, &mut out, 1, std::ptr::null()) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 1 && (out.flags & libc::EV_ERROR) != 0 && out.data != 0 {
            return Err(io::Error::from_raw_os_error(out.data as i32));
        }
        Ok(())
    }

    pub fn add_read(&self, fd: RawFd, udata: usize) -> io::Result<()> {
        self.change(kev(
            fd as usize,
            libc::EVFILT_READ,
            libc::EV_ADD | libc::EV_ENABLE,
            0,
            0,
            udata,
        ))
    }
    pub fn add_write(&self, fd: RawFd, udata: usize) -> io::Result<()> {
        self.change(kev(
            fd as usize,
            libc::EVFILT_WRITE,
            libc::EV_ADD | libc::EV_ENABLE,
            0,
            0,
            udata,
        ))
    }
    pub fn del_read(&self, fd: RawFd) {
        let _ = self.change(kev(
            fd as usize,
            libc::EVFILT_READ,
            libc::EV_DELETE,
            0,
            0,
            0,
        ));
    }
    pub fn del_write(&self, fd: RawFd) {
        let _ = self.change(kev(
            fd as usize,
            libc::EVFILT_WRITE,
            libc::EV_DELETE,
            0,
            0,
            0,
        ));
    }
    /// Watches `pid` for exit. `Err` with `ESRCH` means it already exited.
    pub fn add_proc_exit(&self, pid: i32, udata: usize) -> io::Result<()> {
        self.change(kev(
            pid as usize,
            libc::EVFILT_PROC,
            libc::EV_ADD | libc::EV_ONESHOT,
            libc::NOTE_EXIT,
            0,
            udata,
        ))
    }
    pub fn del_proc(&self, pid: i32) {
        let _ = self.change(kev(
            pid as usize,
            libc::EVFILT_PROC,
            libc::EV_DELETE,
            0,
            0,
            0,
        ));
    }
    /// The signal must be blocked (or ignored) for kqueue to be its only consumer.
    pub fn add_signal(&self, sig: i32, udata: usize) -> io::Result<()> {
        self.change(kev(
            sig as usize,
            libc::EVFILT_SIGNAL,
            libc::EV_ADD | libc::EV_ENABLE,
            0,
            0,
            udata,
        ))
    }
    /// Periodic timer in milliseconds.
    pub fn add_timer(&self, id: usize, period_ms: u64, udata: usize) -> io::Result<()> {
        self.change(kev(
            id,
            libc::EVFILT_TIMER,
            libc::EV_ADD | libc::EV_ENABLE,
            0,
            period_ms as isize,
            udata,
        ))
    }

    pub fn wait(&self, max: usize, timeout: Option<Duration>) -> io::Result<Vec<Event>> {
        let mut buf: Vec<libc::kevent> = (0..max).map(|_| kev(0, 0, 0, 0, 0, 0)).collect();
        let ts = timeout.map(|d| libc::timespec {
            tv_sec: d.as_secs() as libc::time_t,
            tv_nsec: d.subsec_nanos() as libc::c_long,
        });
        let tsp = ts
            .as_ref()
            .map(|t| t as *const libc::timespec)
            .unwrap_or(std::ptr::null());
        // SAFETY: output buffer sized `max`.
        let n = unsafe {
            libc::kevent(
                self.fd.as_raw_fd(),
                std::ptr::null(),
                0,
                buf.as_mut_ptr(),
                max as i32,
                tsp,
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::EINTR) {
                return Ok(vec![]);
            }
            return Err(e);
        }
        Ok(buf[..n as usize]
            .iter()
            .map(|k| Event {
                ident: k.ident,
                filter: match k.filter {
                    libc::EVFILT_READ => Filter::Read,
                    libc::EVFILT_WRITE => Filter::Write,
                    libc::EVFILT_PROC => Filter::Proc,
                    libc::EVFILT_SIGNAL => Filter::Signal,
                    libc::EVFILT_TIMER => Filter::Timer,
                    f => Filter::Other(f),
                },
                udata: k.udata as usize,
                eof: k.flags & libc::EV_EOF != 0,
                error: k.flags & libc::EV_ERROR != 0,
                data: k.data,
            })
            .collect())
    }
}

/// Blocks until `pid` exits. Returns immediately if it already has (ESRCH).
pub fn wait_pid_exit(pid: i32) -> io::Result<()> {
    let kq = Kqueue::new()?;
    match kq.add_proc_exit(pid, 0) {
        Ok(()) => {}
        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => return Ok(()),
        Err(e) => return Err(e),
    }
    loop {
        for ev in kq.wait(1, None)? {
            if ev.filter == Filter::Proc {
                return Ok(());
            }
        }
    }
}

/// Like [`wait_pid_exit`], but gives up once `still_wanted()` turns false (checked every
/// 2 s). `Ok(true)`: the process exited; `Ok(false)`: no longer wanted.
pub fn wait_pid_exit_while(pid: i32, still_wanted: impl Fn() -> bool) -> io::Result<bool> {
    let kq = Kqueue::new()?;
    match kq.add_proc_exit(pid, 0) {
        Ok(()) => {}
        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => return Ok(true),
        Err(e) => return Err(e),
    }
    loop {
        for ev in kq.wait(1, Some(std::time::Duration::from_secs(2)))? {
            if ev.filter == Filter::Proc {
                return Ok(true);
            }
        }
        if !still_wanted() {
            return Ok(false);
        }
    }
}
