//! The dependency is called `bl` in this package

#[bl::contract(effects(), no_alloc)]
fn zero(x: u8) -> u8 {
    x
}

#[bl::contract(effects(fs), budget(bytes = 1))]
fn limited(x: u8) -> u8 {
    x
}

fn main() {
    let _: [fn(u8) -> u8; 2] = [zero, limited];
}
