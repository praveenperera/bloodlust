use bloodlust::contract;

#[contract(effects(), budget(bytes = 1, runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(bytes = 1, bytes = 1, runtime))] //~ bytes => duplicate budget field `bytes`, keep one limit
fn broken() {}

fn main() {
    control();
}
