use bloodlust::contract;

#[contract(effects(), budget(bytes = 4096, runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(bytes = 4096))] //~ bytes => a byte limit needs a run-time guard, because the checker counts requests and not bytes. Add `runtime`, for example `budget(bytes = 4096, runtime)`
fn broken() {}

fn main() {
    control();
}
