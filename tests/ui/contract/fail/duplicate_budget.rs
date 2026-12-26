use bloodlust::contract;

#[contract(effects(), budget(allocations = 1, bytes = 2))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(allocations = 1), budget(bytes = 2))] //~ budget => duplicate `budget(...)`, put both limits in one clause
fn broken() {}

fn main() {
    control();
}
