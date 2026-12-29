use bloodlust::contract as c;

#[c(effects(), no_alloc(runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[c(effects(), no_alloc(runtime))]
#[inline]
#[c(effects(), no_alloc)] //~ #[c(effects(), no_alloc)] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    let _: fn() = control;
}
