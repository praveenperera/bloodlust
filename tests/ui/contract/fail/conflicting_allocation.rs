use bloodlust::contract;

#[contract(effects(), no_alloc(runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_alloc(runtime), budget(bytes = 0, runtime))] //~ budget => conflicting allocation clauses, keep either `no_alloc` or `budget(...)`
fn broken() {}

fn main() {
    control();
}
