use bloodlust::contract;

#[contract(effects(), no_block)]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_block, no_block)] //~ no_block => duplicate `no_block`, keep one clause
fn broken() {}

fn main() {
    control();
}
