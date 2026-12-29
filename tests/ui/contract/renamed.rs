//! The dependency is called `bl` in this package

#[bl::contract(effects(), no_alloc(runtime))]
fn zero(x: u8) -> u8 {
    x
}

#[bl::contract(effects(fs), budget(bytes = 1, runtime))]
fn limited(x: u8) -> u8 {
    x
}

fn main() {
    let _: [fn(u8) -> u8; 2] = [zero, limited];
}
