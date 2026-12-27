//! Adding several values: from an iterator that can do anything, and from a slice
//!
//! `values` proves what one growth step does in any state of the allocator. Here each step is
//! replaced by [`any_reserve`], which does the worst that those proofs allow. So it does not matter
//! what an iterator or a clone allocates from the same buffer in between

use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::Relaxed};

use super::{values::any_vec, *};
use crate::scratch::{ScratchFull, ScratchVecExt, fallible::fill};

/// Most values of an iterator or a slice
const MOST: usize = 2;

type List<'a, T> = Vec<T, &'a Scratch<'a, 0>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Every interesting case can happen
    Reached,
    /// The length is right whenever foreign code runs, which is what it leaves behind if it panics
    Length,
    /// The number of new values is right, and what did not fit comes back
    Counted,
    /// Every new value is where it belongs
    Added,
    /// The old values stay, and nothing is written outside the new slots
    Kept,
    /// After a failure nothing has changed
    Failure,
}

prove! {
    fill_byte = fills::<u8>, 4 => Reached Length Counted Added Kept;
    fill_word = fills::<u32>, 4 => Reached Length Counted Added Kept;
    fill_unit = fills::<()>, 4 => Reached Length Counted;
}

prove! {
    grown:
    extend_byte = extends::<u8>, 4 => Reached Length Counted Added Kept;
    // where the values are takes too much memory to prove for words, see `docs/verification.md`
    extend_word = extends::<u32>, 4 => Reached Length Counted;
    extend_unit = extends::<()>, 4 => Reached Length Counted;
    slice_byte = slices::<u8>, 4 => Reached Length Counted Added Kept Failure;
    slice_word = slices::<u32>, 4 => Reached Length Counted Added Kept Failure;
    slice_unit = slices::<()>, 4 => Reached Length Counted Failure;
}

/// The position of the only value that [`any_reserve`] copies, which can be any
static WATCHED: AtomicUsize = AtomicUsize::new(0);

/// Stands for `reserve`, with every result that its proofs in `values` leave open
///
/// Without enough room, it fails and changes nothing, or the list moves to new memory with any
/// capacity that suffices. A list that stays where it is has less that could go wrong. The real
/// step keeps all values, and this one only the watched one, so a proof cannot rely on another
fn any_reserve<T, const SLOTS: usize>(
    list: &mut Vec<T, &Scratch<'_, SLOTS>>,
    additional: usize,
) -> Result<(), ScratchFull> {
    let (len, capacity) = (list.len(), list.capacity());
    if additional <= capacity - len {
        return Ok(());
    }
    let grown: usize = kani::any();
    let enough = len.checked_add(additional).is_some_and(|sum| sum <= grown);
    if size_of::<T>() == 0 || !enough || grown > MAX_OFFSET / size_of::<T>() {
        return Err(ScratchFull);
    }
    let watched = WATCHED.load(Relaxed);
    // SAFETY: the new memory is not empty and has room for `grown` values
    unsafe {
        let block = alloc(Layout::array::<T>(grown).unwrap()).cast::<T>();
        if watched < len {
            block.add(watched).write(list.as_ptr().add(watched).read());
        }
        let next = Vec::from_raw_parts_in(block, len, grown, *list.allocator());
        std::mem::forget(std::mem::replace(list, next));
    }
    Ok(())
}

/// Any list, with memory of its own
///
/// `reserve` is replaced, and nothing else that adds values looks at the allocator. So the other
/// blocks do not matter, and the solver is much faster without them
fn any_list<'a, T>(scratch: &'a Scratch<'a, 0>) -> List<'a, T> {
    let mut list = Vec::new_in(scratch);
    let capacity: usize = kani::any();
    if size_of::<T>() != 0 && capacity != 0 {
        kani::assume(capacity <= scratch.capacity / size_of::<T>());
        kani::assume(scratch.base.addr().get() & (align_of::<T>() - 1) == 0);
        // SAFETY: the buffer has room for all slots, and no list is ever dropped
        list =
            unsafe { Vec::from_raw_parts_in(scratch.base.cast().as_ptr(), 0, capacity, scratch) };
    }
    // SAFETY: Kani gives every byte a value, and `T` accepts every value
    unsafe { list.set_len(kani::any_where(|&len| len <= list.capacity())) };
    list
}

/// An iterator with any values and any hint, right or wrong
struct Source<'a, T> {
    values: [T; MOST],
    total: usize,
    given: usize,
    hint: usize,
    list: *const List<'a, T>,
    before: usize,
    claim: Claim,
}

impl<'a, T: kani::Arbitrary> Source<'a, T> {
    fn any(claim: Claim, list: &List<'a, T>) -> Self {
        Self {
            values: kani::any(),
            total: kani::any_where(|&total| total <= MOST),
            given: 0,
            hint: kani::any(),
            list,
            before: list.len(),
            claim,
        }
    }
}

impl<T: Copy> Iterator for Source<'_, T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        // SAFETY: the vector is alive, and Kani has no rule against a second reference
        let len = unsafe { (*self.list).len() };
        assert!(self.claim != Claim::Length || len == self.before + self.given);
        let value = (self.given < self.total).then(|| self.values[self.given]);
        self.given += usize::from(value.is_some());
        value
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.hint, None)
    }
}

/// Fills only free slots, and stops at the end of the iterator or the last slot
fn fills<T: kani::Arbitrary + Copy + PartialEq>(claim: Claim, storage: Storage) {
    let base = storage.base;
    let size = storage.capacity;
    let (scratch, before) = any_scratch::<0>(storage, None);
    let mut list = ManuallyDrop::new(any_vec::<T, 0>(&scratch, &before));
    let (ptr, len, capacity) = (list.as_ptr(), list.len(), list.capacity());
    let mut source = Source::any(claim, &list);
    let position: usize = kani::any();
    let kept = claim == Claim::Kept && position < size;
    // SAFETY: the position is inside the buffer, and Kani gives every byte a value
    let read = || unsafe { base.add(position).read() };
    let old = if kept { read() } else { 0 };

    let count: usize = kani::any_where(|&count| count <= capacity - len);
    // SAFETY: the list has at least `count` free slots
    let filled = unsafe { fill(&mut list, &mut source, count) };
    let added = source.total.min(count);
    match claim {
        Claim::Counted => {
            assert!((list.as_ptr(), list.capacity()) == (ptr, capacity));
            assert!(list.len() == len + added && source.given == added);
            // it ends early only when there is no value left
            assert!(filled == (added == count));
        }
        Claim::Added => {
            let index: usize = kani::any_where(|&index| index < MOST);
            assert!(index >= added || list[len + index] == source.values[index]);
        }
        Claim::Kept if kept => {
            let start = ptr.addr().wrapping_add(len * size_of::<T>());
            let offset = base.addr().get().wrapping_add(position).wrapping_sub(start);
            assert!(offset < added * size_of::<T>() || read() == old);
        }
        Claim::Reached => {
            kani::cover!(added == MOST && added < count && count < capacity - len);
            kani::cover!(filled && added == 1 && source.total == MOST);
            kani::cover!(size_of::<T>() == 0 || capacity == 0);
        }
        _ => {}
    }
}

/// Accepts values until one does not fit, and returns that one with the rest
fn extends<T: kani::Arbitrary + Copy + PartialEq>(claim: Claim, storage: Storage) {
    let scratch = ManuallyDrop::new(Scratch::empty(storage.base, storage.capacity, None));
    let mut list = ManuallyDrop::new(any_list::<T>(&scratch));
    let len = list.len();
    let source = Source::any(claim, &list);
    let (values, total) = (source.values, source.total);
    let watched = watch(claim, &list);
    let accepted = match list.try_extend(source) {
        Ok(()) => total,
        Err(rejected) => {
            let given = rejected.rest.given;
            if claim == Claim::Counted {
                assert!(given > 0 && given <= total);
                assert!(rejected.value == values[given - 1]);
            }
            if claim == Claim::Reached {
                kani::cover!(given == 1 && len > 0);
                kani::cover!(size_of::<T>() == 0 || given == MOST);
            }
            given - 1
        }
    };
    if claim == Claim::Counted {
        assert!(list.len() == len + accepted);
    }
    if claim == Claim::Reached {
        kani::cover!(accepted == MOST && len > 0);
        kani::cover!(total == 0);
    }
    watched.check(claim, &list, &values[..accepted]);
}

/// Any position in the new list, with the value that was there before
struct Watch<T> {
    index: usize,
    len: usize,
    old: Option<T>,
}

fn watch<T: Copy>(claim: Claim, list: &List<'_, T>) -> Watch<T> {
    let index: usize = kani::any();
    WATCHED.store(index, Relaxed);
    let kept = claim == Claim::Kept;
    Watch {
        index,
        len: list.len(),
        old: kept.then(|| list.get(index).copied()).flatten(),
    }
}

impl<T: Copy + PartialEq> Watch<T> {
    /// The old values are still in front, and the added ones follow in order
    fn check(&self, claim: Claim, list: &[T], added: &[T]) {
        if claim == Claim::Kept && self.index < self.len {
            assert!(self.old == Some(list[self.index]));
        }
        if claim == Claim::Added && self.index >= self.len && self.index - self.len < added.len() {
            assert!(list[self.index] == added[self.index - self.len]);
        }
    }
}

/// The vector that the clones of a slice go into, and its length before
static TARGET: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static BEFORE: AtomicUsize = AtomicUsize::new(0);

/// A value that looks at the length of the vector whenever it is cloned
#[derive(Copy, PartialEq, kani::Arbitrary)]
struct Watched<T>(T);

impl<T: Copy> Clone for Watched<T> {
    fn clone(&self) -> Self {
        let list = TARGET.load(Relaxed);
        if !list.is_null() {
            // SAFETY: only the claim `Length` sets it, to a vector of this type that is alive
            let len = unsafe { (*list.cast::<List<'_, Self>>()).len() };
            assert!(len == BEFORE.load(Relaxed));
        }
        Self(self.0)
    }
}

/// Adds all values or none, and none of them counts before the last clone is made
fn slices<T: kani::Arbitrary + Copy + PartialEq>(claim: Claim, storage: Storage) {
    let scratch = ManuallyDrop::new(Scratch::empty(storage.base, storage.capacity, None));
    let mut list = ManuallyDrop::new(any_list::<Watched<T>>(&scratch));
    let (ptr, len, capacity) = (list.as_ptr(), list.len(), list.capacity());
    let values: [Watched<T>; MOST] = kani::any();
    let count: usize = kani::any_where(|&count| count <= MOST);
    if claim == Claim::Length {
        TARGET.store((&raw mut *list).cast(), Relaxed);
        BEFORE.store(len, Relaxed);
    }
    let watched = watch(claim, &list);
    let result = list.try_extend_from_slice(&values[..count]);
    match claim {
        Claim::Counted => assert!(list.len() == if result.is_ok() { len + count } else { len }),
        Claim::Failure if result.is_err() => {
            assert!((list.as_ptr(), list.len(), list.capacity()) == (ptr, len, capacity));
        }
        Claim::Reached => {
            kani::cover!(result.is_ok() && count == MOST && len > 0);
            kani::cover!(result.is_ok() && count == 0);
            kani::cover!(size_of::<T>() == 0 || result.is_ok() && list.capacity() > capacity);
            kani::cover!(result.is_err() && len > 0);
        }
        _ => {}
    }
    let added = if result.is_ok() { count } else { 0 };
    watched.check(claim, &list, &values[..added]);
}
