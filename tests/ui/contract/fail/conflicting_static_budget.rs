use bloodlust::contract;

#[contract(effects(), no_alloc)]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc, budget(bytes = 1, runtime))] //~ budget => conflicting allocation clauses, keep either `no_alloc` or `budget(...)`
fn broken() {}

fn main() {
    control();
}
