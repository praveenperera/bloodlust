use bloodlust::contract;

#[contract(effects(), no_alloc)]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc(runtime), no_alloc)] //~ no_alloc => conflicting allocation clauses, keep `no_alloc` for the checker alone or `no_alloc(runtime)` to add a run-time guard
fn broken() {}

fn main() {
    control();
}
