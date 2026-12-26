use bloodlust::contract;

#[contract(effects(), budget(bytes = 1))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(bytes = -1))] //~ -1 => negative budget limit, write a decimal integer from 0 to 18446744073709551615
fn broken() {}

fn main() {
    control();
}
