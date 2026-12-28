use bloodlust::contract;

#[contract(requires(n > 0))]
fn control(n: u8) -> u8 { n }

#[cfg(feature = "broken")]
#[contract(requires(n > 0))] //~ n => use a named integer or bool parameter, or `slice.len()` on a shared slice
fn broken<T: PartialOrd<u8>>(n: T) -> T { n }

fn main() { assert_eq!(control(1), 1); }
