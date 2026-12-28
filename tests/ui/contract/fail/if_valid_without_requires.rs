use bloodlust::contract;

#[contract(effects(), no_panic(if_valid), requires(n > 0))]
fn control(n: u8) -> u8 { n }

#[cfg(feature = "broken")]
#[contract(effects(), no_panic(if_valid), ensures(|r| r == n))] //~ if_valid => `no_panic(if_valid)` needs `requires(...)` in this contract
fn broken(n: u8) -> u8 { n }

fn main() { assert_eq!(control(1), 1); }
