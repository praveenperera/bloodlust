use bloodlust::contract;

#[contract(requires(n > 0))]
fn control(n: u8) -> u8 { n }

#[cfg(feature = "broken")]
#[contract(requires(dbg!(n) > 0))] //~ dbg!(n) => use integer arithmetic, comparisons, boolean logic, `slice.len()` or a lossless conversion such as `u32::from(n)`
fn broken(n: u8) -> u8 { n }

fn main() { assert_eq!(control(1), 1); }
