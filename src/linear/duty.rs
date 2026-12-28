//! The obligation itself, and the error that hands one back

#![forbid(unsafe_code)]

use std::{fmt, mem::forget, panic::Location, thread};

/// An obligation that a struct carries until somebody fulfils it
///
/// Add it as a private field. The struct can then be stored, returned and sent to another thread,
/// and it is finished by taking it apart and calling [`Duty::fulfil`]
///
/// ```
/// use std::{fs::File, io};
///
/// use bloodlust::linear::Duty;
///
/// pub struct Upload {
///     file: File,
///     duty: Duty,
/// }
///
/// impl Upload {
///     pub fn new(file: File) -> Self {
///         Self { file, duty: Duty::new() }
///     }
///
///     pub fn finish(self) -> io::Result<()> {
///         let Self { file, duty } = self;
///         duty.fulfil();
///         file.sync_all()
///     }
/// }
/// ```
///
/// # Panics
///
/// Dropping an unfulfilled duty panics and names the place that created it. While the thread is
/// already unwinding the drop does nothing, so it never turns a panic into an abort
///
/// ```should_panic
/// use bloodlust::linear::Duty;
///
/// let duty = Duty::new();
/// drop(duty);
/// ```
#[derive(Debug)]
#[must_use = "a duty panics when it is dropped before it is fulfilled"]
pub struct Duty {
    created: &'static Location<'static>,
}

impl Duty {
    /// Creates an obligation that remembers its caller
    ///
    /// Put `#[track_caller]` on your own constructor to name the place that called it instead
    #[expect(
        clippy::new_without_default,
        reason = "a default could not name the place that created it"
    )]
    #[track_caller]
    pub const fn new() -> Self {
        Self {
            created: Location::caller(),
        }
    }

    /// Ends the obligation, which costs nothing at run time
    ///
    /// Call it as soon as the struct is taken apart, before the last step that can fail. That step
    /// can then use `?`, because the obligation has already ended
    pub const fn fulfil(self) {
        forget(self);
    }
}

// a checker finds dropped obligations by this destructor, so it must stay the only one and must not
// become generic
impl Drop for Duty {
    fn drop(&mut self) {
        if !thread::panicking() {
            unfulfilled(self.created);
        }
    }
}

#[expect(
    clippy::unnecessary_literal_unwrap,
    reason = "the checker cannot resolve the formatting of `panic!`, and every contract that holds a \
              duty can reach it while unwinding"
)]
#[cold]
#[inline(never)]
fn unfulfilled(created: &'static Location<'static>) {
    Err(CreatedAt(created)).expect("bloodlust: dropped an unfulfilled duty")
}

struct CreatedAt(&'static Location<'static>);

impl fmt::Debug for CreatedAt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "created at {}", self.0)
    }
}

/// An operation that failed and gives its value back, because the value still has to be finished
///
/// Take it apart, then retry with `value` or abort it. A finish that can be retried returns it like
/// this
///
/// ```
/// use bloodlust::linear::{Duty, Unfinished};
///
/// #[derive(Debug, PartialEq)]
/// pub struct Busy;
///
/// pub struct Job {
///     attempts: u32,
///     duty: Duty,
/// }
///
/// impl Job {
///     pub fn finish(mut self) -> Result<u32, Unfinished<Self, Busy>> {
///         self.attempts += 1;
///         if self.attempts < 2 {
///             return Err(Unfinished { value: self, error: Busy });
///         }
///
///         let Self { attempts, duty } = self;
///         duty.fulfil();
///         Ok(attempts)
///     }
///
///     pub fn abort(self) {
///         self.duty.fulfil();
///     }
/// }
///
/// fn finish_or_abort(job: Job) -> Result<u32, Busy> {
///     job.finish().map_err(|Unfinished { value, error }| {
///         value.abort();
///         error
///     })
/// }
///
/// let job = || Job { attempts: 0, duty: Duty::new() };
///
/// assert_eq!(finish_or_abort(job()), Err(Busy));
/// let Err(Unfinished { value, error: Busy }) = job().finish() else { unreachable!() };
/// assert!(matches!(value.finish(), Ok(2)));
/// ```
///
/// It does not implement [`Error`](std::error::Error) on purpose. A bare `?` into another error type
/// does not compile, so the value cannot disappear inside a boxed error
#[derive(Debug, PartialEq, Eq)]
#[must_use = "the value inside still has to be finished"]
pub struct Unfinished<T, E> {
    /// What still has to be finished
    pub value: T,
    /// Why the operation failed
    pub error: E,
}
