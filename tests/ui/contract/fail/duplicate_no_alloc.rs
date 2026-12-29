use bloodlust::contract;

#[contract(effects(), no_alloc(runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc(runtime), no_alloc(runtime))] //~ no_alloc => duplicate `no_alloc`, remove the repetition
fn broken() {}

fn main() {
    control();
}
