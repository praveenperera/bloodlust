use bloodlust::contract;

#[contract(effects(), no_alloc(static))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc(static, static))] //~ , => expected only `static`, write `no_alloc(static)`
fn broken() {}

fn main() {
    control();
}
