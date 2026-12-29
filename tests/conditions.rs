//! Stable guards on normal and exceptional paths

#![cfg(feature = "contract")]

use bloodlust::contract;
use std::panic::catch_unwind;

#[contract(requires(n <= 4096),ensures(|end| u32::from(end) == 7 + u32::from(n)))]
#[requires_fn(valid)]
#[inline]
#[must_use]
fn frame_end(mut n: u16) -> u16 {
    n += 7;
    n
}

#[test]
fn domain_and_result() {
    for n in 0..=4096 {
        assert!(valid(n));
        assert_eq!(frame_end(n), 7 + n);
    }
    assert!(!valid(4097));
    assert!(catch_unwind(|| frame_end(4097)).is_err());
}

#[contract(requires(xs.len() <= 8), ensures(|r| r + xs.len() == 8))]
fn remaining<T>(mut xs: &[T]) -> usize {
    let n = xs.len();
    xs = &[];
    8 - n + xs.len()
}

#[test]
fn remembers_length() {
    assert_eq!(remaining(&[0; 3]), 5);
    assert!(catch_unwind(|| remaining(&[0; 9])).is_err());
}

#[contract(ensures(|r| r.is_ok()))]
fn result(n: u8) -> Result<u8, ()> {
    if n == 0 {
        return Err(());
    }
    if n == 1 {
        Err(())?;
    }
    if n == 2 { Err(()) } else { Ok(n) }
}

#[test]
fn all_normal_exits() {
    for n in 0..3 {
        assert!(catch_unwind(|| result(n)).is_err());
    }
    assert_eq!(result(3), Ok(3));
}

#[contract(requires(skip || !(n + 1 == 0) || true))]
#[requires_fn(allowed)]
fn guarded(n: u8, skip: bool) -> u8 {
    n
}

#[test]
fn overflow_fails_only_when_evaluated() {
    assert_eq!(guarded(255, true), 255);
    assert!(!allowed(255, false));
    assert!(catch_unwind(|| guarded(255, false)).is_err());
}

#[contract(ensures(|_| false))]
fn panics() -> u8 {
    panic!("body failed")
}

#[test]
#[should_panic(expected = "body failed")]
fn unwind_skips_postcheck() {
    panics();
}

#[test]
fn guard_runs_after_local_drop() {
    use std::cell::Cell;
    use std::panic::AssertUnwindSafe;

    struct Note<'a>(&'a Cell<bool>);
    impl Drop for Note<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    #[contract(ensures(|r| r == 1))]
    fn broken(flag: &Cell<bool>) -> u8 {
        let _note = Note(flag);
        0
    }

    let dropped = Cell::new(false);
    let error = catch_unwind(AssertUnwindSafe(|| broken(&dropped))).unwrap_err();
    assert_eq!(
        error.downcast_ref::<&str>(),
        Some(&"bloodlust: broken ensures(| r | r == 1)")
    );
    assert!(dropped.get());
}

#[test]
fn borrowed_receivers_do_not_change_entry_values() {
    struct Offset(u8);
    impl Offset {
        #[contract(requires(n < 100), ensures(|r| r == n + 1))]
        fn inc(&mut self, mut n: u8) -> u8 {
            n += 1;
            n
        }
        #[contract(ensures(|r| r == n))]
        fn recurse(&self, n: u8) -> u8 {
            if n == 0 {
                return self.0;
            }
            let mut offset = Offset(0);
            offset.inc(self.recurse(n - 1))
        }
    }
    assert_eq!(Offset(0).recurse(5), 5);
    assert!(catch_unwind(|| Offset(0).inc(100)).is_err());
}

#[test]
fn does_not_resolve_local_operators_or_names() {
    mod core {}
    mod bloodlust {}
    struct Some;
    #[allow(non_camel_case_types)]
    struct u32;
    impl u32 {
        fn from(_: u8) -> Self {
            panic!("shadowed conversion")
        }
    }
    #[contract(ensures(|r| u32::from(r) == u32::from(n) + 1))]
    fn next(n: u8) -> u8 {
        n + 1
    }
    let _ = (Some, u32::from);
    assert_eq!(next(7), 8);
}

#[test]
fn usize_uses_the_target_width() {
    #[contract(requires(n + 1 > n))]
    fn next(n: usize) -> usize {
        n + 1
    }
    assert_eq!(next(usize::MAX - 1), usize::MAX);
    assert!(catch_unwind(|| next(usize::MAX)).is_err());
}

#[cfg(feature = "budget")]
#[test]
fn budget_closes_on_guard_failure() {
    use bloodlust::{Counting, prepare_counting};
    use std::alloc::System;
    #[global_allocator]
    static HEAP: Counting<System> = Counting::new(System);
    #[contract(effects(), no_alloc(runtime), requires(n != 0), ensures(|r| r == 1))]
    fn one(n: u8) -> u8 {
        n
    }
    prepare_counting().unwrap();
    assert!(catch_unwind(|| one(0)).is_err());
    assert!(catch_unwind(|| one(2)).is_err());
    assert_eq!(one(1), 1);
}

#[test]
fn arithmetic_failure_is_never_an_alternative_value() {
    #[contract(requires(x / y != 0 || x % y == 0))]
    fn divide(x: i8, y: i8) -> i8 {
        x / y
    }
    #[contract(ensures(|r| r == -x))]
    fn negate(x: i8) -> i8 {
        x.wrapping_neg()
    }
    #[contract(requires(x * 2 - 1 < 255))]
    fn index(x: u8) -> u8 {
        x
    }

    assert_eq!(divide(6, -3), -2);
    assert!(catch_unwind(|| divide(1, 0)).is_err());
    assert!(catch_unwind(|| divide(i8::MIN, -1)).is_err());
    assert_eq!(negate(5), -5);
    assert!(catch_unwind(|| negate(i8::MIN)).is_err());
    assert_eq!(index(100), 100);
    assert!(catch_unwind(|| index(0)).is_err());
    assert!(catch_unwind(|| index(129)).is_err());
}

#[test]
fn result_tag_is_checked_without_calling_payload_methods() {
    #[derive(Copy, Clone)]
    struct Value;
    #[contract(ensures(|r| r.is_none() == empty && r.is_some() != empty))]
    fn value(empty: bool) -> Option<Value> {
        if empty { None } else { Some(Value) }
    }
    assert!(value(false).is_some());
    assert!(value(true).is_none());
}

#[test]
fn conditional_panic_checks_keep_both_guards() {
    #[contract(effects(), no_panic(if_valid), requires(n + 1 > 1), ensures(|r| r < 3))]
    fn guarded(n: u8) -> u8 {
        n
    }

    assert_eq!(guarded(2), 2);
    for n in [0, 3, 255] {
        let failure = catch_unwind(|| guarded(n)).unwrap_err();
        let message = failure.downcast_ref::<&str>().unwrap();
        assert!(
            message.contains(if n == 3 { "ensures" } else { "requires" }),
            "{message}"
        );
    }
}
