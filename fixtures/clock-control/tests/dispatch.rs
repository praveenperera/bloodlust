//! Runs generic contracts with both allocating and allocation-free implementations

use std::alloc::System;

use bl::{Counting, prepare_thread};
use clock_control::{
    Clock, Fixed,
    dispatch::{Offset, allocating, borrowed, callback, invoke, nested, sum},
};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

#[test]
fn inherent_and_trait_methods_use_the_supplied_clock() {
    const CLOCK: Offset<Fixed, 5> = Offset::new(Fixed(37));
    assert_eq!(CLOCK.tick(), 42);
    assert_eq!(Clock::tick(&CLOCK), 42);
    assert_eq!(borrowed(&CLOCK), 42);
    assert_eq!(nested::borrowed(&[CLOCK]), 42);
}

#[test]
fn the_callback_runs_inside_the_budget() {
    prepare_thread().unwrap();
    assert_eq!(invoke(|| 13), 13);
    assert_eq!(sum([1, 2, 4].into_iter()), 7);
    assert_eq!(callback(), 5);
    let panic = std::panic::catch_unwind(allocating).unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert!(
        message.contains("contract budget exceeded in `clock_control::dispatch::invoke`"),
        "{message}"
    );
    assert_eq!(invoke(|| 17), 17);
}
