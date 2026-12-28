#![deny(
    unused_qualifications,
    trivial_numeric_casts,
    trivial_casts,
    rust_2018_idioms,
    unused_import_braces,
    unused_lifetimes,
    single_use_lifetimes,
    unused_results
)]

use bloodlust::contract;

#[contract(requires(n < 9 && xs.len() > 0), ensures(|r| u32::from(n) + 1 == r))]
#[requires_fn(valid)]
fn next(n: u8, xs: &[u8]) -> u32 {
    u32::from(n) + u32::from(xs[0])
}

#[contract(requires(x < 111u128), ensures(|r| r == x))]
fn wide(x: u128) -> u128 {
    x
}

fn main() {
    assert_eq!(wide(110), 110);
    assert!(valid(8, &[1]));
    assert_eq!(next(8, &[1]), 9);
}
