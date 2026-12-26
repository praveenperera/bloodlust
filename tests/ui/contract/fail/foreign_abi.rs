use bloodlust::contract;

#[contract(effects())]
extern "Rust" fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
extern "C" fn broken() {} //~ extern "C" => a contract needs the Rust ABI, annotate a Rust function that this one calls

fn main() {
    control();
}
