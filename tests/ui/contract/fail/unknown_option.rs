use bloodlust::contract;

#[contract(effects(), no_alloc(runtime))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(), no_allocs)] //~ no_allocs => unknown contract option `no_allocs`, supported options are `effects(...)`, `no_alloc`, `no_alloc(runtime)`, `no_copy`, `no_block`, `deterministic`, `no_panic`, `requires(...)`, `ensures(...)`, `steps` and `budget(...)`
fn broken() {}

fn main() {
    control();
}
