use bloodlust::contract;

#[contract(effects(), deterministic)]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), deterministic, deterministic)] //~ deterministic => duplicate `deterministic`, keep one clause
fn broken() {}

fn main() {
    control();
}
