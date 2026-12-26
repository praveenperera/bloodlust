use bloodlust::{contract, contract as c};

#[contract(effects(), no_alloc)]
#[inline]
fn control() {}

#[c(effects(), no_alloc)]
fn aliased_control() {}

#[cfg(feature = "broken")]
#[c(effects())]
#[inline]
#[contract(effects(), no_alloc)] //~ #[contract(effects(), no_alloc)] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
    aliased_control();
}
