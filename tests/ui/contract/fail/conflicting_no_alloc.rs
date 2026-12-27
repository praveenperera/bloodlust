use bloodlust::contract;

#[contract(effects(), no_alloc(static))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc, no_alloc(static))] //~ no_alloc => conflicting allocation clauses, keep `no_alloc` for a run-time guard or `no_alloc(static)` for the checker alone
fn broken() {}

fn main() {
    control();
}
