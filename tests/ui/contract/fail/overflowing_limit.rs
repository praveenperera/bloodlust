use bloodlust::contract;

#[contract(effects(), budget(bytes = 18446744073709551615, runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(bytes = 18446744073709551616, runtime))] //~ 18446744073709551616 => budget limit `18446744073709551616` is too large, the maximum is 18446744073709551615
fn broken() {}

fn main() {
    control();
}
