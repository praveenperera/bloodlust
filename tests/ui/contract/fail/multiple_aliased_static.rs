use bloodlust::contract as c;

#[c(effects(), no_alloc(static))]
#[inline]
fn control() {}

#[cfg(feature = "broken")]
#[c(effects(), no_alloc(static))]
#[inline]
#[c(effects(), no_alloc)] //~ #[c(effects(), no_alloc)] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
}
