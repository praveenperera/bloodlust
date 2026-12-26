use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
trait Subject {
    #[contract(effects())]
    fn broken(); //~ fn broken() => a contract needs a function with a body, move it to the implementation
}

fn main() {
    control();
}
