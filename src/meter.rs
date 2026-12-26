//! Per-thread accounting of global allocation requests

use std::{
    alloc::{GlobalAlloc, Layout},
    error::Error,
    fmt::{self, Display, Formatter},
    marker::PhantomData,
};

/// Inclusive limits for one measured call
///
/// Every value limits at least one dimension. A missing dimension is unlimited
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits(Bound);

/// Keeps a pair with no limit unrepresentable
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    Requests(u64),
    Bytes(u64),
    Both { requests: u64, bytes: u64 },
}

impl Limits {
    /// Allows no allocation request at all
    pub const NONE: Self = Self::both(0, 0);

    /// Limits the number of requests
    pub const fn requests(requests: u64) -> Self {
        Self(Bound::Requests(requests))
    }

    /// Limits the total requested bytes
    pub const fn bytes(bytes: u64) -> Self {
        Self(Bound::Bytes(bytes))
    }

    /// Limits both dimensions
    pub const fn both(requests: u64, bytes: u64) -> Self {
        Self(Bound::Both { requests, bytes })
    }

    /// Returns the request limit, or `None` when requests are unlimited
    pub const fn max_requests(self) -> Option<u64> {
        match self.0 {
            Bound::Requests(requests) | Bound::Both { requests, .. } => Some(requests),
            Bound::Bytes(_) => None,
        }
    }

    /// Returns the byte limit, or `None` when bytes are unlimited
    pub const fn max_bytes(self) -> Option<u64> {
        match self.0 {
            Bound::Bytes(bytes) | Bound::Both { bytes, .. } => Some(bytes),
            Bound::Requests(_) => None,
        }
    }
}

/// Requests observed on this thread during one measured call
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    requests: u64,
    bytes: u64,
}

impl Usage {
    /// Returns the number of allocation, zeroed allocation and reallocation requests
    pub const fn requests(self) -> u64 {
        self.requests
    }

    /// Returns the total requested bytes, counting the full new size of each reallocation
    pub const fn bytes(self) -> u64 {
        self.bytes
    }
}

/// Which limits a call went over
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Excess {
    /// Only the request limit
    Requests,
    /// Only the byte limit
    Bytes,
    /// Both limits
    Both,
}

/// Why a call could not be measured completely
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IncompleteReason {
    /// A request or byte total no longer fits its counter
    CounterOverflow,
    /// The thread state became unavailable during the call
    ThreadStateLost,
    /// Measured scopes did not close in the reverse order of opening
    CorruptNesting,
}

impl Display for IncompleteReason {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CounterOverflow => "an allocation counter overflowed",
            Self::ThreadStateLost => "the thread accounting state became unavailable",
            Self::CorruptNesting => "measured scopes closed out of order",
        })
    }
}

/// Why a measured call was refused before its body ran
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetupError {
    /// This thread has not called [`prepare_thread`]
    Unprepared,
    /// The thread state cannot be reached, for example during thread teardown
    ThreadStateUnavailable,
    /// The operation is not allowed at this nesting depth
    InvalidNesting,
    /// The probe request was not observed by a [`Counting`] global allocator
    ProbeFailed,
    /// The thread is already unwinding from a panic
    Unwinding,
}

impl Display for SetupError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unprepared => "this thread is not prepared, call bloodlust::prepare_thread first",
            Self::ThreadStateUnavailable => "the thread accounting state is unavailable",
            Self::InvalidNesting => "the operation is not allowed at this nesting depth",
            Self::ProbeFailed => {
                "the probe allocation was not observed, install bloodlust::Counting as the global allocator"
            }
            Self::Unwinding => "a measured call cannot start while the thread is unwinding",
        })
    }
}

impl Error for SetupError {}

/// Result of a measured call whose body returned
#[must_use = "the call may have gone over its limits or been measured incompletely"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Run<T> {
    /// Every applicable limit held
    Within {
        /// Value returned by the body
        value: T,
        /// Complete totals for the call
        usage: Usage,
    },
    /// At least one limit was exceeded
    Exceeded {
        /// Value returned by the body, including any application error
        value: T,
        /// Complete totals for the call
        usage: Usage,
        /// Limits that were exceeded
        excess: Excess,
    },
    /// The body returned but its totals are unknown
    Incomplete {
        /// Value returned by the body, including any application error
        value: T,
        /// What prevented a complete measurement
        reason: IncompleteReason,
    },
}

/// Global allocator adapter that counts requests and forwards them to `A`
#[derive(Debug, Default)]
pub struct Counting<A> {
    inner: A,
}

impl<A> Counting<A> {
    /// Wraps the allocator that owns the storage
    pub const fn new(inner: A) -> Self {
        Self { inner }
    }
}

// M0 placeholder: forwards every request and counts nothing yet
//
// SAFETY: each method passes its arguments unchanged to the same method of one inner allocator
// and returns its result unchanged, so the inner allocator upholds the trait contract
unsafe impl<A: GlobalAlloc> GlobalAlloc for Counting<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds the contract of `alloc`
        unsafe { self.inner.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds the contract of `alloc_zeroed`
        unsafe { self.inner.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller upholds the contract of `realloc`, and `ptr` came from `inner`
        unsafe { self.inner.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds the contract of `dealloc`, and `ptr` came from `inner`
        unsafe { self.inner.dealloc(ptr, layout) }
    }
}

/// Prepares the current thread for measured calls
///
/// Every thread prepares itself. Repeating the call on a prepared thread succeeds
///
/// # Errors
///
/// Fails when the probe request is not observed by a [`Counting`] global allocator, inside a
/// measured scope, or when the thread state is unavailable
///
/// # M0 placeholder
///
/// Always returns [`SetupError::ProbeFailed`] because nothing observes requests yet
pub fn prepare_thread() -> Result<(), SetupError> {
    Err(SetupError::ProbeFailed)
}

/// Runs `body` and compares its allocation requests on this thread with `limits`
///
/// The body runs to completion even when it goes over a limit
///
/// # Errors
///
/// Fails without running `body` when the thread cannot measure it
///
/// # M0 placeholder
///
/// Always returns [`SetupError::Unprepared`] because no thread can be prepared yet
pub fn check<T>(limits: Limits, body: impl FnOnce() -> T) -> Result<Run<T>, SetupError> {
    let _ = (limits, body);

    Err(SetupError::Unprepared)
}

/// Open budget window of one [`contract`](crate::contract) function
///
/// A normal drop closes the window first, then panics on excess or incomplete accounting. A drop
/// during unwinding only restores the thread state. Entry is refused while unwinding, so a
/// panicking thread at drop always means the panic started inside the window
#[doc(hidden)]
#[must_use = "dropping the guard immediately measures nothing"]
#[derive(Debug)]
pub struct BudgetGuard {
    /// The window belongs to the thread that opened it
    _thread: PhantomData<*mut ()>,
}

impl Drop for BudgetGuard {
    // M0 placeholder: no guard can exist yet because `enter_budget` always refuses entry
    fn drop(&mut self) {}
}

/// Opens the budget window for `fn_name`, the full module path of the annotated function
///
/// # Panics
///
/// Panics before the body when the thread cannot measure it
///
/// # M0 placeholder
///
/// Always panics because no thread can be prepared yet
#[doc(hidden)]
#[track_caller]
pub fn enter_budget(limits: Limits, fn_name: &'static str) -> BudgetGuard {
    let _ = limits;
    let error = SetupError::Unprepared;

    panic!("bloodlust: contract setup failed in `{fn_name}`: {error}")
}
