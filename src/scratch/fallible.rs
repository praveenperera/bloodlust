//! Collection operations that preserve the input on exhaustion

use std::{
    alloc::{Allocator, Layout},
    error::Error,
    fmt::{self, Debug, Display, Formatter},
    mem::{forget, replace},
    ptr::NonNull,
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

    /// Appends a clone of every value, or nothing if they do not all fit
    ///
    /// If `clone` panics, the vector has the values it had before, and the clones
    /// made so far are dropped. The space reserved for them stays with the vector
    fn try_extend_from_slice(&mut self, values: &[T]) -> Result<(), ScratchFull>
    where
        T: Clone;
}

/// Makes room for `additional` more values, or changes nothing
#[inline]
pub(super) fn reserve<T, const SLOTS: usize>(
    list: &mut Vec<T, &Scratch<'_, SLOTS>>,
    additional: usize,
) -> Result<(), ScratchFull> {
    let spare = list.capacity() - list.len();
    if additional <= spare || extend(list, additional - spare) {
        return Ok(());
    }
    regrow(list, additional)
}

/// Adds exactly `missing` slots to a list whose block ends at the cursor
///
/// Returns false without any change if the list has no block, if another one
/// follows, or if the slots do not fit
#[inline]
fn extend<T, const SLOTS: usize>(list: &mut Vec<T, &Scratch<'_, SLOTS>>, missing: usize) -> bool {
    let (scratch, capacity) = (*list.allocator(), list.capacity());
    if capacity == 0 || size_of::<T>() == 0 {
        return false;
    }
    // so many slots cannot fit, and fewer bytes than that cannot overflow
    if missing > isize::MAX as usize / size_of::<T>() {
        return false;
    }
    let start = list.as_ptr().addr() - scratch.base.addr().get();
    let extended = scratch.extend_last(start + capacity * size_of::<T>(), missing * size_of::<T>());
    if extended {
        // SAFETY: the block of the list starts inside the buffer and now has room for
        // all these slots. A pointer from the buffer may reach the new ones too
        unsafe { adopt(list, scratch.base.add(start), capacity + missing) };
    }
    extended
}

/// Allocates the first block, or moves the list to the cursor
///
/// Only for a list that [`extend`] refused
#[cold]
#[inline(never)]
fn regrow<T, const SLOTS: usize>(
    list: &mut Vec<T, &Scratch<'_, SLOTS>>,
    additional: usize,
) -> Result<(), ScratchFull> {
    let (scratch, capacity) = (*list.allocator(), list.capacity());
    let needed = list.len().checked_add(additional).ok_or(ScratchFull)?;
    if size_of::<T>() == 0 {
        return Err(ScratchFull);
    }
    let end = list.as_ptr().wrapping_add(capacity).addr();
    if capacity != 0 && end == scratch.base.addr().get() + scratch.blocks.get().end {
        // the last block already failed to grow where it is, and a move needs even more room
        return Err(ScratchFull);
    }
    // the capacity of a list with a block is at most isize::MAX
    if needed < 2 * capacity && relocate(list, 2 * capacity).is_ok() {
        return Ok(());
    }
    relocate(list, needed)
}

/// Gives a list without a block, or with one that is not the last, a new block at the cursor
#[inline(always)]
fn relocate<T, const SLOTS: usize>(
    list: &mut Vec<T, &Scratch<'_, SLOTS>>,
    capacity: usize,
) -> Result<(), ScratchFull> {
    let layout = Layout::array::<T>(capacity).map_err(|_| ScratchFull)?;
    let (scratch, old) = (*list.allocator(), list.capacity());
    // SAFETY: the list owns a live block of its capacity, or none for zero bytes.
    // The new block has room for `capacity` values and starts with the old ones
    unsafe {
        let block = if old == 0 {
            scratch.allocate_block(layout)
        } else {
            let block = NonNull::new_unchecked(list.as_mut_ptr()).cast();
            scratch.relocate(block, list.len() * size_of::<T>(), layout)
        };
        adopt(list, block.map_err(|_| ScratchFull)?.cast(), capacity);
    }
    Ok(())
}

/// Gives a list the block that its old one became
///
/// # Safety
///
/// The block is live in the allocator of the list, has exactly the layout of
/// `capacity` values, and starts with the values of the list
#[inline]
unsafe fn adopt<T, A: Allocator + Copy>(list: &mut Vec<T, A>, block: NonNull<u8>, capacity: usize) {
    // SAFETY: guaranteed by the caller
    let adopted = unsafe {
        let start = block.cast().as_ptr();
        Vec::from_raw_parts_in(start, list.len(), capacity, *list.allocator())
    };
    // the values have a new owner, and forgetting the old one runs no code
    forget(replace(list, adopted));
}

/// Moves up to `count` values into the free slots, and returns false if the iterator ends before
///
/// The iterator can panic or allocate from the same buffer. The list has the right
/// length each time it runs, and nothing else can use its slots
///
/// # Safety
///
/// The list has at least `count` free slots
#[inline]
pub(super) unsafe fn fill<T, A: Allocator>(
    list: &mut Vec<T, A>,
    values: &mut impl Iterator<Item = T>,
    count: usize,
) -> bool {
    // a loop of its own, and an address that is only read once, are what the compiler
    // turns into a copy
    let (slots, start) = (list.as_mut_ptr(), list.len());
    for len in start..start + count {
        let Some(value) = values.next() else {
            return false;
        };
        // SAFETY: the slot at `len` is the first free one, and the list cannot move as
        // long as it is borrowed. The write initializes exactly this slot
        unsafe {
            slots.add(len).write(value);
            list.set_len(len + 1);
        }
    }
    true
}

impl<T, const SLOTS: usize> ScratchVecExt<T> for Vec<T, &Scratch<'_, SLOTS>> {
    #[inline(always)]
    fn try_push(&mut self, value: T) -> Result<(), Rejected<T>> {
        // read once, because growing does not change it
        let len = self.len();
        if len == self.capacity() && reserve(self, 1).is_err() {
            return Err(Rejected::single(value));
        }
        // SAFETY: there was a free slot, or `reserve` made one, and this is the first.
        // The write initializes exactly this slot, also for a zero-sized value
        unsafe {
            self.as_mut_ptr().add(len).write(value);
            self.set_len(len + 1);
        }
        Ok(())
    }

    fn try_extend<I: IntoIterator<Item = T>>(
        &mut self,
        input: I,
    ) -> Result<(), Rejected<T, I::IntoIter>> {
        let mut rest = input.into_iter();
        let promised = rest.size_hint().0;
        // if this fails, the values that do fit are still accepted
        // SAFETY: there is room for `promised` values
        if reserve(self, promised).is_ok() && !unsafe { fill(self, &mut rest, promised) } {
            return Ok(());
        }
        loop {
            let spare = self.capacity() - self.len();
            // SAFETY: these are all free slots
            if !unsafe { fill(self, &mut rest, spare) } {
                return Ok(());
            }
            let Some(value) = rest.next() else {
                return Ok(());
            };
            if let Err(Rejected { value, .. }) = self.try_push(value) {
                return Err(Rejected {
                    value,
                    rest,
                    prefix: (),
                });
            }
        }
    }

    fn try_extend_from_slice(&mut self, values: &[T]) -> Result<(), ScratchFull>
    where
        T: Clone,
    {
        reserve(self, values.len())?;
        let len = self.len();
        self.spare_capacity_mut()[..values.len()].write_clone_of_slice(values);
        // SAFETY: `reserve` made room for these values, and all of them are written
        unsafe { self.set_len(len + values.len()) };
        Ok(())
    }
}

/// The finished vector, or all the input split at the first value that did not fit
pub type CollectResult<T, I, A> = Result<Vec<T, A>, Rejected<T, I, Vec<T, A>>>;

impl<const SLOTS: usize> Scratch<'_, SLOTS> {
    /// Boxes a value in this scope or returns the original value
    #[inline(always)]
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
