//! Allocation-free conversion helpers for the 64-bit processing path.
//!
//! The converting [`Plugin::process_f64`] default reuses the caller's f64
//! allocation as the f32 workspace: samples are converted towards the front
//! of the same allocation before the f32 call and expanded back afterwards.
//! No heap scratch is needed. The helper is public only so wrappers in other
//! crates can fall back to their f32 path; it is not part of the frozen API.
//!
//! # Why this module allows unsafe
//!
//! `openplugin-core` denies unsafe code as a rule. This module is the one
//! documented exception, because converting a whole f64 block without
//! preparing scratch for every plug-in means reinterpreting the caller's
//! allocation as f32 for the duration of the f32 call. The references to the
//! f64 slices are moved out of the caller's slice before the f32 views are
//! made and put back afterwards, so no two mutable references live over the
//! same bytes; the raw pointers keep the allocation's provenance. `f64` is at
//! least as aligned as `f32`, an f64 slice of `n` samples has room for `n`
//! f32 samples, and every access stays inside that allocation.
#![allow(unsafe_code)]

use crate::{Plugin, MAX_AUDIO_CHANNELS};

/// Converts `frames` f64 samples starting at `ptr` to f32 at the front of the
/// same allocation. Each f64 sample is read before its f32 result is written,
/// and the write never reaches a sample not yet read.
unsafe fn f64_to_f32_in_place(ptr: *mut f64, frames: usize) {
    for i in 0..frames {
        let sample = unsafe { ptr.add(i).read() };
        unsafe { (ptr as *mut f32).add(i).write(sample as f32) };
    }
}

/// Expands `frames` f32 samples from the front of the allocation back to f64.
/// Walks backwards so a f64 write never covers an f32 sample not yet read.
unsafe fn f32_to_f64_in_place(ptr: *mut f64, frames: usize) {
    for i in (0..frames).rev() {
        let sample = unsafe { (ptr as *const f32).add(i).read() };
        unsafe { ptr.add(i).write(f64::from(sample)) };
    }
}

fn shortest(channels: &[&mut [f64]]) -> usize {
    channels.iter().map(|channel| channel.len()).min().unwrap_or(0)
}

/// Runs `plugin`'s f32 [`Plugin::process`] for an f64 block, converting in
/// place. `frames` is clamped to the shortest channel so the conversion never
/// steps outside a caller's slice; at most [`MAX_AUDIO_CHANNELS`] channels are
/// converted and passed on.
pub fn process_via_f32<P: Plugin + ?Sized>(plugin: &mut P, io: &mut [&mut [f64]], frames: usize) {
    let frames = frames.min(shortest(io));
    let len = io.len().min(MAX_AUDIO_CHANNELS);
    let mut ptrs = [std::ptr::null_mut::<f64>(); MAX_AUDIO_CHANNELS];
    let mut lens = [0usize; MAX_AUDIO_CHANNELS];
    let mut converted: [&mut [f32]; MAX_AUDIO_CHANNELS] = std::array::from_fn(|_| Default::default());
    for i in 0..len {
        // Move the f64 reference out before the f32 view exists, so the two
        // never alias as live references. The allocation stays alive in the
        // caller, and the raw pointer carries its provenance.
        let original = std::mem::take(&mut io[i]);
        lens[i] = original.len();
        let ptr = original.as_mut_ptr();
        ptrs[i] = ptr;
        // SAFETY: `frames <= lens[i]` (clamped above), so the f32 window is
        // inside the f64 allocation and both conversions stay in bounds.
        unsafe {
            f64_to_f32_in_place(ptr, frames);
            converted[i] = std::slice::from_raw_parts_mut(ptr as *mut f32, frames);
        }
    }
    plugin.process(&mut converted[..len], frames);
    for i in 0..len {
        // SAFETY: the same pointers and lengths as above; the plug-in's f32
        // views are gone by now.
        unsafe {
            f32_to_f64_in_place(ptrs[i], frames);
            io[i] = std::slice::from_raw_parts_mut(ptrs[i], lens[i]);
        }
    }
}
