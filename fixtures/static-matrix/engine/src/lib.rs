//! Sound engine without contracts, which a caller on a real-time thread relies on

use std::{
    io,
    sync::atomic::{AtomicU32, Ordering},
    thread,
};

/// Mixes one voice into a buffer
#[inline(never)]
pub fn mix(out: &mut [f32], voice: &[f32], gain: f32) {
    for (sample, voice) in out.iter_mut().zip(voice) {
        *sample += voice * gain;
    }
}

/// Loads a preset two calls further down
#[inline(never)]
pub fn preset(path: &str) -> io::Result<Vec<u8>> {
    load(path)
}

fn load(path: &str) -> io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// Sleeps when it goes out of scope, although nothing in its name says so
pub struct Tail;

impl Drop for Tail {
    fn drop(&mut self) {
        thread::park();
    }
}

static VOICES: AtomicU32 = AtomicU32::new(0);

/// Numbers voices in the order in which all threads ask for them
#[inline(never)]
pub fn voice_id() -> u32 {
    VOICES.fetch_add(1, Ordering::Relaxed)
}

/// Tells two buffers apart by their addresses
pub fn is_same<T: ?Sized>(left: &T, right: &T) -> bool {
    std::ptr::eq(left, right)
}

/// Shows the memory of a value, also the bytes that belong to no field
///
/// # Safety
///
/// The type must have no byte without a value
pub unsafe fn bytes_of<T>(value: &T) -> &[u8] {
    // SAFETY: the caller promises that every byte has a value
    unsafe { std::slice::from_raw_parts(std::ptr::from_ref(value).cast(), size_of::<T>()) }
}

/// Reads a sample from somewhere
pub trait Source {
    /// Returns the sample
    fn read(&self) -> u32;
}

/// Source that numbers its samples
pub struct Counter;

impl Source for Counter {
    fn read(&self) -> u32 {
        voice_id()
    }
}

/// Takes a number when it goes out of scope
pub struct Numbered;

impl Drop for Numbered {
    fn drop(&mut self) {
        voice_id();
    }
}
