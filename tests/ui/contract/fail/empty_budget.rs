use bloodlust::contract;

#[contract(effects(), budget(bytes = 0, runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget())] //~ budget => empty `budget()`, set `allocations`, `bytes`, `copies` or `stack`
fn broken() {}

fn main() {
    control();
}
