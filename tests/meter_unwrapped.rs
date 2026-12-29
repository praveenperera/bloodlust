//! Checks that a binary without a counting global allocator can never measure anything

#![cfg(feature = "budget")]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    panic::{AssertUnwindSafe, catch_unwind},
};

use bloodlust::{__private::enter_budget, Counting, Limits, SetupError, check, prepare_counting};

/// Counts for this copy of the crate, but is not the global allocator
static UNUSED: Counting<System> = Counting::new(System);

fn call_wrapper_directly() {
    let layout = Layout::new::<[u8; 61]>();

    // SAFETY: the size is nonzero, and the block is freed once with its layout
    unsafe {
        let block = UNUSED.alloc(layout);
        assert!(!block.is_null());
        UNUSED.dealloc(block, layout);
    }
}

fn assert_refused() {
    let mut ran = false;
    assert_eq!(
        check(Limits::requests(9), || ran = true),
        Err(SetupError::Unprepared)
    );
    assert!(!ran);
}

#[test]
fn a_missing_wrapper_fails_every_probe() {
    assert_eq!(prepare_counting(), Err(SetupError::ProbeFailed));
    assert_refused();
    // the first failure must not leave anything behind that a second attempt accepts
    assert_eq!(prepare_counting(), Err(SetupError::ProbeFailed));
    assert_refused();
}

#[test]
fn direct_calls_to_a_wrapper_do_not_count_as_installed() {
    call_wrapper_directly();
    assert_eq!(prepare_counting(), Err(SetupError::ProbeFailed));
    call_wrapper_directly();
    assert_refused();
}

#[test]
fn a_guard_refuses_before_the_body() {
    let mut ran = false;
    let refused = catch_unwind(AssertUnwindSafe(|| {
        let _guard = enter_budget(Limits::requests(9), "tests::unwrapped");
        ran = true;
    }));

    assert_eq!(
        refused.unwrap_err().downcast_ref::<String>().unwrap(),
        "bloodlust: contract setup failed in `tests::unwrapped`: this thread is not prepared, \
         call bloodlust::prepare_counting first"
    );
    assert!(!ran);
}
