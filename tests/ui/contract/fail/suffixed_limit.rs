use bloodlust::contract;

#[contract(effects(), budget(allocations = 4, runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(allocations = 4u64, runtime))] //~ 4u64 => suffixed budget limit `4u64`, write `4`
fn broken() {}

fn main() {
    control();
}
