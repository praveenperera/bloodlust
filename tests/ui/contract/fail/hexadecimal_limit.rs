use bloodlust::contract;

#[contract(effects(), budget(allocations = 16))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(allocations = 0x10))] //~ 0x10 => budget limit `0x10` is not decimal, write `16`
fn broken() {}

fn main() {
    control();
}
