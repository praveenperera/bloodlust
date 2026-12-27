//! Contracts on a library with only some of its features

use std::time::Instant;

use bloodlust::contract;

/// Uses no service
#[contract(effects())]
pub fn doubled(sample: u8) -> u8 {
    sample.wrapping_mul(2)
}

/// Declares no service, but reads the clock in a helper
#[contract(effects())]
pub fn stamped(sample: u8) -> u8 {
    sample ^ jitter()
}

fn jitter() -> u8 {
    Instant::now().elapsed().subsec_micros() as u8
}

/// Writes to the caller's storage without a guard
#[contract(effects(), no_alloc(static))]
pub fn fill_static(sample: u8, pixels: &mut [u8]) {
    pixels.fill(sample);
}

/// Requests heap storage without a guard
#[contract(effects(), no_alloc(static))]
pub fn copy_static(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

/// Calls a function that the checker cannot resolve
#[contract(effects(), no_alloc(static))]
pub fn indirect(shade: fn(u32) -> u32, value: u32) -> u32 {
    shade(value)
}

/// Uses fixed storage but can abort when the buffer is full
#[cfg(feature = "everything")]
#[contract(effects(), no_alloc(static))]
pub fn buffered(storage: &bloodlust::Scratch<'_>, sample: u8) -> u8 {
    let mut pixels = Vec::with_capacity_in(1, storage);
    pixels.push(sample);
    pixels[0]
}

/// Holds its limit
#[cfg(feature = "budget")]
#[contract(effects(), no_alloc)]
pub fn filled(sample: u8, pixels: &mut [u8]) {
    fill_static(sample, pixels);
}

/// Calls a guarded function which in turn calls a checker-only function
#[cfg(feature = "budget")]
#[contract(effects(), no_alloc(static))]
pub fn outer(sample: u8, pixels: &mut [u8]) {
    filled(sample, pixels);
}

/// Can break its limit
#[cfg(feature = "budget")]
#[contract(effects(), no_alloc)]
pub fn copied(pixels: &[u8]) -> Vec<u8> {
    pixels.to_vec()
}

/// Needs the `budget` feature of the library
#[cfg(feature = "unguarded")]
#[contract(effects(), no_alloc)]
pub fn unguarded() {}
