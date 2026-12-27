use bloodlust::contract;

#[contract(effects(), no_alloc(static))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc(dynamic))] //~ dynamic => unknown allocation mode, use `no_alloc` for a run-time guard or `no_alloc(static)` for the checker alone
fn broken() {}

fn main() {
    control();
}
