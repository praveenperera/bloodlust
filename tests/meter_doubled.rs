//! Checks that a doubled wrapper, which would count every request twice, is refused

#![cfg(feature = "budget")]

use std::alloc::System;

use bloodlust::{Counting, Limits, SetupError, check, prepare_counting};

#[global_allocator]
static HEAP: Counting<Counting<System>> = Counting::new(Counting::new(System));

#[test]
fn a_doubled_wrapper_fails_the_probe() {
    assert_eq!(prepare_counting(), Err(SetupError::ProbeFailed));

    let mut ran = false;
    assert_eq!(
        check(Limits::requests(9), || ran = true),
        Err(SetupError::Unprepared)
    );
    assert!(!ran);
}
