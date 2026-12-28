//! Ordinary functions, each with the reason why its stack use is known or unknown

#![allow(unconditional_recursion)]

use std::{hint::black_box, mem::MaybeUninit};

/// Needs nothing, so the call becomes a jump
#[entry]
#[inline(never)]
fn tail(n: u64) -> u64 {
    leaf(n.wrapping_mul(3))
}

/// Uses the space below the stack pointer, which the frame record does not show
#[entry]
#[inline(never)]
fn leaf(n: u64) -> u64 {
    let bytes = [n as u8; 64];
    u64::from(black_box(&bytes)[3])
}

#[entry]
#[inline(never)]
fn nested(n: u64) -> u64 {
    let local = [n as u8; 32];
    leaf(n) ^ u64::from(black_box(&local)[2])
}

/// Alignment that depends on the caller
#[entry]
#[inline(never)]
fn aligned(n: u64) -> u64 {
    #[repr(align(256))]
    struct Block([u8; 64]);
    u64::from(black_box(&Block([n as u8; 64])).0[3])
}

/// Touches each page of its frame in a fixed sequence or in a loop
#[entry]
#[inline(never)]
fn probed(n: u64) -> u64 {
    let mut words = [MaybeUninit::<u64>::uninit(); 1300];
    words[(n % 1300) as usize].write(n);
    black_box(&words);
    n
}

#[entry]
#[inline(never)]
fn probed_in_a_loop(n: u64) -> u64 {
    let mut words = [MaybeUninit::<u64>::uninit(); 13000];
    words[(n % 13000) as usize].write(n);
    black_box(&words);
    n
}

/// Fills its frame through the C library, although the source calls nothing
#[entry]
#[inline(never)]
fn filled(n: u64) -> u64 {
    let bytes = [n as u8; 8192];
    u64::from(black_box(&bytes)[3])
}

#[entry]
#[inline(never)]
fn recursive(n: u64) -> u64 {
    if n % 8 == 0 {
        0
    } else {
        black_box(recursive(n - 1)).wrapping_add(n)
    }
}

#[entry]
#[inline(never)]
fn even(n: u64) -> u64 {
    if n % 16 == 0 {
        1
    } else {
        black_box(odd(n - 1))
    }
}

#[entry]
#[inline(never)]
fn odd(n: u64) -> u64 {
    if n % 16 == 0 {
        0
    } else {
        black_box(even(n - 1))
    }
}

type Function = fn(u64) -> u64;

/// Each target is known, and the deepest one is not the first
static TARGETS: [Function; 3] = [tail, nested, leaf];

#[entry]
#[inline(never)]
fn one_of_three(n: u64) -> u64 {
    TARGETS[(n % 3) as usize](n) ^ 1
}

/// The same call, but the target can change while the program runs
static mut TARGET: Function = leaf;

#[entry]
#[inline(never)]
fn replaced_target(n: u64) -> u64 {
    // SAFETY: the program has one thread
    unsafe { TARGET(n) ^ 1 }
}

#[entry]
#[inline(never)]
fn dynamic(n: u64) -> u64 {
    let value: &dyn Fn(u64) -> u64 = if black_box(n) % 2 == 0 {
        &|n| leaf(n)
    } else {
        &|n| nested(n)
    };
    black_box(value)(n) ^ 1
}

/// Compiles to a jump table
#[entry]
#[inline(never)]
fn selected(n: u64) -> u64 {
    match n % 8 {
        0 => leaf(n) + 1,
        1 => nested(n) + 7,
        2 => aligned(n) + 5,
        3 => tail(n) * 9,
        4 => n * 3,
        5 => n ^ 0x55,
        6 => leaf(n * 5) ^ 3,
        _ => nested(n ^ 9) ^ n,
    }
}

#[entry]
#[inline(never)]
fn panics(n: u64) -> u64 {
    [1, 2, 3][n as usize % 5]
}

#[entry]
#[inline(never)]
fn library(n: u64) -> u64 {
    unsafe extern "C" {
        safe fn getpagesize() -> i32;
    }
    getpagesize() as u64 ^ n
}

fn main() {
    let entries: [(&str, measure::Entry); 16] = [
        ("tail", tail),
        ("leaf", leaf),
        ("nested", nested),
        ("aligned", aligned),
        ("probed", probed),
        ("probed_in_a_loop", probed_in_a_loop),
        ("filled", filled),
        ("recursive", recursive),
        ("even", even),
        ("odd", odd),
        ("one_of_three", one_of_three),
        ("replaced_target", replaced_target),
        ("dynamic", dynamic),
        ("selected", selected),
        ("library", library),
        // the calls that panic would need a handler
        ("panics", |n| panics(n * 5)),
    ];
    // SAFETY: the program has one thread
    unsafe { TARGET = black_box(nested) };
    measure::all(&entries, &[0, 1, 2, 3, 4, 5, 6, 7, 1000]);
}
