use bloodlust::contract;

#[contract(effects(), no_alloc(runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(no_alloc)] //~ #[contract(no_alloc)] => missing `effects(...)`, write `effects()` when the function uses no service
fn broken() {}

fn main() {
    control();
}
