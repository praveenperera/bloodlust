use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc(runtime))]
const fn broken() {} //~ const => a `const fn` cannot run a guard, remove `runtime` or `const`

fn main() {
    control();
}
