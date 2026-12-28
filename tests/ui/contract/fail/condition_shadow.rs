use bloodlust::contract;

extern crate self as core;
pub mod primitive { pub use super::u32; }
#[allow(non_camel_case_types)]
#[derive(Clone,Copy,PartialOrd,PartialEq)]
pub struct u32(i32);

#[contract(requires(a == a))]
fn control(a: i32) -> i32 { a }

#[cfg(feature = "broken")]
#[contract(requires(a == a))]
fn broken(a: u32) -> u32 { //~ a => mismatched types
    a
}

fn main() { assert_eq!(control(2), 2); }
