//! The fallible operations on vectors and boxes, with the real `Vec` and `Box`

use std::mem::forget;

use super::*;
use crate::scratch::{ScratchVecExt, fallible::reserve};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Every interesting case can happen
    Reached,
    /// There is room for what was asked
    Room,
    /// The capacity is the exact count or twice the old capacity
    Exact,
    /// The vector owns exactly the block that the allocator has for it
    Owned,
    /// The new value is where it belongs
    Added,
    /// While the vector stays where it is, the bytes of the other values stay too
    Kept,
    /// If the vector moves, the copy includes the bytes of all other values
    Moved,
    /// After a failure nothing has changed, and a value is returned
    Failure,
}

prove! {
    record:
    reserve_bytes = reserves::<u8>, 3 => Reached Room Exact Owned Moved Failure;
    reserve_words = reserves::<u32>, 3 => Reached Room Exact Owned Moved Failure;
    reserve_units = reserves::<()>, 3 => Reached Room Exact Failure;
    push_byte = pushes::<u8>, 3 => Reached Added Kept Moved Failure;
    push_word = pushes::<u32>, 3 => Reached Added Kept Moved Failure;
    push_unit = pushes::<()>, 3 => Reached Added Failure;
    box_byte = boxes::<u8>, 3 => Reached Added Failure;
    box_wide = boxes::<u128>, 3 => Reached Added Failure;
    box_unit = boxes::<()>, 3 => Reached Added;
}

/// Any vector of `T` that this scope can own: no storage yet, or a live block at any position
///
/// The elements are whatever the memory contains, so `T` has to accept every value
pub(super) fn any_vec<'a, T, const N: usize>(
    scratch: &'a Scratch<'a, N>,
    state: &State<N>,
) -> Vec<T, &'a Scratch<'a, N>> {
    if size_of::<T>() == 0 {
        let mut list = Vec::new_in(scratch);
        // SAFETY: a zero-sized element needs no storage, and the capacity is `usize::MAX`
        unsafe { list.set_len(kani::any()) };
        return list;
    }
    let capacity: usize = kani::any();
    if capacity == 0 {
        return Vec::new_in(scratch);
    }
    let len = kani::any_where(|&len| len <= capacity);
    let start: usize = kani::any();
    kani::assume(capacity <= state.end / size_of::<T>());
    kani::assume(state.allows(start, capacity * size_of::<T>()));
    // SAFETY: the position is inside the buffer, and a live block of this layout can be there
    unsafe {
        let ptr = scratch.base.add(start);
        kani::assume(ptr.addr().get() & (align_of::<T>() - 1) == 0);
        Vec::from_raw_parts_in(ptr.cast().as_ptr(), len, capacity, scratch)
    }
}

/// `reserve` never overflows, never returns with less room than asked for, asks for nothing but
/// the exact count or twice the capacity, and changes nothing when it fails
fn reserves<T>(claim: Claim, storage: Storage) {
    let (scratch, before) = any_scratch::<0>(storage, None);
    let mut list = ManuallyDrop::new(any_vec::<T, 0>(&scratch, &before));
    let (ptr, len, capacity) = (list.as_ptr(), list.len(), list.capacity());
    let additional: usize = kani::any();
    let sized = size_of::<T>() > 0;
    let address = scratch.base.addr().get();
    let bytes = |capacity: usize| capacity * size_of::<T>();
    // only the last block can grow where it is
    let last = sized && capacity > 0 && ptr.addr() - address + bytes(capacity) == before.end;
    if reserve(&mut list, additional).is_err() {
        match claim {
            Claim::Failure => {
                assert!((list.as_ptr(), list.len(), list.capacity()) == (ptr, len, capacity));
                assert!(State::of(&scratch) == before);
                // a list at the cursor gets every slot that fits
                let room = (scratch.capacity - before.end) / size_of::<T>().max(1);
                assert!(!last || additional - (capacity - len) > room);
            }
            Claim::Reached => kani::cover!(!sized || len > 0),
            _ => {}
        }
        return;
    }
    match claim {
        Claim::Room => assert!(list.len() == len && list.capacity() - len >= additional),
        Claim::Exact if !sized || additional <= capacity - len => {
            assert!(list.capacity() == capacity && list.as_ptr() == ptr);
        }
        Claim::Exact => {
            let doubled = list.capacity() == 2 * capacity && list.as_ptr() != ptr;
            assert!(list.capacity() == len + additional || doubled);
        }
        Claim::Owned => {
            let after = State::of(&scratch);
            if additional <= capacity - len {
                assert!(after == before);
                return;
            }
            let start = list.as_ptr().addr() - address;
            assert!(after.end == start + bytes(list.capacity()));
            assert!(after.live == before.live + usize::from(capacity == 0));
            if last {
                assert!(list.as_ptr() == ptr && after.padding == before.padding);
            } else {
                assert!(start >= before.end && after.padding == start - before.end);
            }
        }
        Claim::Moved if list.as_ptr() == ptr || capacity == 0 => assert!(COPIES.count() == 0),
        Claim::Moved => {
            assert!(COPIES.count() == 1 && COPIES.len() >= bytes(len));
            assert!(COPIES.from() == ptr.addr() && COPIES.to() == list.as_ptr().addr());
        }
        Claim::Reached => {
            kani::cover!(!sized || list.capacity() > len + additional);
            // an earlier block, in front of more padding than it has bytes before it
            let start = || ptr.addr() - scratch.base.addr().get();
            kani::cover!(!sized || capacity > 0 && start() < before.padding);
            // the last block, extended up to the end of the buffer
            kani::cover!(!sized || last && scratch.remaining() == 0 && additional > capacity - len);
        }
        _ => {}
    }
}

/// A push adds exactly this value and keeps the others, or returns it and changes nothing
fn pushes<T: kani::Arbitrary + Copy + PartialEq>(claim: Claim, storage: Storage) {
    let (scratch, before) = any_scratch::<0>(storage, None);
    let mut list = ManuallyDrop::new(any_vec::<T, 0>(&scratch, &before));
    let (ptr, len, capacity) = (list.as_ptr(), list.len(), list.capacity());
    let sized = size_of::<T>() > 0;
    // any byte of the elements
    let byte: usize = kani::any();
    let keeps = matches!(claim, Claim::Kept | Claim::Moved) && byte < len * size_of::<T>();
    let read = || {
        // SAFETY: the byte belongs to an element, and Kani gives every byte a value
        unsafe { ptr.cast::<u8>().add(byte).read() }
    };
    let kept = if keeps && claim == Claim::Kept {
        read()
    } else {
        0
    };
    let value: T = kani::any();
    let result = list.try_push(value);
    let stays = list.as_ptr() == ptr;
    if keeps && claim == Claim::Kept {
        assert!(!stays || read() == kept);
    }
    if keeps && claim == Claim::Moved && !stays {
        assert!(COPIES.count() == 1 && COPIES.len() > byte);
        assert!(COPIES.from() == ptr.addr() && COPIES.to() == list.as_ptr().addr());
    }
    match (claim, result) {
        (Claim::Added, Ok(())) => {
            assert!(list.len() == len + 1 && list.capacity() > len);
            assert!(list[len] == value);
        }
        (Claim::Failure, Err(rejected)) => {
            assert!(rejected.value == value);
            assert!((list.as_ptr(), list.len(), list.capacity()) == (ptr, len, capacity));
            assert!(State::of(&scratch) == before);
        }
        (Claim::Reached, Ok(())) => kani::cover!(len > 0 && (!sized || list.as_ptr() != ptr)),
        (Claim::Reached, Err(_)) => kani::cover!(len > 0),
        _ => {}
    }
}

/// A box holds the value in one new block, or the value comes back and nothing changes
fn boxes<T: kani::Arbitrary + Copy + PartialEq>(claim: Claim, storage: Storage) {
    let (scratch, before) = any_scratch::<0>(storage, None);
    let value: T = kani::any();
    let blocks = usize::from(size_of::<T>() > 0);
    match (claim, scratch.try_box(value)) {
        (Claim::Added, Ok(boxed)) => {
            assert!(**ManuallyDrop::new(boxed) == value);
            assert!(scratch.blocks.get().live == before.live + blocks);
        }
        (Claim::Failure, Err(rejected)) => {
            assert!(rejected.value == value);
            assert!(State::of(&scratch) == before);
        }
        (Claim::Reached, result) => kani::cover!(result.is_ok()),
        (_, result) => forget(result),
    }
}
