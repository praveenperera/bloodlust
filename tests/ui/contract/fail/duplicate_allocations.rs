use bloodlust::contract;

#[contract(effects(), budget(allocations = 1))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(allocations = 1, allocations = 2))] //~ allocations => duplicate budget field `allocations`, keep one limit
fn broken() {}

fn main() {
    control();
}
