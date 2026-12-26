use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc)]
const fn broken() {} //~ const => a `const fn` cannot run a budget guard, remove the budget or `const`

fn main() {
    control();
}
