use bloodlust::contract;

#[contract(effects(), budget(allocations = 1, bytes = 2, runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(allocations = 1, runtime), budget(bytes = 2, runtime))] //~ budget => duplicate `budget(...)`, put all limits in one clause
fn broken() {}

fn main() {
    control();
}
