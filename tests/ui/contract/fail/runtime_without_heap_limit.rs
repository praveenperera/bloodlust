use bloodlust::contract;

#[contract(effects(), budget(copies = 1))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(copies = 1, runtime))] //~ runtime => `runtime` needs a limit on `allocations` or `bytes`
fn broken() {}

fn main() {
    control();
}
