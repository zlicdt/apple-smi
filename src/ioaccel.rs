// SPDX-License-Identifier: MIT
/*
 * apple-smi: Apple Silicon System Management Interface
 * Copyright (C) 2026 zlicdt@ReSpringClipsNeko
 * ioaccel.rs
 * Read GPU utilization from IOAccelerator's PerformanceStatistics.
 *
 */

use anyhow::Result;
use libc::{c_char, c_void};
use std::ffi::CString;
use std::ptr;

pub struct UtilsInfo {
    pub util: Option<u32>,
}

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFMutableDictionaryRef = *mut c_void;
type CFAllocatorRef = *const c_void;
type CFNumberRef = *const c_void;
type CFTypeID = usize;
type Boolean = u8;
type KernReturn = i32;
type IoService = u32;
type IoObject = u32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
// CFNumberType::kCFNumberSInt32Type
const K_CF_NUMBER_SINT32_TYPE: i32 = 3;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFDictionaryGetValue(dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: CFNumberRef, the_type: i32, value_ptr: *mut c_void) -> Boolean;
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    fn IOServiceGetMatchingService(main_port: u32, matching: CFDictionaryRef) -> IoService;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> CFTypeRef;
    fn IOObjectRelease(object: IoObject) -> KernReturn;
}

unsafe fn cfstring(s: &str) -> Option<CFStringRef> {
    let c_str = CString::new(s).ok()?;
    let string = unsafe {
        CFStringCreateWithCString(ptr::null(), c_str.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    };
    (!string.is_null()).then_some(string)
}

pub fn gpu_utilization() -> Result<UtilsInfo> {
    unsafe {
        // IOServiceGetMatchingService consumes the matching dictionary, so it
        // must not be released here even when no service is found.
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return Ok(UtilsInfo { util: None });
        }
        let service = IOServiceGetMatchingService(0, matching as CFDictionaryRef);
        if service == 0 {
            return Ok(UtilsInfo { util: None });
        }

        let stats_key = cfstring("PerformanceStatistics");
        let util_key = cfstring("Device Utilization %");
        let mut utilization = None;

        if let (Some(stats_key), Some(util_key)) = (stats_key, util_key) {
            let stats = IORegistryEntryCreateCFProperty(service, stats_key, ptr::null(), 0);
            if !stats.is_null() {
                if CFGetTypeID(stats) == CFDictionaryGetTypeID() {
                    let value = CFDictionaryGetValue(stats, util_key);
                    if !value.is_null() && CFGetTypeID(value) == CFNumberGetTypeID() {
                        let mut raw: i32 = 0;
                        let ok = CFNumberGetValue(
                            value,
                            K_CF_NUMBER_SINT32_TYPE,
                            &mut raw as *mut i32 as *mut c_void,
                        );
                        if ok != 0 {
                            utilization = u32::try_from(raw).ok();
                        }
                    }
                }
                CFRelease(stats);
            }
        }

        if let Some(key) = stats_key {
            CFRelease(key);
        }
        if let Some(key) = util_key {
            CFRelease(key);
        }
        IOObjectRelease(service);

        Ok(UtilsInfo { util: utilization })
    }
}
