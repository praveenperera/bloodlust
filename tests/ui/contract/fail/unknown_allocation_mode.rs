use bloodlust::contract;

#[contract(effects(), no_alloc)]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc(dynamic))] //~ dynamic => unknown allocation mode, use `no_alloc` for the checker alone or `no_alloc(runtime)` to add a run-time guard
fn broken() {}

fn main() {
    control();
}
