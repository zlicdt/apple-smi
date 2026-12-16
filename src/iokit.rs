// SPDX-License-Identifier: MIT
/*
 * apple-smi: Apple Silicon System Management Interface
 * Copyright (C) 2026 zlicdt@ReSpringClipsNeko
 * iokit.rs
 * Read GPU frequency states via IOKit.
 */

use libc::{c_char, c_void};
use std::ptr::null;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFMutableDictionaryRef = *mut c_void;
type CFAllocatorRef = *const c_void;
type CFDataRef = *const c_void;
type CFTypeID = usize;
type CFIndex = isize;
type IoService = u32;
type IoIterator = u32;
type KernReturn = i32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;

    fn CFRelease(obj: CFTypeRef);
    fn CFGetTypeID(obj: CFTypeRef) -> CFTypeID;
    fn CFDataGetTypeID() -> CFTypeID;
    fn CFDataGetLength(data: CFDataRef) -> CFIndex;
    fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceNameMatching(name: *const c_char) -> CFMutableDictionaryRef;

    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: *mut c_void,
        existing: *mut IoIterator,
    ) -> KernReturn;

    fn IOIteratorNext(iterator: IoIterator) -> IoService;
    fn IOObjectRelease(object: IoService) -> KernReturn;

    fn IORegistryEntryCreateCFProperty(
        entry: IoService,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> CFTypeRef;
}

fn gpu_perf_states_mhz() -> Option<Vec<u32>> {
    unsafe {
        let matching = IOServiceNameMatching(c"sgx".as_ptr());
        if matching.is_null() {
            return None;
        }

        let mut iterator: IoIterator = 0;
        if IOServiceGetMatchingServices(0, matching, &mut iterator) != 0 {
            return None;
        }
        let service = IOIteratorNext(iterator);
        IOObjectRelease(iterator);
        if service == 0 {
            return None;
        }

        let key =
            CFStringCreateWithCString(null(), c"perf-states".as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if key.is_null() {
            IOObjectRelease(service);
            return None;
        }
        let property = IORegistryEntryCreateCFProperty(service, key, null(), 0);
        CFRelease(key);
        IOObjectRelease(service);
        if property.is_null() {
            return None;
        }
        if CFGetTypeID(property) != CFDataGetTypeID() {
            CFRelease(property);
            return None;
        }

        let len = CFDataGetLength(property);
        let ptr = CFDataGetBytePtr(property);
        let freqs = if len > 0 && len % 8 == 0 && !ptr.is_null() {
            let bytes = std::slice::from_raw_parts(ptr, len as usize);
            Some(
                bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|row| {
                        let hz = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
                        hz / 1_000_000
                    })
                    .collect(),
            )
        } else {
            None
        };
        CFRelease(property);

        freqs
    }
}

pub fn gpu_freq_mhz(residencies: &[i64]) -> Option<u32> {
    if residencies.is_empty() {
        return None;
    }
    let freqs = gpu_perf_states_mhz()?;
    if freqs.len() < residencies.len() {
        return None;
    }

    let mut total: u128 = 0;
    let mut weighted: u128 = 0;
    for (idx, &residency) in residencies.iter().enumerate().skip(1) {
        let ticks = u128::try_from(residency).ok()?;
        total += ticks;
        weighted += ticks * freqs[idx] as u128;
    }

    if total == 0 {
        return Some(0);
    }
    let mhz = (weighted + total / 2) / total;
    u32::try_from(mhz).ok()
}
