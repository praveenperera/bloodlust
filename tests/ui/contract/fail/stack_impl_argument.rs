use bloodlust::contract;

#[contract(effects(), budget(stack = 64))]
fn control() -> impl Copy {}

#[cfg(feature = "broken")]
#[contract(effects(), budget(stack = 64))]
fn broken(value: &impl Copy) { //~ impl => a stack limit needs a function with one body, and each type gets its own. Move the limit to a function that calls this one with concrete types
    let _ = value;
}

fn main() {
    control();
}
