//! Signal plumbing (SPEC §6.3): block SIGINT, SIGTERM and SIGHUP in every thread (call
//! before spawning threads), then receive them synchronously with `sigwait` on a
//! dedicated thread. No work happens in signal handlers.

use awake_sys::libc;

pub const HANDLED: [i32; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

fn set_of(sigs: &[i32]) -> libc::sigset_t {
    // SAFETY: initialising a local sigset.
    unsafe {
        let mut s: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut s);
        for &sig in sigs {
            libc::sigaddset(&mut s, sig);
        }
        s
    }
}

/// Blocks the handled signals in the calling thread (inherited by threads it spawns).
pub fn block_handled() {
    let s = set_of(&HANDLED);
    // SAFETY: valid set; changes only this thread's mask.
    unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &s, std::ptr::null_mut()) };
}

/// Ignores SIGPIPE process-wide (socket writes report EPIPE instead).
pub fn ignore_sigpipe() {
    // SAFETY: setting a disposition to SIG_IGN.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
}

/// Spawns a thread that calls `f(sig)` for each handled signal. The signals must already
/// be blocked (see [`block_handled`]).
pub fn spawn_waiter(
    f: impl Fn(i32) + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let s = set_of(&HANDLED);
            loop {
                let mut sig: libc::c_int = 0;
                // SAFETY: waiting on a valid blocked set.
                if unsafe { libc::sigwait(&s, &mut sig) } == 0 {
                    f(sig);
                }
            }
        })
}

pub fn name(sig: i32) -> &'static str {
    match sig {
        libc::SIGINT => "SIGINT",
        libc::SIGTERM => "SIGTERM",
        libc::SIGHUP => "SIGHUP",
        libc::SIGKILL => "SIGKILL",
        _ => "signal",
    }
}
