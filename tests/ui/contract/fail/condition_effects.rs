use bloodlust::contract;

#[contract(requires(n > 0))]
fn control(n: u8) -> u8 { n }

#[cfg(feature = "broken")]
#[contract(requires(n > 0), no_block)] //~ #[contract(requires(n > 0), no_block)] => missing `effects(...)`, write `effects()` when the function uses no service
fn broken(n: u8) -> u8 { n }

fn main() { assert_eq!(control(1), 1); }
