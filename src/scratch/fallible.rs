//! Collection operations that preserve the input on exhaustion

use std::{
    alloc::{Allocator, Layout},
    collections::TryReserveError,
    error::Error,
    fmt::{self, Debug, Display, Formatter},
};

use super::{Scratch, ScratchFull};

/// Input recovered when a scratch collection cannot fit the next value
///
/// Convert to [`ScratchFull`] with `?` to drop the recovered input instead
#[derive(Debug)]
pub struct Rejected<T, Rest = (), Prefix = ()> {
    /// First value that did not fit
    pub value: T,
    /// Unconsumed iterator for extend and collect, otherwise `()`
    pub rest: Rest,
    /// Vector of accepted values for collect, otherwise `()`
    pub prefix: Prefix,
}

impl<T> Rejected<T> {
    fn single(value: T) -> Self {
        Self {
            value,
            rest: (),
            prefix: (),
        }
    }
}

impl<T, R, P> From<Rejected<T, R, P>> for ScratchFull {
    fn from(_: Rejected<T, R, P>) -> Self {
        Self
    }
}

impl<T, R, P> Display for Rejected<T, R, P> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(&ScratchFull, f)
    }
}

impl<T: Debug, R: Debug, P: Debug> Error for Rejected<T, R, P> {}

/// Fallible additions to a standard vector backed by [`Scratch`]
///
/// New vectors and vectors at the cursor grow by exactly the requested count.
/// When growth requires a move, the vector tries to double its capacity to
/// avoid leaving a hole for every addition. If doubling fails it retries with
/// the exact count. Extend and collect first try to reserve the iterator's
/// lower size hint. If it does not fit, they still accept values one at a time
///
/// ```
/// use bloodlust::{Scratch, ScratchVecExt};
/// use std::mem::MaybeUninit;
///
/// let mut bytes = [MaybeUninit::uninit(); 2];
/// let scratch = Scratch::new(&mut bytes);
/// let mut data = Vec::new_in(&scratch);
/// data.try_push(1_u8).unwrap();
/// let mut error = data.try_extend([2, 3, 4]).unwrap_err();
/// assert_eq!(data, [1, 2]);
/// assert_eq!(error.value, 3);
/// assert_eq!(error.rest.next(), Some(4));
/// ```
pub trait ScratchVecExt<T> {
    /// Appends one value or returns it with the vector unchanged
    fn try_push(&mut self, value: T) -> Result<(), Rejected<T>>;

    /// Appends as many values as fit. On failure the vector keeps the accepted
    /// prefix and the error owns the first rejected value and remaining iterator
    fn try_extend<I: IntoIterator<Item = T>>(
        &mut self,
        input: I,
    ) -> Result<(), Rejected<T, I::IntoIter>>;
}

pub(super) fn reserve<T, const SLOTS: usize>(
    list: &mut Vec<T, &Scratch<'_, SLOTS>>,
    additional: usize,
) -> Result<(), TryReserveError> {
    let capacity = list.capacity();
    let spare = capacity - list.len();
    if additional <= spare {
        return Ok(());
    }

    if capacity != 0 && size_of::<T>() != 0 {
        let scratch = list.allocator();
        let cursor = scratch.base.addr().get() + scratch.blocks.get().end;
        // a nonempty allocation ends at or before the cursor. Its capacity
        // is at most isize::MAX, so capacity + spare fits in usize
        if list.as_ptr().wrapping_add(capacity).addr() != cursor
            && additional < capacity + spare
            && list.try_reserve_exact(capacity + spare).is_ok()
        {
            return Ok(());
        }
    }
    list.try_reserve_exact(additional)
}

impl<T, const SLOTS: usize> ScratchVecExt<T> for Vec<T, &Scratch<'_, SLOTS>> {
    fn try_push(&mut self, value: T) -> Result<(), Rejected<T>> {
        if reserve(self, 1).is_err() {
            return Err(Rejected::single(value));
        }
        let len = self.len();
        self.spare_capacity_mut()[0].write(value);
        // SAFETY: reserve proved len + 1 fits even for a zero-sized element,
        // and the write initialized exactly the first spare slot
        unsafe { self.set_len(len + 1) };
        Ok(())
    }

    fn try_extend<I: IntoIterator<Item = T>>(
        &mut self,
        input: I,
    ) -> Result<(), Rejected<T, I::IntoIter>> {
        let mut rest = input.into_iter();
        // an iterator can allocate its items from the same scratch buffer
        let _ = reserve(self, rest.size_hint().0);
        while let Some(value) = rest.next() {
            if let Err(Rejected { value, .. }) = self.try_push(value) {
                return Err(Rejected {
                    value,
                    rest,
                    prefix: (),
                });
            }
        }
        Ok(())
    }
}

/// The finished vector, or all the input split at the first value that did not fit
pub type CollectResult<T, I, A> = Result<Vec<T, A>, Rejected<T, I, Vec<T, A>>>;

impl<const SLOTS: usize> Scratch<'_, SLOTS> {
    /// Boxes a value in this scope or returns the original value
    pub fn try_box<T>(&self, value: T) -> Result<Box<T, &Self>, Rejected<T>> {
        let Ok(block) = self.allocate(Layout::new::<T>()) else {
            return Err(Rejected::single(value));
        };
        let ptr = block.cast::<T>().as_ptr();
        // SAFETY: this exact layout holds one T, including an aligned non-null
        // pointer for a ZST. The write initializes it and the box takes sole
        // ownership with the very same allocator reference
        unsafe {
            ptr.write(value);
            Ok(Box::from_raw_in(ptr, self))
        }
    }

    /// Collects an iterator without losing the prefix, rejected value or
    /// remaining iterator on exhaustion. See [`Rejected`]
    pub fn try_collect<I: IntoIterator>(
        &self,
        input: I,
    ) -> CollectResult<I::Item, I::IntoIter, &Self> {
        let mut prefix = Vec::new_in(self);
        match prefix.try_extend(input) {
            Ok(()) => Ok(prefix),
            Err(Rejected { value, rest, .. }) => Err(Rejected {
                value,
                rest,
                prefix,
            }),
        }
    }
}
