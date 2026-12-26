use bloodlust::contract;

#[contract(effects())]
fn control<'a>(_: &'a u8) {}

#[cfg(feature = "broken")]
#[contract(effects())]
fn broken<T: Copy>(_: T) {} //~ T: Copy => a contract cannot cover a generic function, annotate a concrete function that calls it

fn main() {
    control(&1);
}
