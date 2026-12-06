//! Raw FFI for awake. Declarations only: no logic, no safe wrappers.
//!
//! Links `IOKit` and `CoreFoundation`; libSystem is implicit. This crate MUST NOT link
//! Foundation, CoreGraphics or libobjc (SPEC §5.1), because `awaked` depends on it.
#![allow(non_camel_case_types, non_upper_case_globals, non_snake_case)]
#![cfg(target_os = "macos")]

use core::ffi::{c_char, c_int, c_long, c_void};

pub use libc;

// ---------------------------------------------------------------------------------------
// Mach / IOKit base types
// ---------------------------------------------------------------------------------------
pub type kern_return_t = c_int;
pub type IOReturn = kern_return_t;
pub type mach_port_t = u32;
pub type io_object_t = mach_port_t;
pub type io_service_t = io_object_t;
pub type io_registry_entry_t = io_object_t;
pub type io_connect_t = mach_port_t;
pub type task_port_t = mach_port_t;
pub type IOOptionBits = u32;
pub type IOPMAssertionID = u32;
pub type IOPMAssertionLevel = u32;

pub const KERN_SUCCESS: kern_return_t = 0;
pub const kIOReturnSuccess: IOReturn = 0;
/// `kIOMainPortDefault` / `kIOMasterPortDefault` is `MACH_PORT_NULL`.
pub const kIOMainPortDefault: mach_port_t = 0;
pub const kIOPMAssertionLevelOn: IOPMAssertionLevel = 255;
pub const kIOPMNullAssertionID: IOPMAssertionID = 0;
/// `kPMSetClamshellSleepState` from `IOPMLibDefs.h`.
pub const kPMSetClamshellSleepState: u32 = 12;

// ---------------------------------------------------------------------------------------
// CoreFoundation
// ---------------------------------------------------------------------------------------
pub type CFTypeRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFBooleanRef = *const c_void;
pub type CFNumberRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFMutableDictionaryRef = *mut c_void;
pub type CFArrayRef = *const c_void;
pub type CFTypeID = usize;
pub type CFIndex = c_long;
pub type CFStringEncoding = u32;
pub type CFNumberType = CFIndex;
pub type Boolean = u8;

pub const kCFStringEncodingUTF8: CFStringEncoding = 0x0800_0100;
pub const kCFNumberSInt32Type: CFNumberType = 3;
pub const kCFNumberSInt64Type: CFNumberType = 4;
pub const kCFNumberDoubleType: CFNumberType = 13;

#[repr(C)]
pub struct CFDictionaryKeyCallBacks {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct CFDictionaryValueCallBacks {
    _opaque: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFAllocatorDefault: CFAllocatorRef;
    pub static kCFBooleanTrue: CFBooleanRef;
    pub static kCFBooleanFalse: CFBooleanRef;
    pub static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    pub static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;

    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    pub fn CFBooleanGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetValue(b: CFBooleanRef) -> Boolean;
    pub fn CFNumberGetTypeID() -> CFTypeID;
    pub fn CFNumberGetValue(
        number: CFNumberRef,
        the_type: CFNumberType,
        value_ptr: *mut c_void,
    ) -> Boolean;
    pub fn CFNumberCreate(
        alloc: CFAllocatorRef,
        the_type: CFNumberType,
        value_ptr: *const c_void,
    ) -> CFNumberRef;
    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: CFStringEncoding,
    ) -> CFStringRef;
    pub fn CFStringGetCString(
        s: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: CFStringEncoding,
    ) -> Boolean;
    pub fn CFDictionaryGetTypeID() -> CFTypeID;
    pub fn CFDictionaryGetValue(dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    pub fn CFDictionaryCreate(
        alloc: CFAllocatorRef,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: CFIndex,
        key_callbacks: *const CFDictionaryKeyCallBacks,
        value_callbacks: *const CFDictionaryValueCallBacks,
    ) -> CFDictionaryRef;
    pub fn CFArrayGetTypeID() -> CFTypeID;
    pub fn CFArrayGetCount(array: CFArrayRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(array: CFArrayRef, idx: CFIndex) -> *const c_void;
}

// ---------------------------------------------------------------------------------------
// IOKit: services, registry, user clients, power management, power sources
// ---------------------------------------------------------------------------------------
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    pub fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    /// Consumes one reference to `matching`.
    pub fn IOServiceGetMatchingService(
        main_port: mach_port_t,
        matching: CFDictionaryRef,
    ) -> io_service_t;
    pub fn IOServiceOpen(
        service: io_service_t,
        owning_task: task_port_t,
        type_: u32,
        connect: *mut io_connect_t,
    ) -> kern_return_t;
    pub fn IOServiceClose(connect: io_connect_t) -> kern_return_t;
    pub fn IOObjectRelease(object: io_object_t) -> kern_return_t;
    pub fn IOConnectCallScalarMethod(
        connection: mach_port_t,
        selector: u32,
        input: *const u64,
        input_cnt: u32,
        output: *mut u64,
        output_cnt: *mut u32,
    ) -> kern_return_t;
    pub fn IORegistryEntryCreateCFProperty(
        entry: io_registry_entry_t,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        options: IOOptionBits,
    ) -> CFTypeRef;

    pub fn IOPMAssertionCreateWithProperties(
        properties: CFDictionaryRef,
        assertion_id: *mut IOPMAssertionID,
    ) -> IOReturn;
    pub fn IOPMAssertionCreateWithName(
        assertion_type: CFStringRef,
        level: IOPMAssertionLevel,
        name: CFStringRef,
        assertion_id: *mut IOPMAssertionID,
    ) -> IOReturn;
    pub fn IOPMAssertionSetProperty(
        id: IOPMAssertionID,
        property: CFStringRef,
        value: CFTypeRef,
    ) -> IOReturn;
    pub fn IOPMAssertionRelease(id: IOPMAssertionID) -> IOReturn;

    pub fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
    pub fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFArrayRef;
    /// Not a copy: owned by `blob`.
    pub fn IOPSGetPowerSourceDescription(blob: CFTypeRef, ps: CFTypeRef) -> CFDictionaryRef;
    /// Not a copy: owned by `snapshot`.
    pub fn IOPSGetProvidingPowerSourceType(snapshot: CFTypeRef) -> CFStringRef;
}

// ---------------------------------------------------------------------------------------
// libSystem extras not (or not reliably) exported by the `libc` crate
// ---------------------------------------------------------------------------------------
pub const NOTIFY_STATUS_OK: u32 = 0;
/// `kOSThermalNotificationPressureLevelName`.
pub const THERMAL_PRESSURE_NOTIFY_NAME: &core::ffi::CStr = c"com.apple.system.thermalpressurelevel";

unsafe extern "C" {
    pub static mach_task_self_: mach_port_t;

    /// `clockid_t` is a C enum (`u32`-sized) on Darwin.
    pub fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;

    pub fn notify_register_check(name: *const c_char, out_token: *mut c_int) -> u32;
    pub fn notify_get_state(token: c_int, state64: *mut u64) -> u32;
    pub fn notify_cancel(token: c_int) -> u32;

    pub fn arc4random_buf(buf: *mut c_void, nbytes: libc::size_t);
}

/// `mach_task_self()` is a macro over the `mach_task_self_` global.
///
/// # Safety
/// Reads a process-global initialised by libSystem before `main`.
#[inline]
pub unsafe fn mach_task_self() -> mach_port_t {
    unsafe { mach_task_self_ }
}
