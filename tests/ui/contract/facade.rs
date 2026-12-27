//! This package depends only on a library that re-exports the attribute

use facade::{contract, contract as first, pass};
#[cfg(feature = "stacked")]
use facade::contract as second;

#[contract(effects(), no_alloc(static))]
fn bare() -> u8 {
    1
}

/// A doc comment becomes an attribute
#[contract(effects(), no_alloc(static))]
fn documented() -> u8 {
    2
}

#[contract(effects(), no_alloc(static))]
#[inline]
fn inlined() -> u8 {
    3
}

#[first(effects(), no_alloc(static))]
#[pass]
#[cfg_attr(feature = "stacked", second(effects()))]
fn static_then_effects() -> u8 {
    4
}

#[first(effects())]
#[pass]
#[cfg_attr(feature = "stacked", second(effects(), no_alloc(static)))]
fn effects_then_static() -> u8 {
    5
}

#[first(effects(), no_alloc(static))]
#[cfg_attr(feature = "stacked", second(effects(), no_alloc(static)))]
fn two_static() -> u8 {
    6
}

#[first(effects())]
#[cfg_attr(feature = "stacked", second(effects()))]
fn two_effects() -> u8 {
    7
}

fn main() {
    assert_eq!([bare(), documented(), inlined()], [1, 2, 3]);
    assert_eq!([static_then_effects(), effects_then_static()], [4, 5]);
    assert_eq!([two_static(), two_effects()], [6, 7]);
}
