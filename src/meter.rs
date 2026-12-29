//! Per-thread accounting of global allocation requests
//!
//! A scope sees the requests that reach a [`Counting`] global allocator on its own thread while
//! it is open. It does not see stack storage, allocations the optimizer removed, other threads,
//! direct calls to another allocator, foreign heaps or memory mappings. It must not span an
//! `await`
//!
//! The state is a constant thread local without a destructor. That needs no setup on targets with
//! native thread locals. Other targets are untested

mod state;

use std::{
    alloc::{self, GlobalAlloc, Layout},
    error::Error,
    fmt::{self, Display, Formatter},
    hint::black_box,
    mem, thread,
};

use self::state::{PROBE_SIZE, Preparation, Request, RequestKind, Scope};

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

    /// Returns the limits that `usage` goes over
    fn excess(self, usage: Usage) -> Option<Excess> {
        let requests = self.max_requests().is_some_and(|max| usage.requests > max);
        let bytes = self.max_bytes().is_some_and(|max| usage.bytes > max);

        match (requests, bytes) {
            (false, false) => None,
            (true, false) => Some(Excess::Requests),
            (false, true) => Some(Excess::Bytes),
            (true, true) => Some(Excess::Both),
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
    /// This thread has not called [`prepare_counting`]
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
            Self::Unprepared => "this thread is not prepared, call bloodlust::prepare_counting first",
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
///
/// Every allocation, zeroed allocation and reallocation counts as one request, even when `A` fails
/// it. A reallocation adds its entire new size, also when the block shrinks or stays in place.
/// Freeing changes nothing
///
/// Install it as the global allocator of the final executable
///
/// ```
/// use std::alloc::System;
///
/// #[global_allocator]
/// static HEAP: bloodlust::Counting<System> = bloodlust::Counting::new(System);
/// # fn main() {}
/// ```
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

// SAFETY: each method passes its arguments unchanged to the same method of one inner allocator
// and returns its result unchanged, so the inner allocator upholds the trait contract. `record`
// finishes before the call, never unwinds and never allocates
unsafe impl<A: GlobalAlloc> GlobalAlloc for Counting<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        state::record(Request {
            kind: RequestKind::Alloc,
            size: layout.size(),
        });

        // SAFETY: the caller upholds the contract of `alloc`
        unsafe { self.inner.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        state::record(Request {
            kind: RequestKind::AllocZeroed,
            size: layout.size(),
        });

        // SAFETY: the caller upholds the contract of `alloc_zeroed`
        unsafe { self.inner.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        state::record(Request {
            kind: RequestKind::Realloc,
            size: new_size,
        });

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
/// Sends one small request through the global allocator and checks that this copy of the crate
/// observed it. Every thread prepares itself. Repeating the call on a prepared thread succeeds
///
/// # Errors
///
/// - [`SetupError::ProbeFailed`] when the global allocator is not a [`Counting`] of this copy of
///   the crate, or observes the probe more than once
/// - [`SetupError::InvalidNesting`] inside a measured scope
/// - [`SetupError::Unwinding`] while the thread is unwinding
/// - [`SetupError::ThreadStateUnavailable`] when the thread state cannot be reached
pub fn prepare_counting() -> Result<(), SetupError> {
    if thread::panicking() {
        return Err(SetupError::Unwinding);
    }

    match state::begin_probe()? {
        Preparation::Done => Ok(()),
        Preparation::ProbeNeeded => {
            send_probe();
            state::finish_probe()
        }
    }
}

/// Old name of [`prepare_counting`]
///
/// # Errors
///
/// Same as [`prepare_counting`]
#[deprecated(
    since = "0.6.0",
    note = "the program no longer checks `no_alloc` and `budget(allocations = ...)`, only `cargo bloodlust check` does. To keep a run-time check, write `no_alloc(runtime)` or `budget(..., runtime)`. Then call `prepare_counting`"
)]
pub fn prepare_thread() -> Result<(), SetupError> {
    prepare_counting()
}

/// Sends one request of [`PROBE_SIZE`] bytes through the global allocator
fn send_probe() {
    // hiding the layout and the pointer keeps the optimizer from removing the unused block
    let layout = black_box(Layout::new::<[u8; PROBE_SIZE]>());

    // SAFETY: the layout has a nonzero size
    let block = black_box(unsafe { alloc::alloc(layout) });

    // a refused request was still observed, there is just nothing to free
    if !block.is_null() {
        // SAFETY: the global allocator returned `block` for this layout, and nothing else has it
        unsafe { alloc::dealloc(block, layout) };
    }
}

/// Opens a scope unless the thread is unwinding
///
/// The refusal means that a panicking thread at scope exit always started to panic inside it
fn open_scope() -> Result<Scope, SetupError> {
    if thread::panicking() {
        return Err(SetupError::Unwinding);
    }

    Scope::open()
}

/// Closes the scope of [`check`] when its body unwinds
struct CloseOnUnwind(Scope);

impl CloseOnUnwind {
    fn finish(self) -> Result<Usage, IncompleteReason> {
        let result = self.0.close();
        mem::forget(self);

        result
    }
}

impl Drop for CloseOnUnwind {
    fn drop(&mut self) {
        // there is no caller to report to, and any loss stays recorded for enclosing scopes
        let _ = self.0.close();
    }
}

/// Runs `body` and compares its allocation requests on this thread with `limits`
///
/// The body runs to completion even when it goes over a limit, and its value is always returned.
/// Values that the body owns are dropped inside the measurement. Dropping the returned value is not
/// measured
///
/// Calls can nest. Requests of an inner call also count for every enclosing one. When an inner call
/// panics and the panic is caught, the allocations of the panic itself count for the enclosing call
///
/// ```
/// use std::alloc::System;
///
/// use bloodlust::{Counting, Limits, Run, check, prepare_counting};
///
/// #[global_allocator]
/// static HEAP: Counting<System> = Counting::new(System);
///
/// # fn main() -> Result<(), bloodlust::SetupError> {
/// prepare_counting()?;
///
/// let mut samples = [3, 1, 2];
/// let run = check(Limits::NONE, || {
///     samples.sort_unstable();
///     samples[0]
/// })?;
///
/// assert!(matches!(run, Run::Within { value: 1, .. }));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Fails without running `body` when the thread cannot measure it
pub fn check<T>(limits: Limits, body: impl FnOnce() -> T) -> Result<Run<T>, SetupError> {
    let scope = CloseOnUnwind(open_scope()?);
    let value = body();

    Ok(match scope.finish() {
        Err(reason) => Run::Incomplete { value, reason },
        Ok(usage) => match limits.excess(usage) {
            None => Run::Within { value, usage },
            Some(excess) => Run::Exceeded {
                value,
                usage,
                excess,
            },
        },
    })
}

/// Open budget window of one [`contract`](crate::contract) function
///
/// A normal drop closes the window first, then panics on excess or incomplete accounting. A drop
/// during unwinding only restores the thread state. Entry is refused while unwinding, so a
/// panicking thread at drop always means the panic started inside the window
///
/// When a normal drop panics, the compiler leaks a value that the function already returned. That is
/// a rustc limitation (rust-lang/rust#47949), not a memory safety problem
///
/// Forgetting a guard is memory safe. Every enclosing scope then reports
/// [`IncompleteReason::CorruptNesting`]. Without an enclosing scope the window stays open for the
/// rest of the thread
#[doc(hidden)]
#[must_use = "dropping the guard immediately measures nothing"]
#[derive(Debug)]
pub struct BudgetGuard {
    /// Keeps the guard on the thread that opened it
    scope: Scope,
    limits: Limits,
    fn_name: &'static str,
}

impl Drop for BudgetGuard {
    fn drop(&mut self) {
        let limits = self.limits;
        let failure = match self.scope.close() {
            Ok(usage) if limits.excess(usage).is_none() => return,
            Ok(usage) => Violation::Exceeded(ExcessDetail { limits, usage }),
            Err(reason) => Violation::Incomplete(reason),
        };
        failure.report(self.fn_name);
    }
}

enum Violation {
    Exceeded(ExcessDetail),
    Incomplete(IncompleteReason),
}

impl Violation {
    #[cold]
    fn report(self, fn_name: &str) {
        // a second panic would abort the process and hide the first one
        if thread::panicking() {
            return;
        }

        match self {
            Self::Incomplete(reason) => {
                panic!("bloodlust: contract accounting incomplete in `{fn_name}`: {reason}")
            }
            Self::Exceeded(detail) => {
                panic!("bloodlust: contract budget exceeded in `{fn_name}`: {detail}")
            }
        }
    }
}

/// Names each exceeded limit next to what was used
struct ExcessDetail {
    limits: Limits,
    usage: Usage,
}

impl Display for ExcessDetail {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let Self { limits, usage } = self;
        let requests = limits
            .max_requests()
            .filter(|max| usage.requests > *max)
            .map(|max| (usage.requests, max, "requests"));
        let bytes = limits
            .max_bytes()
            .filter(|max| usage.bytes > *max)
            .map(|max| (usage.bytes, max, "bytes"));

        for (index, (used, max, unit)) in requests.into_iter().chain(bytes).enumerate() {
            let separator = if index == 0 { "" } else { " and " };
            write!(f, "{separator}{used} of {max} allowed {unit}")?;
        }

        Ok(())
    }
}

/// Opens the budget window for `fn_name`, the full module path of the annotated function
///
/// # Panics
///
/// Panics before the body when the thread cannot measure it
#[doc(hidden)]
#[track_caller]
pub fn enter_budget(limits: Limits, fn_name: &'static str) -> BudgetGuard {
    match open_scope() {
        Ok(scope) => BudgetGuard {
            scope,
            limits,
            fn_name,
        },
        Err(error) => setup_failed(fn_name, error),
    }
}

#[cold]
#[track_caller]
fn setup_failed(fn_name: &str, error: SetupError) -> ! {
    panic!("bloodlust: contract setup failed in `{fn_name}`: {error}")
}
