use bloodlust::contract;

#[contract(effects(), budget(bytes = 0))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget())] //~ budget => empty `budget()`, set `allocations`, `bytes` or both, or remove the clause to leave allocation unlimited
fn broken() {}

fn main() {
    control();
}
