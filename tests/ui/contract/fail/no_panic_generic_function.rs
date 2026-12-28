use bloodlust::contract;

#[contract(effects(), no_panic)]
fn control(value: &u8) -> u8 {
    *value
}

#[cfg(feature = "broken")]
#[contract(effects(), no_panic)]
fn broken<const N: usize>(value: &[u8; N]) -> usize { //~ const N: usize => `no_panic` needs a function with one body, and each type gets its own. Move it to a function that calls this one with concrete types
    value.len()
}

fn main() {
    control(&1);
}
