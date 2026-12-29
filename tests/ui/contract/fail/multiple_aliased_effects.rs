use bloodlust::contract as c;

#[c(effects(), no_alloc(runtime))]
#[inline]
fn control() {}

#[cfg(feature = "broken")]
#[c(effects())]
#[inline]
#[c(effects(fs))] //~ #[c(effects(fs))] => multiple contracts on one function, merge them into one `#[contract(...)]`
fn broken() {}

fn main() {
    control();
}
