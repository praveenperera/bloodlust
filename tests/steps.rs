//! Exercises charging, failure, nesting and unwinding with the public API

#![cfg(feature = "steps")]

use std::panic::{AssertUnwindSafe, catch_unwind};

use bloodlust::{Steps, StepsExhausted};

#[test]
fn exact_fit_at_both_ends_of_the_range() {
    for limit in [0, 1, 17, u64::MAX] {
        let mut steps = Steps::new(limit);
        assert_eq!((steps.used(), steps.remaining()), (0, limit));
        assert_eq!(steps.tick_n(limit), Ok(()));
        assert_eq!(steps.tick(), Err(StepsExhausted));
        assert_eq!(steps.tick_n(0), Ok(()));
        assert_eq!((steps.used(), steps.remaining()), (limit, 0));
    }
}

#[test]
fn a_refused_batch_leaves_the_last_step_available() {
    let mut steps = Steps::new(u64::MAX);
    steps.tick_n(u64::MAX - 1).unwrap();
    assert_eq!(steps.tick_n(u64::MAX), Err(StepsExhausted));
    assert_eq!((steps.used(), steps.remaining()), (u64::MAX - 1, 1));
    steps.tick().unwrap();
    assert_eq!((steps.used(), steps.remaining()), (u64::MAX, 0));
}

#[test]
fn each_loan_starts_at_zero_and_costs_only_what_it_spends() {
    let mut steps = Steps::new(12);
    steps.tick_n(2).unwrap();
    let result = steps.lend(7, |outer| {
        assert_eq!((outer.used(), outer.remaining()), (0, 7));
        outer.tick()?;
        outer.lend(u64::MAX, |inner| {
            assert_eq!((inner.used(), inner.remaining()), (0, 6));
            inner.tick_n(4)
        })?;
        assert_eq!((outer.used(), outer.remaining()), (5, 2));
        outer.tick_n(3)
    });
    assert_eq!(result, Err(StepsExhausted));
    assert_eq!((steps.used(), steps.remaining()), (7, 5));

    assert_eq!(steps.lend(0, |part| part.tick()), Err(StepsExhausted));
    steps.lend(6, |part| part.tick_n(5)).unwrap();
    assert_eq!(steps.lend(1, |part| part.remaining()), 0);
    assert_eq!(steps.used(), 12);
}

#[test]
fn unwind_charges_each_loan_once() {
    let mut steps = Steps::new(10);
    let panic = catch_unwind(AssertUnwindSafe(|| {
        steps.lend(9, |outer| {
            outer.tick().unwrap();
            outer.lend(6, |inner| {
                inner.tick_n(4).unwrap();
                panic!("stop the walk");
            });
        });
    }));
    assert_eq!(panic.unwrap_err().downcast_ref(), Some(&"stop the walk"));
    assert_eq!((steps.used(), steps.remaining()), (5, 5));
    steps.tick_n(5).unwrap();
    assert_eq!(steps.remaining(), 0);
}
