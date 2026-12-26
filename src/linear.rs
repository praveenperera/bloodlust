//! Scoped resources that must be finished or aborted before a normal return
//!
//! [`run`] lends an [`Open`] handle to a closure that must return the matching [`Closed`]
//! receipt. Only [`Open::finish`] and [`Open::abort`] produce one, and each consumes the handle
//!
//! ```
//! use bloodlust::linear::{Abort, Closed, Open, Outcome, Resource, run};
//!
//! /// A log that only counts once it is committed
//! pub struct Journal {
//!     lines: Vec<String>,
//! }
//!
//! #[derive(Debug, PartialEq)]
//! pub struct EmptyLine;
//!
//! /// The only access that a scope gets
//! pub struct Lines<'a>(&'a mut Vec<String>);
//!
//! impl Lines<'_> {
//!     pub fn append(&mut self, line: &str) -> Result<(), EmptyLine> {
//!         if line.is_empty() {
//!             return Err(EmptyLine);
//!         }
//!         self.0.push(line.to_owned());
//!         Ok(())
//!     }
//! }
//!
//! impl Resource for Journal {
//!     type Output = usize;
//!     type Error = EmptyLine;
//!     type View<'a> = Lines<'a>;
//!
//!     fn view(&mut self) -> Lines<'_> {
//!         Lines(&mut self.lines)
//!     }
//!
//!     fn finish(self) -> Result<usize, EmptyLine> {
//!         Ok(self.lines.len())
//!     }
//!
//!     fn abort(self) -> Result<(), EmptyLine> {
//!         Ok(())
//!     }
//! }
//!
//! /// The factory is the only way to get a journal, and it enters the scope at once
//! pub fn journal(
//!     body: impl for<'id> FnOnce(Open<'id, Journal>) -> Closed<'id, Journal>,
//! ) -> Outcome<usize, EmptyLine> {
//!     run(Journal { lines: Vec::new() }, body)
//! }
//!
//! let write = |lines: &[&str]| {
//!     journal(|mut open| {
//!         for line in lines {
//!             if let Err(error) = open.view().append(line) {
//!                 return open.abort(Abort::Failed(error));
//!             }
//!         }
//!         open.finish()
//!     })
//! };
//!
//! assert_eq!(write(&["start", "stop"]), Outcome::Finished(Ok(2)));
//! assert_eq!(
//!     write(&["start", ""]),
//!     Outcome::Aborted { cause: Abort::Failed(EmptyLine), cleanup: Ok(()) }
//! );
//! ```
//!
//! # What is guaranteed
//!
//! A scope that returns normally has called [`Resource::finish`] or [`Resource::abort`] exactly
//! once on its own resource. A discarded handle, or the receipt of another scope, does not compile
//!
//! ```compile_fail
//! use bloodlust::linear::{Outcome, Resource, run};
//!
//! fn forget_to_finish<R: Resource>(resource: R) -> Outcome<R::Output, R::Error> {
//!     run(resource, |open| drop(open))
//! }
//! ```
//!
//! # What is not
//!
//! - A panic, process exit or endless loop leaves the scope without a receipt. Unwinding drops the
//!   resource like any other value, so keep emergency cleanup in its `Drop` implementation. A
//!   caller that catches the panic gets no [`Outcome`]
//! - Forgetting the handle is legal, and skips that `Drop` as well. The scope still cannot return
//! - The adapter is trusted. It must keep its owner private, and `finish` and `abort` must do what
//!   they say
//! - An [`Outcome`] reports errors. Nothing checks that the caller handles them

#![forbid(unsafe_code)]

use std::marker::PhantomData;

/// A resource with exactly two terminal operations
///
/// Keep every constructor of the implementing type private to its adapter, and offer a function
/// that opens the resource and enters [`run`] at once. Otherwise a caller can use the resource
/// outside a scope. The type itself can be public, so that helpers can name [`Open`] and [`Closed`]
pub trait Resource: Sized {
    /// Value produced by a successful finish
    type Output;

    /// Failure of a finish, an abort or the work between them
    type Error;

    /// Restricted access lent to the scope
    ///
    /// Never choose `&mut Self`, or a type that hands it out. The scope could then swap the owner
    /// for another one and finish the wrong resource
    type View<'a>
    where
        Self: 'a;

    /// Lends the operations a scope may perform without exposing the owner
    fn view(&mut self) -> Self::View<'_>;

    /// Completes the resource, and owns any cleanup needed when completion fails
    fn finish(self) -> Result<Self::Output, Self::Error>;

    /// Discards the resource
    fn abort(self) -> Result<(), Self::Error>;
}

/// Why a scope aborted its resource
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Abort<E> {
    /// The caller chose to stop
    Cancelled,
    /// An operation inside the scope failed
    Failed(E),
}

/// How a scope ended its resource
#[must_use = "a finished or aborted resource can still carry an error"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome<T, E> {
    /// Finish was attempted, successfully or not
    Finished(Result<T, E>),
    /// Abort was attempted
    Aborted {
        /// Why the scope aborted
        cause: Abort<E>,
        /// Result of the abort operation itself
        cleanup: Result<(), E>,
    },
}

/// Ties a handle to one invocation of [`run`]
struct Brand<'id> {
    /// Invariance stops the compiler from shrinking or growing one scope to match another
    _scope: PhantomData<fn(&'id ()) -> &'id ()>,
    /// The protocol is synchronous, so handles are neither `Send` nor `Sync`
    _thread: PhantomData<*mut ()>,
}

impl Brand<'_> {
    const fn new() -> Self {
        Self {
            _scope: PhantomData,
            _thread: PhantomData,
        }
    }
}

/// A live resource that still needs a terminal operation
///
/// A helper can take the handle and return it or its receipt, as long as both carry the same `'id`
///
/// ```
/// use bloodlust::linear::{Abort, Closed, Open, Resource};
///
/// fn close<'id, R: Resource>(
///     open: Open<'id, R>,
///     result: Result<(), R::Error>,
/// ) -> Closed<'id, R> {
///     match result {
///         Ok(()) => open.finish(),
///         Err(error) => open.abort(Abort::Failed(error)),
///     }
/// }
/// ```
#[must_use = "finish or abort the resource to leave its scope"]
pub struct Open<'id, R> {
    resource: R,
    brand: Brand<'id>,
}

impl<'id, R: Resource> Open<'id, R> {
    /// Lends the view chosen by the resource
    pub fn view(&mut self) -> R::View<'_> {
        self.resource.view()
    }

    /// Finishes the resource and returns the receipt, including when finishing fails
    ///
    /// The error stays visible in [`Outcome::Finished`]. The resource is gone either way, so a
    /// failed finish cannot be retried or aborted
    pub fn finish(self) -> Closed<'id, R> {
        let outcome = Outcome::Finished(self.resource.finish());

        Closed {
            outcome,
            _brand: self.brand,
        }
    }

    /// Aborts the resource and returns the receipt, including when aborting fails
    ///
    /// [`Outcome::Aborted`] keeps the cause next to the result of the cleanup, so neither error
    /// hides the other
    pub fn abort(self, cause: Abort<R::Error>) -> Closed<'id, R> {
        let cleanup = self.resource.abort();

        Closed {
            outcome: Outcome::Aborted { cause, cleanup },
            _brand: self.brand,
        }
    }
}

/// Receipt for a resource that reached a terminal operation
///
/// It has no use except as the return value of its own scope. [`run`] turns it into an [`Outcome`]
#[must_use = "return the receipt from its scope"]
pub struct Closed<'id, R: Resource> {
    outcome: Outcome<R::Output, R::Error>,
    _brand: Brand<'id>,
}

/// Runs a scope that must finish or abort `resource` before it returns
///
/// The closure must work for any `'id`, so the handle and receipt of one scope never fit another,
/// even when both use the same resource type. A bare `?` cannot leave the closure. Use it in a
/// helper that returns a [`Result`], then match on that result inside the scope
pub fn run<R: Resource>(
    resource: R,
    body: impl for<'id> FnOnce(Open<'id, R>) -> Closed<'id, R>,
) -> Outcome<R::Output, R::Error> {
    let open = Open {
        resource,
        brand: Brand::new(),
    };

    body(open).outcome
}
