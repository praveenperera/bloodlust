//! Reads packets on a thread with a small stack

use std::{hint::black_box, thread};

use bloodlust::contract;
use packet_codec::{PACKET, checksum, seal};

/// Sum of the readings in a packet, or nothing when it is damaged
///
/// The mask makes the readings of this sensor look random on the wire
#[contract(effects(), no_alloc(static), budget(stack = 256))]
fn decode(packet: &[u8; PACKET], mask: u8) -> Option<u32> {
    let sent = u32::from_le_bytes(*packet.last_chunk()?);
    if checksum(packet) != sent {
        return None;
    }
    let mut readings = *packet;
    for reading in &mut readings {
        *reading ^= mask;
    }
    // the optimizer must keep the array on the stack, as it would for a longer function
    let readings = black_box(&mut readings);

    readings
        .iter()
        .take(PACKET - 4)
        .map(|reading| Some(u32::from(*reading)))
        .sum()
}

fn main() {
    let packet = seal([3 ^ 0x5a; PACKET - 4]);
    let reader = thread::Builder::new().stack_size(64 * 1024);
    let sum = reader
        .spawn(move || decode(&packet, 0x5a))
        .expect("a thread for the reader")
        .join()
        .expect("the reader does not panic");
    assert_eq!(sum, Some(84));
    println!("sum {}", sum.unwrap_or_default());
}
