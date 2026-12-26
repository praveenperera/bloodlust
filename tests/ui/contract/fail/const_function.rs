use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
const fn broken() {} //~ const => a contract cannot cover a `const fn`, remove `const` or annotate its caller

fn main() {
    control();
}
