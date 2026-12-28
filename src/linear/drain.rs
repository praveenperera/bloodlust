//! Consumes a vector of obligations without a normal path that drops one

use std::{collections::VecDeque, mem::MaybeUninit};

use super::Unfinished;

/// Passes every value to `end` in order, and frees the vector
///
/// Use it in place of `for value in values`. The loop drops the remaining values at a `break`, a
/// `return` or a `?`, and this function has no such exit. For an `end` that can fail, see
/// [`try_drain`]
///
/// ```
/// use bloodlust::linear::{Duty, drain};
///
/// let duties = vec![Duty::new(), Duty::new()];
/// drain(duties, Duty::fulfil);
/// ```
///
/// # Panics
///
/// Panics when `end` does. The remaining values are then dropped while the thread unwinds. Their
/// destructors run, and a [`Duty`](super::Duty) among them stays silent
pub fn drain<T>(values: Vec<T>, mut end: impl FnMut(T)) {
    let mut rest = VecDeque::from(values);
    while let Some(value) = rest.pop_front() {
        end(value);
    }

    free(rest.into());
}

/// Passes values to `end` in order until one fails, and gives the remaining ones back
///
/// The value that failed is not among them, because `end` has consumed it. [`Unfinished::value`] is
/// empty when that was the last one. It is still a vector of obligations, so end it with [`drain`]
///
/// ```
/// use bloodlust::linear::{Duty, Unfinished, drain, try_drain};
///
/// struct Job(u32, Duty);
///
/// impl Job {
///     fn finish(self) -> Result<(), String> {
///         let Self(id, duty) = self;
///         duty.fulfil();
///         if id == 2 { Err(format!("job {id} failed")) } else { Ok(()) }
///     }
///
///     fn abort(self) {
///         self.1.fulfil();
///     }
/// }
///
/// fn finish_all(jobs: Vec<Job>) -> Result<(), String> {
///     try_drain(jobs, Job::finish).map_err(|Unfinished { value, error }| {
///         drain(value, Job::abort);
///         error
///     })
/// }
///
/// let jobs = [1, 2, 3].map(|id| Job(id, Duty::new()));
/// assert_eq!(finish_all(jobs.into()), Err("job 2 failed".to_owned()));
/// ```
///
/// # Errors
///
/// Returns the first error of `end` with the values that it has not seen, in their order
///
/// # Panics
///
/// Panics when `end` does, with the same effect on the remaining values as in [`drain`]
pub fn try_drain<T, E>(
    values: Vec<T>,
    mut end: impl FnMut(T) -> Result<(), E>,
) -> Result<(), Unfinished<Vec<T>, E>> {
    let mut rest = VecDeque::from(values);
    while let Some(value) = rest.pop_front() {
        if let Err(error) = end(value) {
            return Err(Unfinished {
                value: rest.into(),
                error,
            });
        }
    }

    free(rest.into());
    Ok(())
}

/// Frees the storage of an emptied vector
///
/// The destructor of a `Vec<T>` contains a call that drops a `T`, even when none is left. A checker
/// that follows destructors cannot know the length, so the storage is freed under a type that has
/// nothing to drop
#[expect(
    unsafe_code,
    reason = "safe code cannot free a vector without its destructor"
)]
fn free<T>(emptied: Vec<T>) {
    assert!(emptied.is_empty(), "only an emptied vector can be freed");

    let (storage, _, capacity) = emptied.into_raw_parts();
    // SAFETY: the parts come from a vector in the global allocator, `MaybeUninit<T>` has the size
    // and alignment of `T`, and a length of zero claims no initialized element
    drop(unsafe { Vec::from_raw_parts(storage.cast::<MaybeUninit<T>>(), 0, capacity) });
}
