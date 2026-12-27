use bloodlust::contract;

#[contract(effects(), budget(bytes = 0))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget())] //~ budget => empty `budget()`, set `allocations`, `bytes` or `copies`
fn broken() {}

fn main() {
    control();
}
