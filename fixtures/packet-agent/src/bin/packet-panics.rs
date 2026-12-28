//! Contracts with `no_panic`, where only some hold in the finished program

use std::{alloc::System, hint::black_box};

use bloodlust::{Counting, contract};
use packet_codec::{PACKET, checksum, seal};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

/// Handles every packet and every position, and also fits on a small stack
#[contract(effects(), no_alloc(static), budget(stack = 256), no_panic)]
fn reading(packet: &[u8; PACKET], index: usize) -> Option<u8> {
    let is_whole = packet.last_chunk() == Some(&checksum(packet).to_le_bytes());

    is_whole.then(|| packet.get(index).copied())?
}

/// Calls itself once per byte, which has no bound for the stack but no panic either
#[contract(effects(), no_alloc(static), no_panic)]
fn recursive(bytes: &[u8]) -> u32 {
    match bytes {
        [] => 0,
        [first, rest @ ..] => u32::from(*first).wrapping_add(black_box(recursive(rest))),
    }
}

/// Panics for a position after the packet
#[contract(effects(), no_alloc(static), no_panic)]
fn indexed(packet: &[u8; PACKET], index: usize) -> u8 {
    packet[index]
}

/// Can call anything that has this signature
#[contract(effects(), no_alloc(static), no_panic)]
fn through_pointer(packet: &[u8; PACKET], step: fn(u8) -> u8) -> u8 {
    step(packet[0])
}

/// Has a guard at run time, and the guard can panic
#[contract(effects(), no_alloc, no_panic)]
fn guarded(packet: &[u8; PACKET]) -> u32 {
    checksum(packet)
}

fn main() {
    bloodlust::prepare_thread().expect("a meter for the guard");
    let packet = black_box(seal([3; PACKET - 4]));
    println!(
        "{:?} {} {} {} {}",
        reading(&packet, black_box(40)),
        recursive(&packet),
        indexed(&packet, black_box(1)),
        through_pointer(&packet, black_box(u8::reverse_bits)),
        guarded(&packet),
    );
}
