use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
struct Broken; //~ struct => a contract needs a free function, move it to the function it describes

fn main() {
    control();
}
