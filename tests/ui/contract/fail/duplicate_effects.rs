use bloodlust::contract;

#[contract(effects(fs, net))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(fs), effects(net))] //~ effects => duplicate `effects(...)`, list every service in one clause
fn broken() {}

fn main() {
    control();
}
