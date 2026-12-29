use bloodlust::contract;

#[contract(effects(), budget(allocations = 1, runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(allocations = 1, allocations = 2, runtime))] //~ allocations => duplicate budget field `allocations`, keep one limit
fn broken() {}

fn main() {
    control();
}
