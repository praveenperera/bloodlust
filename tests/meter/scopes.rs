//! Measured scopes on top of whichever counting global allocator the test binary installs
//!
//! Tests that need an unprepared thread, or that leave a window open, run on a thread of their own,
//! because the test harness can run several tests on one thread

use std::{
    any::Any,
    cell::RefCell,
    hint::black_box,
    mem,
    num::ParseIntError,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Barrier,
    thread,
};

use bloodlust::{
    __private::enter_budget, Excess, IncompleteReason, Limits, Run, SetupError, check,
    prepare_counting,
};

const UNLIMITED: Limits = Limits::both(u64::MAX, u64::MAX);

/// Sends exactly one request of `bytes` bytes that the optimizer cannot remove
#[inline(never)]
fn request(bytes: usize) -> Vec<u8> {
    black_box(Vec::with_capacity(black_box(bytes)))
}

/// Allocates when it is dropped
struct AllocatesOnDrop(usize);

impl Drop for AllocatesOnDrop {
    fn drop(&mut self) {
        request(self.0);
    }
}

fn on_new_thread<T: Send>(body: impl FnOnce() -> T + Send) -> T {
    thread::scope(|scope| scope.spawn(body).join().unwrap())
}

/// Returns the totals of a run that must be within its limits
fn within<T>(run: Result<Run<T>, SetupError>) -> (T, (u64, u64)) {
    match run.expect("the thread must be prepared") {
        Run::Within { value, usage } => (value, (usage.requests(), usage.bytes())),
        Run::Exceeded { usage, excess, .. } => panic!("went over {excess:?} with {usage:?}"),
        Run::Incomplete { reason, .. } => panic!("lost the totals: {reason}"),
    }
}

fn is_corrupt<T>(run: &Result<Run<T>, SetupError>) -> bool {
    matches!(
        run,
        Ok(Run::Incomplete {
            reason: IncompleteReason::CorruptNesting,
            ..
        })
    )
}

fn message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .expect("panic payloads are text")
}

fn panic_message<T>(body: impl FnOnce() -> T) -> String {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(_) => panic!("expected a panic"),
        Err(payload) => message(&*payload).to_owned(),
    }
}

/// Has the shape that the contract macro generates
fn guarded<T>(limits: Limits, body: impl FnOnce() -> T) -> T {
    let _guard = enter_budget(limits, "tests::guarded");
    body()
}

// real requests through the global allocator

#[test]
fn real_global_requests_are_counted() {
    prepare_counting().unwrap();

    let body = || {
        let mut block = Vec::<u8>::with_capacity(black_box(16));
        block.extend_from_slice(black_box(&[1; 16]));
        let zeros = vec![0_u8; black_box(8)];
        block.reserve_exact(8);
        block.extend_from_slice(black_box(&zeros));
        block
    };

    let (block, totals) = within(check(Limits::both(3, 48), body));
    // reading the contents proves that the counted requests really produced storage
    assert_eq!(block[..16], [1; 16]);
    assert_eq!(block[16..], [0; 8]);
    assert_eq!(totals, (3, 48));

    for (limits, expected) in [
        (Limits::both(2, 48), Excess::Requests),
        (Limits::requests(2), Excess::Requests),
        (Limits::both(3, 47), Excess::Bytes),
        (Limits::bytes(47), Excess::Bytes),
        (Limits::both(2, 47), Excess::Both),
        (Limits::NONE, Excess::Both),
    ] {
        match check(limits, body).unwrap() {
            Run::Exceeded { usage, excess, .. } => {
                assert_eq!((usage.requests(), usage.bytes()), (3, 48));
                assert_eq!(excess, expected, "{limits:?}");
            }
            other => panic!("{limits:?} gave {other:?}"),
        }
    }
}

#[test]
fn an_unlimited_dimension_is_still_reported() {
    prepare_counting().unwrap();

    assert_eq!(
        within(check(Limits::requests(1), || drop(request(1000)))).1,
        (1, 1000)
    );
    assert_eq!(
        within(check(Limits::bytes(30), || for _ in 0..3 {
            request(10);
        }))
        .1,
        (3, 30)
    );
}

#[test]
fn work_without_requests_fits_a_zero_budget() {
    prepare_counting().unwrap();
    let mut pixels = vec![0_u8; 64];

    let run = check(Limits::NONE, || {
        black_box(&mut pixels).fill(7);
        pixels.clear();
        pixels.extend_from_slice(&[9; 64]);
    });

    assert_eq!(within(run).1, (0, 0));
    assert_eq!(pixels, [9; 64]);
}

// preparation

#[test]
fn unprepared_threads_refuse_the_body() {
    on_new_thread(|| {
        let mut ran = false;

        assert_eq!(check(UNLIMITED, || ran = true), Err(SetupError::Unprepared));
        assert_eq!(
            panic_message(|| guarded(UNLIMITED, || ran = true)),
            "bloodlust: contract setup failed in `tests::guarded`: this thread is not prepared, \
             call bloodlust::prepare_counting first"
        );
        assert!(!ran);

        assert_eq!(prepare_counting(), Ok(()));
        assert_eq!(within(check(Limits::NONE, || 5)), (5, (0, 0)));
    });
}

#[test]
fn preparing_a_ready_thread_again_sends_nothing() {
    prepare_counting().unwrap();
    assert_eq!(prepare_counting(), Ok(()));
    assert_eq!(prepare_counting(), Ok(()));

    assert_eq!(within(check(Limits::requests(1), || request(3))).1, (1, 3));
    assert_eq!(prepare_counting(), Ok(()));
}

#[test]
fn preparing_inside_a_scope_is_refused_without_disturbing_it() {
    prepare_counting().unwrap();

    let run = check(Limits::both(2, 30), || {
        request(10);
        let refused = prepare_counting();
        request(20);
        refused
    });
    assert_eq!(within(run), (Err(SetupError::InvalidNesting), (2, 30)));

    let guard = enter_budget(Limits::NONE, "tests::open");
    assert_eq!(prepare_counting(), Err(SetupError::InvalidNesting));
    drop(guard);
    assert_eq!(prepare_counting(), Ok(()));
}

#[test]
fn a_prepared_parent_does_not_prepare_its_child() {
    prepare_counting().unwrap();

    let child = on_new_thread(|| {
        let before = check(UNLIMITED, || ());
        let prepared = prepare_counting();
        (before, prepared, check(Limits::NONE, || ()).is_ok())
    });

    assert_eq!(child, (Err(SetupError::Unprepared), Ok(()), true));
    assert_eq!(within(check(Limits::NONE, || ())).1, (0, 0));
}

#[test]
fn threads_only_charge_their_own_requests() {
    const WORKERS: usize = 3;
    // reached once when every window is open and once before any of them closes
    let (opened, requested) = (Barrier::new(WORKERS + 1), Barrier::new(WORKERS + 1));
    prepare_counting().unwrap();

    thread::scope(|scope| {
        let workers: Vec<_> = (1..=WORKERS)
            .map(|worker| {
                let (opened, requested) = (&opened, &requested);
                scope.spawn(move || {
                    prepare_counting().unwrap();
                    let run = check(UNLIMITED, || {
                        opened.wait();
                        for _ in 0..worker {
                            request(100 * worker);
                        }
                        requested.wait();
                    });
                    within(run).1
                })
            })
            .collect();

        let parent = check(Limits::NONE, || {
            opened.wait();
            requested.wait();
        });
        assert_eq!(within(parent).1, (0, 0));

        let totals: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        assert_eq!(totals, [(1, 100), (2, 400), (3, 900)]);
    });
}

// nesting

#[test]
fn nested_requests_count_once_in_each_enclosing_scope() {
    prepare_counting().unwrap();

    let (inner, outer) = within(check(UNLIMITED, || {
        request(1);
        let first = within(check(UNLIMITED, || {
            request(10);
            let innermost = within(check(UNLIMITED, || request(100))).1;
            assert_eq!(innermost, (1, 100));
        }))
        .1;
        request(1000);
        let second = within(check(UNLIMITED, || request(10_000))).1;
        (first, second)
    }));

    assert_eq!(inner, ((2, 110), (1, 10_000)));
    assert_eq!(outer, (5, 11_111));
}

#[test]
fn each_scope_applies_its_own_limits() {
    prepare_counting().unwrap();

    let (inner, outer) = within(check(Limits::both(1, 50), || {
        check(Limits::bytes(49), || drop(request(50)))
    }));
    assert!(matches!(
        inner,
        Ok(Run::Exceeded {
            excess: Excess::Bytes,
            ..
        })
    ));
    assert_eq!(outer, (1, 50));

    match check(Limits::requests(1), || {
        request(1);
        within(check(Limits::requests(1), || drop(request(2)))).1
    }) {
        Ok(Run::Exceeded {
            value,
            usage,
            excess,
        }) => {
            assert_eq!(value, (1, 2));
            assert_eq!((usage.requests(), usage.bytes()), (2, 3));
            assert_eq!(excess, Excess::Requests);
        }
        other => panic!("expected an exceeded outer scope, got {other:?}"),
    }
}

#[test]
fn a_forgotten_guard_corrupts_every_enclosing_scope() {
    prepare_counting().unwrap();

    let outer = check(UNLIMITED, || {
        let middle = check(UNLIMITED, || {
            mem::forget(enter_budget(UNLIMITED, "tests::forgotten"));
        });
        assert!(is_corrupt(&middle));
        // a well nested sibling cannot vouch for the damaged window
        assert!(is_corrupt(&check(UNLIMITED, || ())));
        "kept"
    });
    assert!(is_corrupt(&outer));
    assert!(matches!(outer, Ok(Run::Incomplete { value: "kept", .. })));

    assert_eq!(within(check(Limits::NONE, || ())).1, (0, 0));
}

#[test]
fn a_forgotten_guard_corrupts_an_enclosing_guard() {
    prepare_counting().unwrap();

    let text = panic_message(|| {
        guarded(UNLIMITED, || {
            mem::forget(enter_budget(UNLIMITED, "tests::forgotten"));
        });
    });

    assert_eq!(
        text,
        "bloodlust: contract accounting incomplete in `tests::guarded`: \
         measured scopes closed out of order"
    );
    assert_eq!(prepare_counting(), Ok(()));
}

#[test]
fn a_guard_forgotten_by_a_panicking_body_is_still_noticed() {
    prepare_counting().unwrap();

    let outer = check(UNLIMITED, || {
        panic_message(|| {
            mem::forget(enter_budget(UNLIMITED, "tests::forgotten"));
            panic!("after forgetting");
        })
    });

    assert!(is_corrupt(&outer));
}

#[test]
fn a_forgotten_outermost_guard_keeps_later_scopes_exact() {
    on_new_thread(|| {
        prepare_counting().unwrap();
        mem::forget(enter_budget(Limits::NONE, "tests::forgotten"));
        request(10);

        assert_eq!(prepare_counting(), Err(SetupError::InvalidNesting));
        assert_eq!(within(check(Limits::both(1, 5), || request(5))).1, (1, 5));
        assert!(matches!(
            check(Limits::NONE, || drop(request(5))),
            Ok(Run::Exceeded { .. })
        ));
    });
}

#[test]
fn guards_closed_out_of_order_never_pass() {
    prepare_counting().unwrap();
    let outer = enter_budget(UNLIMITED, "tests::outer");
    let inner = enter_budget(UNLIMITED, "tests::inner");

    for (guard, name) in [(outer, "tests::outer"), (inner, "tests::inner")] {
        assert_eq!(
            panic_message(|| drop(guard)),
            format!(
                "bloodlust: contract accounting incomplete in `{name}`: \
                 measured scopes closed out of order"
            )
        );
    }

    assert_eq!(prepare_counting(), Ok(()));
    assert_eq!(within(check(Limits::NONE, || ())).1, (0, 0));
}

// exits from a guarded body

// the results own no heap storage, because the compiler leaks a returned value when a guard panics
fn copy_unless_empty(input: &[u8]) -> Option<usize> {
    let _guard = enter_budget(Limits::both(1, 4), "tests::copy_unless_empty");
    let result: Option<usize> = {
        if input.is_empty() {
            return None;
        }
        let mut copy = request(input.len());
        copy.extend_from_slice(input);
        Some(copy.len())
    };
    result
}

fn parse_after_request(text: &str, bytes: usize) -> Result<u8, ParseIntError> {
    let _guard = enter_budget(Limits::bytes(8), "tests::parse_after_request");
    let result: Result<u8, ParseIntError> = {
        request(bytes);
        let value: u8 = text.parse()?;
        Ok(value + 1)
    };
    result
}

#[test]
fn early_returns_and_question_marks_close_the_window() {
    prepare_counting().unwrap();

    assert_eq!(copy_unless_empty(&[]), None);
    assert_eq!(prepare_counting(), Ok(()));
    assert_eq!(copy_unless_empty(&[1, 2, 3, 4]), Some(4));
    assert_eq!(
        panic_message(|| copy_unless_empty(&[0; 5])),
        "bloodlust: contract budget exceeded in `tests::copy_unless_empty`: \
         5 of 4 allowed bytes"
    );

    assert_eq!(parse_after_request("4", 8), Ok(5));
    assert!(parse_after_request("x", 8).is_err());
    assert_eq!(prepare_counting(), Ok(()));
    // leaving through `?` is still judged
    assert_eq!(
        panic_message(|| parse_after_request("x", 9)),
        "bloodlust: contract budget exceeded in `tests::parse_after_request`: \
         9 of 8 allowed bytes"
    );
    assert_eq!(prepare_counting(), Ok(()));
}

#[test]
fn local_destructors_run_inside_the_window() {
    prepare_counting().unwrap();

    let local = || {
        let _local = AllocatesOnDrop(12);
    };
    assert_eq!(within(check(Limits::both(1, 12), local)).1, (1, 12));

    // a value captured by the closure belongs to the body too
    let captured = AllocatesOnDrop(7);
    let consume = move || drop(captured);
    assert_eq!(within(check(Limits::both(1, 7), consume)).1, (1, 7));

    assert_eq!(
        panic_message(|| guarded(Limits::NONE, local)),
        "bloodlust: contract budget exceeded in `tests::guarded`: \
         1 of 0 allowed requests and 12 of 0 allowed bytes"
    );
}

#[test]
fn arguments_and_returned_values_stay_outside_the_window() {
    fn first(input: Vec<u8>) -> (usize, AllocatesOnDrop) {
        let _guard = enter_budget(Limits::NONE, "tests::first");
        (input.capacity(), AllocatesOnDrop(20))
    }
    prepare_counting().unwrap();

    let ((capacity, returned), before_drop) = within(check(UNLIMITED, || first(request(10))));
    assert_eq!(capacity, 10);
    assert_eq!(before_drop, (1, 10));
    assert_eq!(within(check(UNLIMITED, || drop(returned))).1, (1, 20));

    let (returned, usage) = within(check(Limits::NONE, || AllocatesOnDrop(30)));
    assert_eq!(usage, (0, 0));
    drop(returned);
}

#[test]
fn an_error_and_an_excess_are_both_preserved() {
    prepare_counting().unwrap();

    let run = check(Limits::both(0, 100), || -> Result<u8, String> {
        request(8);
        Err(String::new())
    });

    match run {
        Ok(Run::Exceeded {
            value,
            usage,
            excess,
        }) => {
            assert_eq!(value, Err(String::new()));
            assert_eq!((usage.requests(), usage.bytes()), (1, 8));
            assert_eq!(excess, Excess::Requests);
        }
        other => panic!("expected an exceeded run, got {other:?}"),
    }
}

// panics

#[test]
fn a_caught_panic_restores_the_thread() {
    prepare_counting().unwrap();

    let from_check = panic_message(|| {
        check(Limits::NONE, || {
            request(100);
            panic!("inside check");
        })
    });
    assert_eq!(from_check, "inside check");
    assert_eq!(prepare_counting(), Ok(()));

    // the guard is over its budget as well, but only the first panic may surface
    let from_guard = panic_message(|| {
        guarded(Limits::NONE, || {
            request(100);
            panic!("inside guard");
        })
    });
    assert_eq!(from_guard, "inside guard");
    assert_eq!(prepare_counting(), Ok(()));

    assert_eq!(within(check(Limits::both(1, 6), || request(6))).1, (1, 6));
}

#[test]
fn a_caught_inner_panic_charges_the_active_outer_scope() {
    prepare_counting().unwrap();

    let (caught, (requests, bytes)) = within(check(UNLIMITED, || {
        let caught = catch_unwind(|| {
            guarded(UNLIMITED, || {
                request(100);
                panic!("inner {}", black_box(1));
            })
        });
        // the inner scope is closed again, so a sibling starts from its own snapshot
        assert_eq!(within(check(Limits::both(1, 5), || request(5))).1, (1, 5));
        caught.is_err()
    }));

    assert!(caught);
    // the two explicit requests, plus at least the boxed panic payload
    assert!(requests > 2, "only {requests} requests");
    assert!(bytes > 105, "only {bytes} bytes");
}

#[test]
fn an_exceeded_inner_guard_closes_before_it_panics() {
    prepare_counting().unwrap();

    let (text, _) = within(check(UNLIMITED, || {
        let text =
            panic_message(|| guarded(Limits::requests(1), || drop((request(1), request(2)))));
        assert_eq!(within(check(Limits::NONE, || ())).1, (0, 0));
        text
    }));

    assert_eq!(
        text,
        "bloodlust: contract budget exceeded in `tests::guarded`: 2 of 1 allowed requests"
    );
}

#[test]
fn nothing_starts_while_unwinding() {
    type Seen = (Result<Run<()>, SetupError>, Result<(), SetupError>);
    struct TriesToMeasure<'a>(&'a RefCell<Vec<Seen>>);

    impl Drop for TriesToMeasure<'_> {
        fn drop(&mut self) {
            let seen = (check(UNLIMITED, || ()), prepare_counting());
            self.0.borrow_mut().push(seen);
        }
    }
    prepare_counting().unwrap();
    let seen = RefCell::new(Vec::new());

    panic_message(|| {
        let _probe = TriesToMeasure(&seen);
        panic!("unwinding");
    });
    assert_eq!(
        seen.take(),
        [(Err(SetupError::Unwinding), Err(SetupError::Unwinding))]
    );

    // the same destructor works on a normal exit
    drop(TriesToMeasure(&seen));
    let seen = seen.take();
    assert!(matches!(seen[..], [(Ok(Run::Within { .. }), Ok(()))]));
}

#[test]
fn guards_do_not_allocate() {
    prepare_counting().unwrap();

    let (_, totals) = within(check(Limits::NONE, || {
        guarded(Limits::NONE, || {
            guarded(Limits::requests(0), || black_box(1))
        })
    }));

    assert_eq!(totals, (0, 0));
}
