//! Library half of the program
#![forbid(unsafe_code)]

use std::hint::black_box;

/// Small enough that every call to it disappears
#[entry]
pub fn end(n: u16) -> u16 {
    inner::add(n)
}

mod inner {
    #[inline(always)]
    pub fn add(n: u16) -> u16 {
        n.wrapping_add(7)
    }
}

/// Needs 64 bytes and no call
#[entry]
#[inline(never)]
pub fn leaf(n: u8) -> u8 {
    let words = [u64::from(n); 8];
    black_box(&words)[3] as u8
}

/// Has no caller, so only the request keeps it
struct Unused;

impl Unused {
    #[entry]
    #[expect(dead_code)]
    fn never(&self, n: u32) -> u32 {
        n.rotate_left(3) ^ 0x5bd1_e995
    }
}
