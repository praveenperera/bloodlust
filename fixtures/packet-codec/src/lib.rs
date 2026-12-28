//! Packets of a sensor whose tasks run on small stacks

use bloodlust::contract;

/// Bytes of one packet, where the last four are the checksum of the others
pub const PACKET: usize = 32;

/// Computes the checksum of the first 28 bytes
#[contract(effects(), no_alloc(static), budget(stack = 64))]
pub fn checksum(packet: &[u8; PACKET]) -> u32 {
    let (body, _) = packet.split_last_chunk::<4>().unwrap_or((packet, &[0; 4]));
    let mut hash = 0x811c_9dc5_u32;
    for byte in body {
        hash = (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
    }

    hash
}

/// Appends the checksum to 28 bytes
pub fn seal(body: [u8; PACKET - 4]) -> [u8; PACKET] {
    let mut packet = [0; PACKET];
    packet[..PACKET - 4].copy_from_slice(&body);
    let checksum = checksum(&packet).to_le_bytes();
    packet[PACKET - 4..].copy_from_slice(&checksum);

    packet
}
