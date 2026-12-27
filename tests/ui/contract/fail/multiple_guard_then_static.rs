use bloodlust::contract as c;

#[c(effects(), no_alloc)]
fn control() {}

#[cfg(feature = "broken")]
#[c(effects(), no_alloc)]
#[inline]
#[c(effects(), no_alloc(static))] //~ #[c(effects(), no_alloc(static))] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    let _: fn() = control;
}
