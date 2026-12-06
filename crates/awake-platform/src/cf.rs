//! CoreFoundation helpers: an owning RAII wrapper and typed reads.

use awake_sys as sys;
use std::ffi::{CString, c_void};

/// Owns one CoreFoundation reference (a Copy/Create result) and releases it on drop.
pub struct CfOwned(sys::CFTypeRef);

// CF objects we hold are immutable after creation and CFRetain/CFRelease are thread-safe.
unsafe impl Send for CfOwned {}
unsafe impl Sync for CfOwned {}

impl CfOwned {
    /// Takes ownership of a +1 reference. `None` for null.
    pub fn new(p: sys::CFTypeRef) -> Option<CfOwned> {
        if p.is_null() { None } else { Some(CfOwned(p)) }
    }
    pub fn as_ptr(&self) -> sys::CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        // SAFETY: we own exactly one reference to a non-null CF object.
        unsafe { sys::CFRelease(self.0) }
    }
}

/// Creates a CFString. Panics only if `s` contains a NUL byte (all callers pass literals
/// or sanitised text).
pub fn cfstr(s: &str) -> CfOwned {
    let c = CString::new(s.replace('\0', "")).unwrap_or_default();
    // SAFETY: valid NUL-terminated UTF-8; the result is a +1 reference.
    let p = unsafe {
        sys::CFStringCreateWithCString(
            sys::kCFAllocatorDefault,
            c.as_ptr(),
            sys::kCFStringEncodingUTF8,
        )
    };
    CfOwned::new(p).expect("CFStringCreateWithCString returned NULL")
}

pub fn cf_i64(v: i64) -> CfOwned {
    // SAFETY: points at a live i64 of the declared type.
    let p = unsafe {
        sys::CFNumberCreate(
            sys::kCFAllocatorDefault,
            sys::kCFNumberSInt64Type,
            &v as *const i64 as *const c_void,
        )
    };
    CfOwned::new(p).expect("CFNumberCreate returned NULL")
}

/// Reads a borrowed CF value as a string, if it is a CFString.
///
/// # Safety
/// `p` must be null or a live CF object.
pub unsafe fn to_string(p: sys::CFTypeRef) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: p is a live CF object (borrowed from a container the caller holds).
    unsafe {
        if sys::CFGetTypeID(p) != sys::CFStringGetTypeID() {
            return None;
        }
        let mut buf = vec![0i8; 1024];
        if sys::CFStringGetCString(
            p,
            buf.as_mut_ptr(),
            buf.len() as sys::CFIndex,
            sys::kCFStringEncodingUTF8,
        ) == 0
        {
            return None;
        }
        Some(
            std::ffi::CStr::from_ptr(buf.as_ptr())
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// # Safety
/// `p` must be null or a live CF object.
pub unsafe fn to_bool(p: sys::CFTypeRef) -> Option<bool> {
    if p.is_null() {
        return None;
    }
    // SAFETY: as above.
    unsafe {
        if sys::CFGetTypeID(p) != sys::CFBooleanGetTypeID() {
            return None;
        }
        Some(sys::CFBooleanGetValue(p) != 0)
    }
}

/// # Safety
/// `p` must be null or a live CF object.
pub unsafe fn to_i64(p: sys::CFTypeRef) -> Option<i64> {
    if p.is_null() {
        return None;
    }
    // SAFETY: as above; writes into a local i64 of the requested type.
    unsafe {
        if sys::CFGetTypeID(p) != sys::CFNumberGetTypeID() {
            return None;
        }
        let mut v: i64 = 0;
        if sys::CFNumberGetValue(
            p,
            sys::kCFNumberSInt64Type,
            &mut v as *mut i64 as *mut c_void,
        ) == 0
        {
            return None;
        }
        Some(v)
    }
}

/// Borrowed value for a string key in a CFDictionary (null if absent).
///
/// # Safety
/// `dict` must be null or a live CF object.
pub unsafe fn dict_get(dict: sys::CFDictionaryRef, key: &str) -> sys::CFTypeRef {
    if dict.is_null() {
        return std::ptr::null();
    }
    let k = cfstr(key);
    // SAFETY: dict is a live CFDictionary; key is a live CFString.
    unsafe {
        if sys::CFGetTypeID(dict) != sys::CFDictionaryGetTypeID() {
            return std::ptr::null();
        }
        sys::CFDictionaryGetValue(dict, k.as_ptr())
    }
}

/// Builds an immutable CFDictionary from string keys and CF values.
pub fn dict(pairs: &[(&str, sys::CFTypeRef)]) -> CfOwned {
    let keys: Vec<CfOwned> = pairs.iter().map(|(k, _)| cfstr(k)).collect();
    let kptrs: Vec<*const c_void> = keys.iter().map(|k| k.as_ptr()).collect();
    let vptrs: Vec<*const c_void> = pairs.iter().map(|(_, v)| *v).collect();
    // SAFETY: arrays have equal length; the CFType callbacks retain keys and values.
    let p = unsafe {
        sys::CFDictionaryCreate(
            sys::kCFAllocatorDefault,
            kptrs.as_ptr(),
            vptrs.as_ptr(),
            pairs.len() as sys::CFIndex,
            &sys::kCFTypeDictionaryKeyCallBacks,
            &sys::kCFTypeDictionaryValueCallBacks,
        )
    };
    CfOwned::new(p).expect("CFDictionaryCreate returned NULL")
}
