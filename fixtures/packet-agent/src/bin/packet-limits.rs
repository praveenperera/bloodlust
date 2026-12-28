//! Contracts whose stack limit does not hold, or cannot be judged

use std::{alloc::System, hint::black_box};

use bloodlust::{Counting, contract};
use packet_codec::{PACKET, checksum, seal};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

/// Fits, next to the others in the same file
#[contract(effects(), no_alloc(static), budget(stack = 128))]
fn fits(packet: &[u8; PACKET]) -> u32 {
    checksum(packet)
}

/// Needs more than its limit for a window of the readings
#[contract(effects(), no_alloc(static), budget(stack = 64))]
fn oversized(packet: &[u8; PACKET]) -> u32 {
    let mut window = [0_u32; PACKET];
    for (slot, byte) in black_box(&mut window).iter_mut().zip(packet) {
        *slot = u32::from(*byte);
    }

    black_box(&window).iter().sum()
}

/// Clears so many bytes that the compiler calls the C library
#[contract(effects(), no_alloc(static), budget(stack = 8192))]
fn cleared() -> u8 {
    let mut block = [0; 4096];

    black_box(&mut block)[7]
}

/// Can call anything that has this signature
#[contract(effects(), no_alloc(static), budget(stack = 512))]
fn through_pointer(packet: &[u8; PACKET], step: fn(u8) -> u8) -> u8 {
    step(packet[0])
}

/// Can panic, so the panic handler belongs to it
#[contract(effects(), no_alloc(static), budget(stack = 512))]
fn indexed(packet: &[u8; PACKET], index: usize) -> u8 {
    packet[index]
}

/// Calls itself once per byte
#[contract(effects(), no_alloc(static), budget(stack = 512))]
fn recursive(bytes: &[u8]) -> u32 {
    match bytes {
        [] => 0,
        [first, rest @ ..] => u32::from(*first) + black_box(recursive(rest)),
    }
}

/// Has a guard at run time, and the guard can panic
#[contract(effects(), no_alloc, budget(stack = 512))]
fn guarded(packet: &[u8; PACKET]) -> u32 {
    checksum(packet)
}

fn main() {
    bloodlust::prepare_thread().expect("a meter for the guard");
    let packet = black_box(seal([3; PACKET - 4]));
    println!(
        "{} {} {} {} {} {} {}",
        fits(&packet),
        oversized(&packet),
        cleared(),
        through_pointer(&packet, black_box(u8::reverse_bits)),
        indexed(&packet, black_box(1)),
        recursive(&packet),
        guarded(&packet),
    );
}
