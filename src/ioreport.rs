// SPDX-License-Identifier: MIT
/*
 * apple-smi: Apple Silicon System Management Interface
 * Copyright (C) 2026 zlicdt@ReSpringClipsNeko
 * ioreport.rs
 * Fetch GPU power and performance state via IOReport private API.
 */

use crate::iokit;
use anyhow::{Result, anyhow};
use libc::c_void;
use std::{
    ffi::{CStr, CString},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

// ---- Minimal CoreFoundation types ----
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFMutableDictionaryRef = *mut c_void;
type CFArrayRef = *const c_void;
type CFAllocatorRef = *const c_void;
type IOReportSubscriptionRef = *mut c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;

    fn CFRelease(obj: CFTypeRef);

    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const i8,
        encoding: u32,
    ) -> CFStringRef;

    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut i8,
        buffer_size: isize,
        encoding: u32,
    ) -> i32;

    fn CFDictionaryGetValue(dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFDictionaryGetCount(dict: CFDictionaryRef) -> isize;
    fn CFDictionaryCreateMutableCopy(
        alloc: CFAllocatorRef,
        capacity: isize,
        dict: CFDictionaryRef,
    ) -> CFMutableDictionaryRef;

    fn CFArrayGetCount(array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFArrayRef, idx: isize) -> *const c_void;
}

// ---- IOReport (private API) ----
#[link(name = "IOReport", kind = "dylib")]
unsafe extern "C" {
    fn IOReportCopyChannelsInGroup(
        group: CFStringRef,
        subgroup: CFStringRef,
        a: u64,
        b: u64,
        c: u64,
    ) -> CFDictionaryRef;

    fn IOReportCreateSubscription(
        a: *const c_void,
        b: CFMutableDictionaryRef,
        c: *mut CFMutableDictionaryRef,
        d: u64,
        e: CFTypeRef,
    ) -> IOReportSubscriptionRef;

    fn IOReportCreateSamples(
        subs: IOReportSubscriptionRef,
        channels: CFMutableDictionaryRef,
        a: CFTypeRef,
    ) -> CFDictionaryRef;

    fn IOReportCreateSamplesDelta(
        s1: CFDictionaryRef,
        s2: CFDictionaryRef,
        a: CFTypeRef,
    ) -> CFDictionaryRef;

    fn IOReportChannelGetChannelName(chan: CFDictionaryRef) -> CFStringRef;
    fn IOReportChannelGetUnitLabel(chan: CFDictionaryRef) -> CFStringRef;

    fn IOReportSimpleGetIntegerValue(chan: CFDictionaryRef, idx: i32) -> i64;

    fn IOReportStateGetCount(chan: CFDictionaryRef) -> i32;
    fn IOReportStateGetResidency(chan: CFDictionaryRef, idx: i32) -> i64;
}

fn cfstr(s: &str) -> Result<CFStringRef> {
    let c = CString::new(s)?;
    let r = unsafe {
        CFStringCreateWithCString(kCFAllocatorDefault, c.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    };
    if r.is_null() {
        Err(anyhow!("CFStringCreateWithCString failed for {s}"))
    } else {
        Ok(r)
    }
}

fn from_cfstr(s: CFStringRef) -> String {
    if s.is_null() {
        return String::new();
    }
    unsafe {
        let mut buf = vec![0i8; 256];
        let ok = CFStringGetCString(
            s,
            buf.as_mut_ptr(),
            buf.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        );
        if ok == 0 {
            return String::new();
        }
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().to_string()
    }
}

fn dict_get(dict: CFDictionaryRef, key: &str) -> Option<*const c_void> {
    let k = cfstr(key).ok()?;
    let v = unsafe { CFDictionaryGetValue(dict, k) };
    unsafe { CFRelease(k as CFTypeRef) };
    if v.is_null() { None } else { Some(v) }
}

fn energy_delta_to_watts(energy_delta: f32, unit: &str, dt_ms: u64) -> Result<f32> {
    // P(W) = E(J) / t(s)
    let per_sec = energy_delta / (dt_ms as f32 / 1000.0);
    match unit.trim() {
        "mJ" => Ok(per_sec / 1e3),
        "uJ" => Ok(per_sec / 1e6),
        "nJ" => Ok(per_sec / 1e9),
        other => Err(anyhow!("Unknown energy unit: {other}")),
    }
}

fn copy_channels(group: &str, subgroup: Option<&str>) -> Result<CFMutableDictionaryRef> {
    let group_cf = cfstr(group)?;
    let subgroup_cf = match subgroup {
        Some(s) => Some(cfstr(s)?),
        None => None,
    };

    let channels =
        unsafe { IOReportCopyChannelsInGroup(group_cf, subgroup_cf.unwrap_or(null()), 0, 0, 0) };
    unsafe {
        CFRelease(group_cf as CFTypeRef);
        if let Some(s) = subgroup_cf {
            CFRelease(s as CFTypeRef);
        }
    }
    if channels.is_null() {
        return Err(anyhow!("IOReportCopyChannelsInGroup(\"{group}\") failed"));
    }

    let count = unsafe { CFDictionaryGetCount(channels) };
    let mutable = unsafe { CFDictionaryCreateMutableCopy(kCFAllocatorDefault, count, channels) };
    unsafe { CFRelease(channels as CFTypeRef) };
    if mutable.is_null() {
        return Err(anyhow!("CFDictionaryCreateMutableCopy failed"));
    }
    Ok(mutable)
}

struct Sampler {
    subs: IOReportSubscriptionRef,
    chan: CFMutableDictionaryRef,
    prev: (CFDictionaryRef, Instant),
}

impl Sampler {
    fn new(group: &str, subgroup: Option<&str>) -> Result<Self> {
        let chan = copy_channels(group, subgroup)?;
        let mut subbed: CFMutableDictionaryRef = null_mut();
        let subs = unsafe { IOReportCreateSubscription(null(), chan, &mut subbed, 0, null()) };
        unsafe {
            if !subbed.is_null() {
                CFRelease(subbed as CFTypeRef);
            }
        }
        if subs.is_null() {
            unsafe { CFRelease(chan as CFTypeRef) };
            return Err(anyhow!("IOReportCreateSubscription failed"));
        }

        let sample = unsafe { IOReportCreateSamples(subs, chan, null()) };
        Ok(Self {
            subs,
            chan,
            prev: (sample, Instant::now()),
        })
    }

    fn delta_now(&mut self) -> Option<(CFDictionaryRef, u64)> {
        let next = unsafe {
            (
                IOReportCreateSamples(self.subs, self.chan, null()),
                Instant::now(),
            )
        };
        let dt_ms = next.1.duration_since(self.prev.1).as_millis().max(1) as u64;
        let delta = unsafe { IOReportCreateSamplesDelta(self.prev.0, next.0, null()) };
        unsafe {
            if !self.prev.0.is_null() {
                CFRelease(self.prev.0 as CFTypeRef);
            }
        }
        self.prev = next;
        if delta.is_null() {
            None
        } else {
            Some((delta, dt_ms))
        }
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        unsafe {
            if !self.prev.0.is_null() {
                CFRelease(self.prev.0 as CFTypeRef);
            }
            if !self.chan.is_null() {
                CFRelease(self.chan as CFTypeRef);
            }
            if !self.subs.is_null() {
                CFRelease(self.subs as CFTypeRef);
            }
        }
    }
}

fn slice_gpu_power_w(delta: CFDictionaryRef, dt_ms: u64) -> Result<Option<f32>> {
    let Some(channels) = dict_get(delta, "IOReportChannels") else {
        return Ok(None);
    };
    let arr = channels as CFArrayRef;
    let n = unsafe { CFArrayGetCount(arr) };
    let mut watts = 0.0f32;
    let mut found = false;
    for i in 0..n {
        let channel = unsafe { CFArrayGetValueAtIndex(arr, i) } as CFDictionaryRef;
        if channel.is_null() {
            continue;
        }
        let name = from_cfstr(unsafe { IOReportChannelGetChannelName(channel) });
        if name != "GPU Energy" && !name.ends_with("GPU Energy") {
            continue;
        }
        let unit = from_cfstr(unsafe { IOReportChannelGetUnitLabel(channel) });
        let value = unsafe { IOReportSimpleGetIntegerValue(channel, 0) } as f32;
        watts += energy_delta_to_watts(value, &unit, dt_ms)?;
        found = true;
    }
    Ok(found.then_some(watts))
}

fn add_state_residencies(delta: CFDictionaryRef, totals: &mut Vec<i64>) {
    let Some(channels) = dict_get(delta, "IOReportChannels") else {
        return;
    };
    let arr = channels as CFArrayRef;
    if unsafe { CFArrayGetCount(arr) } == 0 {
        return;
    }
    let channel = unsafe { CFArrayGetValueAtIndex(arr, 0) } as CFDictionaryRef;
    if channel.is_null() {
        return;
    }
    let count = unsafe { IOReportStateGetCount(channel) };
    if count <= 0 {
        return;
    }
    let count = count as usize;
    if totals.len() < count {
        totals.resize(count, 0);
    }
    for (idx, total) in totals.iter_mut().enumerate().skip(1) {
        *total += unsafe { IOReportStateGetResidency(channel, idx as i32) };
    }
}

#[derive(Default)]
pub struct GpuStats {
    pub power_w: Option<f32>,
    pub perf_state: Option<usize>,
    pub freq_mhz: Option<u32>,
}

pub fn sample_gpu_stats(window_ms: u64) -> Result<GpuStats> {
    let slices = 4;
    let step = window_ms / slices as u64;
    let mut power = Sampler::new("Energy Model", None)?;
    let mut state = Sampler::new("GPU Stats", Some("GPU Performance States"))?;

    let mut acc_watts = 0.0f32;
    let mut got_power = false;
    let mut residencies: Vec<i64> = Vec::new();

    for _ in 0..slices {
        std::thread::sleep(Duration::from_millis(step));

        if let Some((delta, dt_ms)) = power.delta_now() {
            let watts = slice_gpu_power_w(delta, dt_ms);
            unsafe { CFRelease(delta as CFTypeRef) };
            if let Some(w) = watts? {
                acc_watts += w;
                got_power = true;
            }
        }

        if let Some((delta, _)) = state.delta_now() {
            add_state_residencies(delta, &mut residencies);
            unsafe { CFRelease(delta as CFTypeRef) };
        }
    }

    let perf_state = if residencies.is_empty() {
        None
    } else {
        let mut best = (0usize, 0i64);
        for (idx, &residency) in residencies.iter().enumerate() {
            if residency > best.1 {
                best = (idx, residency);
            }
        }
        Some(best.0)
    };

    Ok(GpuStats {
        power_w: got_power.then(|| acc_watts / slices as f32),
        perf_state,
        freq_mhz: iokit::gpu_freq_mhz(&residencies),
    })
}
