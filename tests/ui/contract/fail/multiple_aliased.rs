use bloodlust::contract as c;

#[c(effects(), no_alloc)]
#[inline]
fn control() {}

#[cfg(feature = "broken")]
#[c(effects(), no_alloc)]
#[inline]
#[c(effects(), budget(bytes = 64))] //~ #[c(effects(), budget(bytes = 64))] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
}
