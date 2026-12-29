//! Order of the body, its destructors and the budget window, checked in both editions

use std::panic::{AssertUnwindSafe, catch_unwind};

use bloodlust::{contract, record, take};

struct Noisy(&'static str);

impl Noisy {
    fn value(&self) -> u8 {
        1
    }
}

impl Drop for Noisy {
    fn drop(&mut self) {
        record(self.0);
    }
}

fn plain_tail(_argument: Noisy) -> u8 {
    let _local = Noisy("local");
    Noisy("temporary").value()
}

#[contract(requires(n < 10))]
fn checked_tail(n: u8, _argument: Noisy) -> u8 {
    let _local = Noisy("local");
    Noisy("temporary").value()
}

#[contract(effects(), no_alloc(runtime), requires(n < 10), ensures(|r| r == n))]
fn checked_window(n: u8) -> u8 {
    let _local = Noisy("local");
    Noisy("temporary").value()
}

mod other {
    #[allow(non_upper_case_globals)]
    pub const n: u32 = 1;
}

// items and glob imports are in scope from the start of their block
macro_rules! hidden {
    ($name:ident, $item:item, $($policy:tt)*) => {
        #[contract(requires(n < 10), $($policy)*)]
        fn $name(n: u32) -> u32 {
            $item
            n
        }
    };
}

hidden!(
    local,
    #[allow(non_upper_case_globals)]
    const n: u32 = 1;,
);
hidden!(glob, use other::*;, effects(), no_alloc);
hidden!(metered, use other::*;, effects(), no_alloc(runtime));
hidden!(post, use other::*;, ensures(|r| r == 1 && n == 2));
hidden!(
    both,
    use other::*;,
    effects(),
    no_alloc(runtime),
    ensures(|r| r == 1 && n == 2)
);

#[contract(effects(), no_alloc)]
fn unguarded_tail(_argument: Noisy) -> u8 {
    let _local = Noisy("local");
    Noisy("temporary").value()
}

#[contract(effects(), no_alloc)]
fn unguarded_outer() -> u8 {
    #[contract(effects(), no_alloc(runtime))]
    fn guarded() -> u8 {
        #[contract(effects(), no_alloc)]
        fn unguarded_inner() -> u8 {
            record("inner");
            8
        }
        unguarded_inner()
    }
    record("outer");
    guarded()
}

#[contract(effects(), budget(allocations = 4, runtime))]
fn tail(_argument: Noisy) -> u8 {
    let _local = Noisy("local");
    Noisy("temporary").value()
}

#[contract(effects(), budget(bytes = 4096, runtime))]
fn early(leave: bool) -> u8 {
    let _local = Noisy("local");
    if leave {
        return Noisy("early").value();
    }
    2
}

#[contract(effects(), budget(bytes = 4096, allocations = 4, runtime))]
fn question(input: Result<u8, &'static str>) -> Result<u8, String> {
    let _local = Noisy("local");
    let value = input?;
    record("after question");
    Ok(value)
}

#[contract(effects(), no_alloc(runtime))]
fn labeled(leave: bool) -> u8 {
    let value = 'found: {
        if leave {
            break 'found 3;
        }
        record("fell through");
        4
    };
    value + 1
}

#[contract(effects(), no_alloc(runtime))]
fn counter() -> impl Iterator<Item = u8> {
    record("body");
    (0..3).inspect(|_| record("item"))
}

#[contract(effects(), no_alloc(runtime))]
fn returned() -> Noisy {
    Noisy("result")
}

#[contract(effects(), no_alloc(runtime))]
fn failing() {
    let _local = Noisy("local");
    panic!("user");
}

#[contract(effects(), no_alloc(runtime))]
fn outer() -> u8 {
    inner::leaf()
}

mod inner {
    #[bloodlust::contract(effects(), budget(allocations = 0, bytes = 0, runtime))]
    pub fn leaf() -> u8 {
        7
    }
}

// the names inside the expansion must neither capture nor shadow these
#[contract(effects(), no_alloc(runtime))]
fn hygienic(__bloodlust_guard: u8) -> u8 {
    let __bloodlust_result = __bloodlust_guard + 1;
    __bloodlust_result
}

const WINDOW: &str = "Both(0, 0)";

#[track_caller]
fn assert_events(expected: &[&str]) {
    let crate_name = module_path!();
    let expected: Vec<_> = expected
        .iter()
        .map(|event| event.replace("crate::", &format!("{crate_name}::")))
        .map(|event| event.replace("WINDOW", WINDOW))
        .collect();
    assert_eq!(take(), expected);
}

fn main() {
    let order = if env!("CARGO_PKG_NAME").ends_with("2021") {
        ["local", "temporary"]
    } else {
        ["temporary", "local"]
    };
    assert_eq!(plain_tail(Noisy("argument")), 1);
    assert_events(&[order[0], order[1], "argument"]);
    assert_eq!(checked_tail(1, Noisy("argument")), 1);
    assert_events(&[order[0], order[1], "argument"]);
    assert_eq!(checked_window(1), 1);
    assert_events(&[
        "open crate::checked_window WINDOW",
        order[0],
        order[1],
        "close",
    ]);
    for check in [local, glob, metered, post, both] {
        assert_eq!(check(2), 1);
        assert!(catch_unwind(|| check(50)).is_err());
    }
    let _ = take();
    assert_eq!(unguarded_tail(Noisy("argument")), 1);
    assert_events(&[order[0], order[1], "argument"]);
    assert_eq!(unguarded_outer(), 8);
    assert_events(&["outer", "open crate::guarded WINDOW", "inner", "close"]);
    assert_eq!(tail(Noisy("argument")), 1);
    assert_events(&[
        "open crate::tail Requests(4)",
        order[0],
        order[1],
        "close",
        "argument",
    ]);

    assert_eq!((early(true), early(false)), (1, 2));
    assert_events(&[
        "open crate::early Bytes(4096)",
        "early",
        "local",
        "close",
        "open crate::early Bytes(4096)",
        "local",
        "close",
    ]);

    assert_eq!(question(Err("stop")), Err("stop".to_owned()));
    assert_events(&["open crate::question Both(4, 4096)", "local", "close"]);
    assert_eq!(question(Ok(5)), Ok(5));
    assert_events(&[
        "open crate::question Both(4, 4096)",
        "after question",
        "local",
        "close",
    ]);

    assert_eq!((labeled(true), labeled(false)), (4, 5));
    assert_events(&[
        "open crate::labeled WINDOW",
        "close",
        "open crate::labeled WINDOW",
        "fell through",
        "close",
    ]);

    // only the construction of a lazy result is measured
    assert_eq!(counter().collect::<Vec<_>>(), [0, 1, 2]);
    assert_events(&[
        "open crate::counter WINDOW",
        "body",
        "close",
        "item",
        "item",
        "item",
    ]);

    drop(returned());
    assert_events(&["open crate::returned WINDOW", "close", "result"]);

    let payload = catch_unwind(AssertUnwindSafe(failing)).expect_err("the body panics");
    assert_eq!(payload.downcast_ref(), Some(&"user"));
    assert_events(&["open crate::failing WINDOW", "local", "unwind"]);

    assert_eq!(outer(), 7);
    assert_events(&[
        "open crate::outer WINDOW",
        "open crate::inner::leaf WINDOW",
        "close",
        "close",
    ]);

    assert_eq!(hygienic(1), 2);
    assert_events(&["open crate::hygienic WINDOW", "close"]);
}
