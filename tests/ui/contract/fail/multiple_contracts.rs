use bloodlust::contract;

#[contract(effects(), no_alloc(runtime))]
#[inline]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
#[inline]
#[bloodlust::contract(effects(), no_alloc(runtime))] //~ #[bloodlust::contract(effects(), no_alloc(runtime))] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
}
