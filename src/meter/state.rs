//! Accounting state of one thread and its transitions
//!
//! ```text
//! Unprepared -> Probing -> Ready -> Measuring -> Ready
//!      ^           |
//!      +-- failed -+
//! ```
//!
//! Transitions are pure functions over copied state. Only [`with_phase`] touches the thread local,
//! and it never runs foreign code, so an allocator call can never observe a half-written state

use std::{cell::Cell, marker::PhantomData, mem::needs_drop, num::NonZeroU32};

use super::{IncompleteReason, SetupError, Usage};

/// Size of the probe request, unusual so that unrelated requests are unlikely to match it
pub(super) const PROBE_SIZE: usize = 61;

thread_local! {
    // constant and without a destructor, so access needs no lazy setup and registers nothing
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Unprepared) };
}

const _: () = assert!(!needs_drop::<Cell<Phase>>());

/// Allocator entry point that received a request
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestKind {
    Alloc,
    AllocZeroed,
    Realloc,
}

/// One attempted request, whether or not the inner allocator can satisfy it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Request {
    pub(super) kind: RequestKind,
    /// Requested size, the entire new size for a reallocation
    pub(super) size: usize,
}

impl Request {
    const PROBE: Self = Self {
        kind: RequestKind::Alloc,
        size: PROBE_SIZE,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// consecutive idle tags let the allocator skip both with a single comparison
#[repr(u8)]
enum Phase {
    /// No probe has succeeded on this thread
    Unprepared,
    /// Measured calls can start
    Ready,
    /// The probe request is on its way through the global allocator
    Probing(Probe),
    /// At least one scope is open
    Measuring(Window),
}

/// What the probe has seen so far
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    Waiting,
    /// Exactly the probe request, exactly once
    Observed,
    /// Another request, or the probe request more than once
    Ambiguous,
}

/// What [`begin_probe`] found
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Preparation {
    /// The thread is already prepared
    Done,
    /// The caller must send the probe request and then call [`finish_probe`]
    ProbeNeeded,
}

/// Snapshot taken when a scope opened
///
/// It does nothing on drop. The owner must call [`Scope::close`] once on every path. Losing it
/// leaves the window too deep, which every enclosing scope then reports as corrupt nesting
#[derive(Debug)]
pub(super) struct Scope {
    start: Window,
    /// The snapshot is only meaningful on the thread that took it
    _thread: PhantomData<*mut ()>,
}

/// A live window needs its depth even after the first accounting failure
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Window {
    Complete {
        depth: NonZeroU32,
        usage: Usage,
    },
    Lost {
        reason: IncompleteReason,
        depth: NonZeroU32,
    },
}

impl Window {
    const EMPTY: Self = Self::Complete {
        depth: NonZeroU32::MIN,
        usage: Usage {
            requests: 0,
            bytes: 0,
        },
    };

    fn depth(self) -> NonZeroU32 {
        match self {
            Self::Complete { depth, .. } | Self::Lost { depth, .. } => depth,
        }
    }

    fn with_depth(self, depth: NonZeroU32) -> Self {
        match self {
            Self::Complete { usage, .. } => Self::Complete { depth, usage },
            Self::Lost { reason, .. } => Self::Lost { depth, reason },
        }
    }

    /// Adds one request, or loses the totals for good when a counter would overflow
    fn charge(self, size: usize) -> Self {
        let Self::Complete { depth, usage } = self else {
            return self;
        };
        let requests = usage.requests.checked_add(1);
        let bytes = u64::try_from(size)
            .ok()
            .and_then(|size| usage.bytes.checked_add(size));
        match (requests, bytes) {
            (Some(requests), Some(bytes)) => Self::Complete {
                depth,
                usage: Usage { requests, bytes },
            },
            _ => Self::Lost {
                reason: IncompleteReason::CounterOverflow,
                depth,
            },
        }
    }

    /// Computes what was requested after `start`
    fn since(self, start: Self) -> Result<Usage, IncompleteReason> {
        match (start, self) {
            (_, Self::Lost { reason, .. }) | (Self::Lost { reason, .. }, _) => Err(reason),
            (Self::Complete { usage: start, .. }, Self::Complete { usage: end, .. }) => {
                let requests = end.requests.checked_sub(start.requests);
                let bytes = end.bytes.checked_sub(start.bytes);

                // totals only grow within a window, so a decrease means the scope outlived it
                requests
                    .zip(bytes)
                    .map(|(requests, bytes)| Usage { requests, bytes })
                    .ok_or(IncompleteReason::CorruptNesting)
            }
        }
    }

    /// Closes the innermost scope, keeping the first loss if scopes closed out of order
    fn close(self, scope: &Scope) -> (Phase, Result<Usage, IncompleteReason>) {
        let depth = scope.start.depth();
        let end = match self {
            Self::Complete { depth: current, .. } if depth != current => Self::Lost {
                reason: IncompleteReason::CorruptNesting,
                depth: current,
            },
            _ => self,
        };
        let phase = match NonZeroU32::new(depth.get() - 1) {
            // the outermost scope ends the window even when inner scopes never closed
            None => Phase::Ready,
            // a scope that outlived its parent must not reopen that parent
            Some(enclosing) => Phase::Measuring(end.with_depth(end.depth().min(enclosing))),
        };

        (phase, end.since(scope.start))
    }
}

impl Phase {
    /// Returns the next phase, or `None` when the request changes nothing
    #[inline]
    fn observe(self, request: Request) -> Option<Self> {
        match self {
            Self::Unprepared | Self::Ready => None,
            Self::Probing(Probe::Waiting) if request == Request::PROBE => {
                Some(Self::Probing(Probe::Observed))
            }
            Self::Probing(_) => Some(Self::Probing(Probe::Ambiguous)),
            Self::Measuring(window) => Some(Self::Measuring(window.charge(request.size))),
        }
    }

    fn open(self) -> Result<(Self, Scope), SetupError> {
        let start = match self {
            Self::Unprepared | Self::Probing(_) => return Err(SetupError::Unprepared),
            Self::Ready => Window::EMPTY,
            Self::Measuring(window) => {
                let depth = window
                    .depth()
                    .checked_add(1)
                    .ok_or(SetupError::InvalidNesting)?;
                window.with_depth(depth)
            }
        };
        let scope = Scope {
            start,
            _thread: PhantomData,
        };
        Ok((Self::Measuring(start), scope))
    }

    fn close(self, scope: &Scope) -> (Self, Result<Usage, IncompleteReason>) {
        match self {
            Self::Measuring(window) => window.close(scope),
            // the window ended before this scope, so there is nothing left to restore
            Self::Unprepared | Self::Probing(_) | Self::Ready => {
                (self, Err(IncompleteReason::CorruptNesting))
            }
        }
    }

    fn begin_probe(self) -> Result<(Self, Preparation), SetupError> {
        match self {
            Self::Unprepared => Ok((Self::Probing(Probe::Waiting), Preparation::ProbeNeeded)),
            Self::Ready => Ok((self, Preparation::Done)),
            Self::Probing(_) | Self::Measuring(_) => Err(SetupError::InvalidNesting),
        }
    }

    fn finish_probe(self) -> (Self, Result<(), SetupError>) {
        match self {
            Self::Probing(Probe::Observed) => (Self::Ready, Ok(())),
            Self::Probing(Probe::Waiting | Probe::Ambiguous) => {
                (Self::Unprepared, Err(SetupError::ProbeFailed))
            }
            Self::Unprepared | Self::Ready | Self::Measuring(_) => {
                (self, Err(SetupError::InvalidNesting))
            }
        }
    }
}

/// Returns `None` when the thread local is no longer reachable
fn with_phase<T>(transition: impl FnOnce(&Cell<Phase>) -> T) -> Option<T> {
    PHASE.try_with(transition).ok()
}

/// Charges one request to this thread
///
/// Called from inside the global allocator, so it must not unwind, allocate or lock. An
/// unreachable thread local cannot store the loss, but closing the scope then fails the same way
#[inline]
pub(super) fn record(request: Request) {
    let _ = with_phase(|phase| {
        if let Some(next) = phase.get().observe(request) {
            phase.set(next);
        }
    });
}

/// Starts waiting for the probe request unless the thread is already prepared
pub(super) fn begin_probe() -> Result<Preparation, SetupError> {
    with_phase(|phase| {
        let (next, preparation) = phase.get().begin_probe()?;
        phase.set(next);

        Ok(preparation)
    })
    .unwrap_or(Err(SetupError::ThreadStateUnavailable))
}

/// Judges the probe, leaving the thread either ready or unprepared
pub(super) fn finish_probe() -> Result<(), SetupError> {
    with_phase(|phase| {
        let (next, result) = phase.get().finish_probe();
        phase.set(next);

        result
    })
    .unwrap_or(Err(SetupError::ThreadStateUnavailable))
}

impl Scope {
    /// Opens a scope inside the current window, or a new window on a ready thread
    pub(super) fn open() -> Result<Self, SetupError> {
        with_phase(|phase| {
            let (next, scope) = phase.get().open()?;
            phase.set(next);

            Ok(scope)
        })
        .unwrap_or(Err(SetupError::ThreadStateUnavailable))
    }

    /// Restores the enclosing state and returns the requests made inside this scope
    ///
    /// Owners call this exactly once
    pub(super) fn close(&self) -> Result<Usage, IncompleteReason> {
        with_phase(|phase| {
            let (next, result) = phase.get().close(self);
            phase.set(next);

            result
        })
        .unwrap_or(Err(IncompleteReason::ThreadStateLost))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        num::NonZeroU32,
    };

    use super::{PHASE, PROBE_SIZE, Phase, Preparation, Window, begin_probe, finish_probe};
    use crate::meter::{
        Counting, IncompleteReason, Limits, Run, SetupError, Usage, check, prepare_counting,
    };

    // this binary has no counting global allocator, so only direct adapter calls are charged
    static ADAPTER: Counting<System> = Counting::new(System);

    fn request(size: usize) {
        let layout = Layout::from_size_align(size, 8).unwrap();

        // SAFETY: `size` is never zero here, and the block is freed with its own layout
        unsafe {
            let block = ADAPTER.alloc(layout);
            assert!(!block.is_null());
            ADAPTER.dealloc(block, layout);
        }
    }

    fn start_from(depth: u32, requests: u64, bytes: u64) {
        PHASE.set(Phase::Measuring(Window::Complete {
            depth: NonZeroU32::new(depth).unwrap(),
            usage: Usage { requests, bytes },
        }));
    }

    #[test]
    fn totals_can_reach_the_maximum() {
        start_from(1, u64::MAX - 1, u64::MAX - 16);

        assert_eq!(
            check(Limits::both(1, 16), || request(16)),
            Ok(Run::Within {
                value: (),
                usage: Usage {
                    requests: 1,
                    bytes: 16
                },
            })
        );
    }

    #[test]
    fn overflow_in_either_counter_is_never_a_pass() {
        let lost = Ok(Run::Incomplete {
            value: (),
            reason: IncompleteReason::CounterOverflow,
        });
        let unlimited = Limits::both(u64::MAX, u64::MAX);

        start_from(1, u64::MAX, 0);
        assert_eq!(check(unlimited, || request(16)), lost);

        start_from(1, 0, u64::MAX - 15);
        assert_eq!(check(unlimited, || request(16)), lost);
    }

    #[test]
    fn overflow_stays_until_the_outermost_scope_closes() {
        let lost = Ok(Run::Incomplete {
            value: (),
            reason: IncompleteReason::CounterOverflow,
        });

        PHASE.set(Phase::Ready);
        let outer = check(Limits::requests(u64::MAX), || {
            start_from(1, u64::MAX, 0);
            assert_eq!(check(Limits::requests(1), || request(16)), lost);
            // this scope makes no request, but its window has no totals left to compare
            assert_eq!(check(Limits::NONE, || ()), lost);
        });
        assert_eq!(outer, lost);

        assert_eq!(
            check(Limits::requests(1), || request(16)),
            Ok(Run::Within {
                value: (),
                usage: Usage {
                    requests: 1,
                    bytes: 16
                },
            })
        );
    }

    #[test]
    fn exhausted_nesting_depth_refuses_the_body() {
        start_from(u32::MAX, 0, 0);
        let before = PHASE.get();

        let mut ran = false;
        assert_eq!(
            check(Limits::NONE, || ran = true),
            Err(SetupError::InvalidNesting)
        );
        assert!(!ran);
        assert_eq!(PHASE.get(), before);
    }

    #[test]
    fn a_failed_probe_leaves_the_thread_unprepared() {
        PHASE.set(Phase::Unprepared);

        assert_eq!(prepare_counting(), Err(SetupError::ProbeFailed));
        assert_eq!(PHASE.get(), Phase::Unprepared);
    }

    #[test]
    fn only_the_exact_probe_request_prepares_the_thread() {
        let zeroed = |size| {
            let layout = Layout::from_size_align(size, 1).unwrap();

            // SAFETY: `size` is never zero here, and the block is freed with its own layout
            unsafe {
                let block = ADAPTER.alloc_zeroed(layout);
                assert!(!block.is_null());
                ADAPTER.dealloc(block, layout);
            }
        };
        let probe_with = |send: &dyn Fn()| {
            PHASE.set(Phase::Unprepared);
            assert_eq!(begin_probe(), Ok(Preparation::ProbeNeeded));
            send();
            finish_probe()
        };
        let failed = Err(SetupError::ProbeFailed);

        assert_eq!(probe_with(&|| request(PROBE_SIZE)), Ok(()));
        assert_eq!(begin_probe(), Ok(Preparation::Done));

        assert_eq!(probe_with(&|| ()), failed);
        assert_eq!(probe_with(&|| request(PROBE_SIZE + 1)), failed);
        assert_eq!(probe_with(&|| zeroed(PROBE_SIZE)), failed);
        assert_eq!(
            probe_with(&|| {
                request(PROBE_SIZE);
                request(PROBE_SIZE);
            }),
            failed
        );
    }
}
