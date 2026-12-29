use bloodlust::contract as c;

#[c(effects(), no_alloc(runtime))]
#[inline]
fn control() {}

#[cfg(feature = "broken")]
#[c(effects(), no_alloc(runtime))]
#[inline]
#[c(effects(), budget(bytes = 64, runtime))] //~ #[c(effects(), budget(bytes = 64, runtime))] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
}
