use bloodlust::{contract, contract as c};

#[contract(effects(), no_alloc(runtime))]
#[inline]
fn control() {}

#[c(effects(), no_alloc(runtime))]
fn aliased_control() {}

#[cfg(feature = "broken")]
#[c(effects())]
#[inline]
#[contract(effects(), no_alloc(runtime))] //~ #[contract(effects(), no_alloc(runtime))] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
    aliased_control();
}
