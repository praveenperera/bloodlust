use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
unsafe fn broken() {} //~ unsafe => a contract cannot cover an `unsafe fn`, annotate a safe function around it

fn main() {
    control();
}
