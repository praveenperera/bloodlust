use bloodlust::contract;

#[contract(effects(), budget(bytes = 1, runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(bytes = 1, runtime, runtime))] //~ runtime => duplicate `runtime`, remove the repetition
fn broken() {}

fn main() {
    control();
}
