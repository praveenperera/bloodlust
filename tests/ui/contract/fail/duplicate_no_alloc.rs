use bloodlust::contract;

#[contract(effects(), no_alloc)]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc, no_alloc)] //~ no_alloc => duplicate `no_alloc`, remove the repetition
fn broken() {}

fn main() {
    control();
}
