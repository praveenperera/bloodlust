use bloodlust::contract;

#[contract(effects(clock))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(clocks))] //~ clocks => unknown service `clocks`, did you mean `clock`? supported services are `fs`, `net`, `stdio`, `clock`, `env`, `process`
fn broken() {}

fn main() {
    control();
}
