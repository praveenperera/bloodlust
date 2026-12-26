use bloodlust::contract;

#[contract(effects(), budget(allocations = 4))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(allocations = 4u64))] //~ 4u64 => suffixed budget limit `4u64`, write `4`
fn broken() {}

fn main() {
    control();
}
