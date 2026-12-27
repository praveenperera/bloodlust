use bloodlust::contract;

#[contract(effects(), budget(allocations = 4))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(requests = 4))] //~ requests => unknown budget field `requests`, supported fields are `allocations`, `bytes` and `copies`
fn broken() {}

fn main() {
    control();
}
