use bloodlust::contract;

#[contract(effects(), budget(stack = 64))]
fn control<'a>(value: &'a u8) -> &'a u8 {
    value
}

#[cfg(feature = "broken")]
#[contract(effects(), budget(stack = 64))]
fn broken<'a, T: Copy>(value: &'a T) -> T { //~ T: Copy => a stack limit needs a function with one body, and each type gets its own. Move the limit to a function that calls this one with concrete types
    *value
}

fn main() {
    control(&1);
}
