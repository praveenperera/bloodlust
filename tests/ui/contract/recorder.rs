//! Stands in for `bloodlust` and records when each budget window opens and closes

use std::cell::RefCell;

pub use bloodlust_macros::contract;

thread_local! {
    static EVENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Same constructors as the real limits
#[derive(Debug)]
pub enum Limits {
    Requests(u64),
    Bytes(u64),
    Both(u64, u64),
}

impl Limits {
    pub const NONE: Self = Self::Both(0, 0);

    pub const fn requests(requests: u64) -> Self {
        Self::Requests(requests)
    }

    pub const fn bytes(bytes: u64) -> Self {
        Self::Bytes(bytes)
    }

    pub const fn both(requests: u64, bytes: u64) -> Self {
        Self::Both(requests, bytes)
    }
}

/// Appends one event
pub fn record(event: impl Into<String>) {
    EVENTS.with_borrow_mut(|events| events.push(event.into()));
}

/// Returns and clears the recorded events
pub fn take() -> Vec<String> {
    EVENTS.take()
}

#[doc(hidden)]
pub mod __private {
    use std::thread::panicking;

    use super::{Limits, record};

    /// Same call as the real one
    #[doc(hidden)]
    #[macro_export]
    macro_rules! __bloodlust_guard {
        ($constructor:ident $(($($limit:literal),+))?, $name:expr) => {
            $crate::__private::enter_budget($crate::Limits::$constructor $(($($limit),+))?, $name)
        };
    }
    pub use __bloodlust_guard as guard;

    pub struct BudgetGuard;

    impl Drop for BudgetGuard {
        fn drop(&mut self) {
            record(if panicking() { "unwind" } else { "close" });
        }
    }

    pub fn enter_budget(limits: Limits, fn_name: &'static str) -> BudgetGuard {
        record(format!("open {fn_name} {limits:?}"));
        BudgetGuard
    }
}
