use bloodlust::contract;

#[contract(effects(), no_alloc(static))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc(static), budget(bytes = 1))] //~ budget => conflicting allocation clauses, keep either `no_alloc(static)` or `budget(...)`
fn broken() {}

fn main() {
    control();
}
