//! Sound engine without contracts, which a caller on a real-time thread relies on

use std::{io, thread};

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
