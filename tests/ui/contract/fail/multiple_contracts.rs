use bloodlust::contract;

#[contract(effects(), no_alloc)]
#[inline]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
#[inline]
#[bloodlust::contract(effects(), no_alloc)] //~ #[bloodlust::contract(effects(), no_alloc)] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
}
