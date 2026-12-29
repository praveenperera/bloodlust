//! Smallest complete consumer: one frame, one clock read and one bounded copy

use std::time::Instant;

use bloodlust::contract;

#[contract(effects(), no_alloc)]
fn draw(sample: u8, pixels: &mut [u8; 4]) {
    pixels[0] = shade(sample);
    pixels[1] = 7;
    pixels[2] = 3;
    pixels[3] = 255;
}

fn shade(t: u8) -> u8 {
    t ^ 0x55
}

#[contract(effects(clock))]
fn host_time() -> Instant {
    Instant::now()
}

#[contract(effects(), budget(allocations = 1, copies = 1))]
fn copy_frame(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

fn main() {
    let mut pixels = [0; 4];
    draw(2, &mut pixels);
    assert_eq!(pixels, [87, 7, 3, 255]);
    assert_eq!(copy_frame(&pixels), pixels);

    let _sampled = host_time();
}
