use bloodlust::contract;

#[contract(effects())]
fn control(_: u8) {}

#[cfg(feature = "broken")]
#[contract(effects())]
fn broken(_: impl Copy) {} //~ impl => a contract cannot cover an `impl Trait` argument, name a concrete type

fn main() {
    control(1);
}
