use bloodlust::contract as c;

#[c(effects(), no_alloc)]
#[inline]
fn control() {}

#[cfg(feature = "broken")]
#[c(effects(), no_alloc)]
#[inline]
#[c(effects(), no_alloc(runtime))] //~ #[c(effects(), no_alloc(runtime))] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
}
