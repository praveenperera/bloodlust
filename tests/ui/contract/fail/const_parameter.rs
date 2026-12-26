use bloodlust::contract;

#[contract(effects())]
fn control(_: [u8; 4]) {}

#[cfg(feature = "broken")]
#[contract(effects())]
fn broken<const N: usize>(_: [u8; N]) {} //~ const N: usize => a contract cannot cover a generic function, annotate a concrete function that calls it

fn main() {
    control([0; 4]);
}
