use bloodlust::contract;

#[contract(effects(clock))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(clock, clock))] //~ clock => duplicate service `clock`, remove the repetition
fn broken() {}

fn main() {
    control();
}
