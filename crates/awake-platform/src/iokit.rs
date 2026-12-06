//! IOKit: IOPMrootDomain registry reads, the clamshell selector (B), assertions (A).

use crate::cf::{self, CfOwned};
use awake_core::types::{AssertKind, AssertionId};
use awake_core::{Error, Result};
use awake_sys as sys;
use std::sync::OnceLock;

struct RootDomain(sys::io_service_t);

/// The IOPMrootDomain service, looked up once and kept for the process lifetime.
fn root_domain() -> Result<sys::io_service_t> {
    static ROOT: OnceLock<RootDomain> = OnceLock::new();
    if let Some(r) = ROOT.get() {
        return Ok(r.0);
    }
    // SAFETY: IOServiceMatching returns a +1 dictionary consumed by
    // IOServiceGetMatchingService.
    let svc = unsafe {
        let matching = sys::IOServiceMatching(c"IOPMrootDomain".as_ptr());
        if matching.is_null() {
            return Err(Error::unavailable(
                "IOServiceMatching(IOPMrootDomain) failed",
            ));
        }
        sys::IOServiceGetMatchingService(sys::kIOMainPortDefault, matching as sys::CFDictionaryRef)
    };
    if svc == 0 {
        return Err(Error::unavailable("IOPMrootDomain not found"));
    }
    Ok(ROOT.get_or_init(|| RootDomain(svc)).0)
}

/// A root-domain registry property as a CF object (+1), or `None` if missing.
fn root_property(key: &str) -> Option<CfOwned> {
    let svc = root_domain().ok()?;
    let k = cf::cfstr(key);
    // SAFETY: valid registry entry and key; result is +1 or null.
    CfOwned::new(unsafe {
        sys::IORegistryEntryCreateCFProperty(svc, k.as_ptr(), sys::kCFAllocatorDefault, 0)
    })
}

/// A CFBoolean root-domain property, distinguishing a lookup failure (`Err`) and a
/// non-boolean value (`Err`) from a missing property (`Ok(None)`).
pub fn root_bool_checked(key: &str) -> Result<Option<bool>> {
    let svc = root_domain()?;
    let k = cf::cfstr(key);
    // SAFETY: valid registry entry and key; result is +1 or null.
    let Some(p) = CfOwned::new(unsafe {
        sys::IORegistryEntryCreateCFProperty(svc, k.as_ptr(), sys::kCFAllocatorDefault, 0)
    }) else {
        return Ok(None);
    };
    // SAFETY: p is an owned, live CF object.
    match unsafe { cf::to_bool(p.as_ptr()) } {
        Some(b) => Ok(Some(b)),
        None => Err(Error::internal(format!(
            "IOPMrootDomain {key} is not a boolean"
        ))),
    }
}

/// A CFBoolean root-domain property; missing or non-boolean ⇒ `None`.
pub fn root_bool(key: &str) -> Option<bool> {
    // SAFETY: p is an owned, live CF object.
    root_property(key).and_then(|p| unsafe { cf::to_bool(p.as_ptr()) })
}

/// B: `IOConnectCallScalarMethod(conn, kPMSetClamshellSleepState, [v])`. Returns the raw
/// `kern_return_t`.
pub fn clamshell_call(disable_sleep: bool) -> Result<sys::kern_return_t> {
    let svc = root_domain()?;
    let mut conn: sys::io_connect_t = 0;
    // SAFETY: opening a user client on a valid service for our own task.
    let kr = unsafe { sys::IOServiceOpen(svc, sys::mach_task_self(), 0, &mut conn) };
    if kr != sys::KERN_SUCCESS {
        return Ok(kr);
    }
    let v: u64 = disable_sleep as u64;
    // SAFETY: one scalar input, no outputs.
    let kr = unsafe {
        sys::IOConnectCallScalarMethod(
            conn,
            sys::kPMSetClamshellSleepState,
            &v,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    // SAFETY: closing the connection we opened.
    unsafe { sys::IOServiceClose(conn) };
    Ok(kr)
}

pub fn assertion_create(kind: AssertKind, name: &str, timeout_s: u32) -> Result<AssertionId> {
    let ty = cf::cfstr(kind.as_str());
    let nm = cf::cfstr(name);
    let level = cf::cf_i64(sys::kIOPMAssertionLevelOn as i64);
    let timeout = cf::cf_i64(timeout_s as i64);
    let action = cf::cfstr("TimeoutActionRelease");
    let props = cf::dict(&[
        ("AssertType", ty.as_ptr()),
        ("AssertName", nm.as_ptr()),
        ("AssertLevel", level.as_ptr()),
        ("TimeoutSeconds", timeout.as_ptr()),
        ("TimeoutAction", action.as_ptr()),
    ]);
    let mut id: sys::IOPMAssertionID = 0;
    // SAFETY: valid properties dictionary and out pointer.
    let r = unsafe { sys::IOPMAssertionCreateWithProperties(props.as_ptr(), &mut id) };
    if r != sys::kIOReturnSuccess {
        return Err(Error::unavailable(format!(
            "IOPMAssertionCreateWithProperties failed: 0x{:08x}",
            r as u32
        )));
    }
    Ok(AssertionId(id))
}

/// Re-arms the assertion timeout (IOPMLib.h: setting `kIOPMAssertionTimeoutKey` again
/// resets the timer).
pub fn assertion_renew(id: AssertionId, timeout_s: u32) -> Result<()> {
    let key = cf::cfstr("TimeoutSeconds");
    let v = cf::cf_i64(timeout_s as i64);
    // SAFETY: valid key and value.
    let r = unsafe { sys::IOPMAssertionSetProperty(id.0, key.as_ptr(), v.as_ptr()) };
    if r != sys::kIOReturnSuccess {
        return Err(Error::internal(format!(
            "IOPMAssertionSetProperty failed: 0x{:08x}",
            r as u32
        )));
    }
    Ok(())
}

pub fn assertion_release(id: AssertionId) -> Result<()> {
    // SAFETY: releasing an assertion id we created (stale ids just return an error).
    let r = unsafe { sys::IOPMAssertionRelease(id.0) };
    if r != sys::kIOReturnSuccess {
        return Err(Error::internal(format!(
            "IOPMAssertionRelease failed: 0x{:08x}",
            r as u32
        )));
    }
    Ok(())
}
