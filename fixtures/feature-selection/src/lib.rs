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

/// Holds its limit
#[cfg(feature = "budget")]
#[contract(effects(), no_alloc)]
pub fn filled(sample: u8, pixels: &mut [u8]) {
    pixels.fill(sample);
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
