//! Processes: liveness, lookup by name, boot session UUID.

use awake_core::{Error, Result};
use awake_sys::libc;

pub fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only checks existence / permission.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

pub fn all_pids() -> Vec<i32> {
    // SAFETY: first call sizes the buffer; second fills it.
    unsafe {
        let n = libc::proc_listallpids(std::ptr::null_mut(), 0);
        if n <= 0 {
            return vec![];
        }
        let mut buf = vec![0i32; n as usize + 64];
        let got = libc::proc_listallpids(buf.as_mut_ptr() as *mut _, (buf.len() * 4) as i32);
        if got <= 0 {
            return vec![];
        }
        buf.truncate(got as usize);
        buf.retain(|&p| p > 0);
        buf
    }
}

pub fn proc_name(pid: i32) -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: buffer and length match.
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr() as *mut _, buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

pub fn proc_path(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: buffer and length match.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut _, buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// Exact match on `proc_name`, or on the `proc_pidpath` basename when the name is longer
/// than `proc_name`'s 31-byte limit (SPEC §6.1).
pub fn find_process(name: &str) -> Vec<i32> {
    let long = name.len() > 31;
    let me = std::process::id() as i32;
    all_pids()
        .into_iter()
        .filter(|&p| p != me)
        .filter(|&p| {
            if long {
                proc_path(p)
                    .map(|path| path.rsplit('/').next() == Some(name))
                    .unwrap_or(false)
            } else {
                proc_name(p).as_deref() == Some(name)
            }
        })
        .collect()
}

pub fn boot_session_uuid() -> Result<String> {
    let mut buf = [0u8; 128];
    let mut len = buf.len();
    // SAFETY: sysctlbyname with a valid name and output buffer.
    let r = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            buf.as_mut_ptr() as *mut _,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 || len == 0 {
        return Err(Error::internal(format!(
            "sysctl kern.bootsessionuuid: {}",
            std::io::Error::last_os_error()
        )));
    }
    let s = String::from_utf8_lossy(&buf[..len])
        .trim_end_matches('\0')
        .to_string();
    Ok(s)
}
