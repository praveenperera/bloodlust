//! Scoped resources that must be finished or aborted before a normal return
//!
//! [`run`] lends an [`Open`] handle to a closure that must return the matching [`Closed`]
//! receipt. Only [`Open::finish`] and [`Open::abort`] produce one, and each consumes the handle
//!
//! A panic, process exit or endless loop leaves the scope without a receipt. The guarantee covers
//! normal returns only

#![forbid(unsafe_code)]

use std::marker::PhantomData;

/// A resource with exactly two terminal operations
///
/// Keep the constructor and the implementing type private to its adapter. Otherwise a caller can
/// use the resource without entering [`run`]
pub trait Resource: Sized {
    /// Value produced by a successful finish
    type Output;

    /// Failure of a finish, an abort or the work between them
    type Error;

    /// Restricted access lent to the scope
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
    pub fn finish(self) -> Closed<'id, R> {
        let outcome = Outcome::Finished(self.resource.finish());

        Closed {
            outcome,
            _brand: self.brand,
        }
    }

    /// Aborts the resource and returns the receipt, including when aborting fails
    pub fn abort(self, cause: Abort<R::Error>) -> Closed<'id, R> {
        let cleanup = self.resource.abort();

        Closed {
            outcome: Outcome::Aborted { cause, cleanup },
            _brand: self.brand,
        }
    }
}

/// Receipt for a resource that reached a terminal operation
#[must_use = "return the receipt from its scope"]
pub struct Closed<'id, R: Resource> {
    outcome: Outcome<R::Output, R::Error>,
    _brand: Brand<'id>,
}

/// Runs a scope that must finish or abort `resource` before it returns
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
