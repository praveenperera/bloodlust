use bloodlust::{contract, contract as c};

#[contract(effects(), no_alloc(runtime))]
#[inline]
fn control() {}

#[c(effects(), no_alloc(runtime))]
fn aliased_control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
#[inline]
#[c(effects(), no_alloc(runtime))] //~ #[c(effects(), no_alloc(runtime))] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
    aliased_control();
}
