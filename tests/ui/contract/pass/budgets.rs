//! Every budget form keeps the signature of its function

use bloodlust::contract;

#[contract(effects(), budget(allocations = 4))]
fn requests(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

#[contract(effects(), budget(bytes = 4096))]
fn bytes(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

#[contract(effects(), budget(allocations = 4, bytes = 4_096))]
fn both(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

#[contract(effects(), no_alloc)]
fn zero(pixels: &mut [u8; 4]) {
    pixels[0] = 87;
}

#[contract(effects(), budget(allocations = 0, bytes = 0))]
fn zero_budget(pixels: &mut [u8; 4]) {
    pixels[0] = 87;
}

#[contract(
    effects(),
    budget(allocations = 18446744073709551615, bytes = 18446744073709551615)
)]
fn maximum() {}

fn main() {
    // naming a function checks its signature without needing a prepared thread
    let _: [fn(&[u8]) -> Vec<u8>; 3] = [requests, bytes, both];
    let _: [fn(&mut [u8; 4]); 2] = [zero, zero_budget];
    let _: fn() = maximum;
}
