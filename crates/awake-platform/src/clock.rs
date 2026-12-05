//! Clocks. `CLOCK_MONOTONIC_RAW` includes sleep on Darwin; `CLOCK_UPTIME_RAW` excludes it.

use awake_core::MonoNs;
use awake_sys as sys;

pub fn mono_now() -> MonoNs {
    // SAFETY: plain syscall wrapper with a valid clock id.
    MonoNs(unsafe { sys::clock_gettime_nsec_np(sys::libc::CLOCK_MONOTONIC_RAW) })
}

pub fn uptime_now() -> MonoNs {
    // SAFETY: as above.
    MonoNs(unsafe { sys::clock_gettime_nsec_np(sys::libc::CLOCK_UPTIME_RAW) })
}

/// A random u64 from the kernel CSPRNG.
pub fn random_u64() -> u64 {
    let mut v: u64 = 0;
    // SAFETY: writes exactly 8 bytes into v.
    unsafe { sys::arc4random_buf(&mut v as *mut u64 as *mut std::ffi::c_void, 8) };
    v
}
