use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
const BROKEN: u8 = 1; //~ const => a contract needs a free function, move it to the function it describes

fn main() {
    control();
}
