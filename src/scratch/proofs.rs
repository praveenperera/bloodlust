//! Kani proofs of the allocator, run by `just prove-scratch`
//!
//! Each harness starts in an arbitrary state that satisfies the invariant, runs one operation of
//! the real code, and requires the exact next state and the invariant again. The buffer length,
//! the misalignment of its first byte, the layouts, the counters and the reservations are
//! symbolic, so neither the length of the history nor the size of the buffer is bounded.
//!
//! A scope can have any number of live blocks. A harness names at most three of them: the block
//! that the operation consumes, an arbitrary other block and the last one. Every property
//! concerns at most two blocks at a time, so an arbitrary choice covers them all. The Lean model
//! in `proofs/scratch/` repeats this step for complete lists of blocks and trees of scopes

// the assertions of Kani expand to a statement, which its compiler warns about in a match arm
#![allow(semicolon_in_expressions_from_non_local_macros)]

use std::{alloc::alloc, mem::ManuallyDrop, num::NonZero};

use recorded::{COPIES, FILLS};

use super::{
    Allocator, Blocks, Layout, MaybeUninit, NonNull, Scratch, padding,
    scopes::{Scopes, Span},
};

mod blocks;
mod contents;
mod levels;
mod lists;
mod recorded;
mod reservations;
mod slots;
mod values;

/// Kani keeps the number of an object in the upper 16 bits of an address, which leaves 47 bits
/// for an offset. The buffer and the bytes in front of it each get half of that
const MAX_OFFSET: usize = 1 << 46;

/// All that a scope keeps of the slice it borrows, see `levels::create`
#[derive(Clone, Copy)]
struct Storage {
    base: NonNull<u8>,
    capacity: usize,
}

impl Storage {
    fn address(self) -> usize {
        self.base.addr().get()
    }
}

/// A buffer of any length up to 2^46, at any address modulo every alignment up to 2^46
fn any_storage() -> Storage {
    let before: usize = kani::any_where(|&n| n < MAX_OFFSET);
    storage(before, MAX_OFFSET)
}

/// A small buffer, since one example is enough to show that a case can happen
fn small_storage() -> Storage {
    let before: usize = kani::any_where(|&n| n < 16);
    storage(before, 48)
}

/// A buffer in an array of fixed size, for the real operations on memory
fn tiny_storage() -> Storage {
    let object = Box::leak(Box::new([MaybeUninit::<u8>::uninit(); 16]));
    let (start, end): (usize, usize) = (kani::any(), kani::any());
    kani::assume(start <= 4 && start <= end && end <= object.len());
    Storage {
        base: NonNull::from(&mut object[start..end]).cast(),
        capacity: end - start,
    }
}

/// A buffer of any length that Rust allows, at any address
///
/// Kani has no object with such an address. So this one only has its position, and it is for proofs
/// that calculate with addresses and replace every access to memory, see `recorded`
fn wide_storage(max: usize) -> Storage {
    let address: NonZero<usize> = kani::any();
    Storage {
        base: NonNull::without_provenance(address),
        // the end of an allocation fits into an address, see "Allocation" in `std::ptr`
        capacity: kani::any_where(|&n| n <= max && n <= usize::MAX - address.get()),
    }
}

fn storage(before: usize, max: usize) -> Storage {
    let capacity: usize = kani::any_where(|&n| n <= max);
    // SAFETY: the object is nonempty, large enough and never freed
    let base = unsafe {
        let layout = Layout::from_size_align_unchecked(before + capacity + 1, 1);
        NonNull::new_unchecked(alloc(layout).add(before))
    };
    Storage { base, capacity }
}

/// Every layout, since an alignment is a power of two
fn any_layout() -> Layout {
    let shift: u32 = kani::any_where(|&shift| shift < usize::BITS);
    let layout = Layout::from_size_align(kani::any(), 1 << shift);
    kani::assume(layout.is_ok());
    layout.unwrap()
}

/// The bytes in front of the next aligned address, for every address and alignment
///
/// This also shows that there are none exactly when the address is aligned
#[kani::proof]
#[kani::unwind(65)]
fn paddings() {
    let address: usize = kani::any();
    for shift in 0..usize::BITS {
        let align = 1 << shift;
        let bytes = padding(address, align);
        // a multiple of a power of two has zeros in its low bits
        assert!(
            bytes < align && (address.wrapping_add(bytes) << (usize::BITS - 1 - shift)) << 1 == 0
        );
        assert!((bytes == 0) == (address & (align - 1) == 0));
    }
}

type Range = (usize, usize);

type Slots<const N: usize> = [Option<Range>; N];

/// Everything that an operation can change, for comparison before and after
///
/// Loops over slots here count with an index, since Kani then unrolls them exactly
#[derive(Clone, Copy)]
struct State<const N: usize> {
    end: usize,
    live: usize,
    padding: usize,
    slots: Slots<N>,
    used: usize,
    peak: usize,
}

impl<const N: usize> PartialEq for State<N> {
    fn eq(&self, other: &Self) -> bool {
        self.end == other.end
            && self.live == other.live
            && self.padding == other.padding
            && self.used == other.used
            && self.peak == other.peak
            && same(&self.slots, &other.slots)
    }
}

fn same<const N: usize>(left: &Slots<N>, right: &Slots<N>) -> bool {
    let mut same = true;
    let mut i = 0;
    while i < N {
        same &= left[i] == right[i];
        i += 1;
    }
    same
}

/// The range in each slot, where a free slot has the empty one at the end of the buffer
///
/// Any other empty range stays visible, and [`ordered`] rejects it
fn ranges<const N: usize>(scopes: &Scopes<N>, capacity: usize) -> Slots<N> {
    let mut slots = [None; N];
    let mut i = 0;
    while i < N {
        let Span { start, end } = scopes.slots[i].get();
        slots[i] = (start != capacity || end != capacity).then_some((start, end));
        i += 1;
    }
    slots
}

/// Puts any range or none into each slot of new scopes
fn fill<const N: usize>(scopes: &Scopes<N>) {
    let mut i = 0;
    while i < N {
        if kani::any() {
            scopes.slots[i].set(Span {
                start: kani::any(),
                end: kani::any(),
            });
        }
        i += 1;
    }
}

/// Reservations are nonempty, disjoint, in address order, from `low` on and inside the buffer,
/// with all empty slots after them
fn ordered<const N: usize>(slots: &Slots<N>, mut low: usize, capacity: usize) -> bool {
    let (mut open, mut ordered) = (false, true);
    let mut i = 0;
    while i < N {
        if let Some((start, end)) = slots[i] {
            ordered &= !open && low <= start && start < end;
            low = end;
        } else {
            open = true;
        }
        i += 1;
    }
    ordered && low <= capacity
}

fn len((start, end): Range) -> usize {
    end - start
}

/// `after` is `before` with `range` in its place, and `before` had a slot left
fn inserted<const N: usize>(before: &Slots<N>, after: &Slots<N>, range: Range) -> bool {
    let (mut found, mut placed) = (false, true);
    let mut i = 0;
    while i < N {
        let expected = if found {
            before[i - 1]
        } else if before[i].is_none_or(|old| old.0 > range.0) {
            found = true;
            Some(range)
        } else {
            before[i]
        };
        placed &= after[i] == expected;
        i += 1;
    }
    found && placed && before[N - 1].is_none()
}

/// `after` is `before` without the range at `index`
fn removed<const N: usize>(before: &Slots<N>, after: &Slots<N>, index: usize) -> bool {
    let mut removed = true;
    let mut i = 0;
    while i < N {
        let next = if i + 1 < N { before[i + 1] } else { None };
        removed &= after[i] == if i < index { before[i] } else { next };
        i += 1;
    }
    removed
}

impl<const N: usize> State<N> {
    fn of(scratch: &Scratch<'_, N>) -> Self {
        let Blocks { end, live, padding } = scratch.blocks.get();
        Self {
            end,
            live,
            padding,
            slots: ranges(&scratch.scopes, scratch.capacity),
            used: scratch.used(),
            peak: scratch.peak(),
        }
    }

    fn ceiling(&self, capacity: usize) -> usize {
        match self.slots.first() {
            Some(Some((start, _))) => *start,
            _ => capacity,
        }
    }

    /// A live block can be at `start`
    ///
    /// It is below the cursor. If it is the last one, then the tracked padding is in front of it.
    /// An earlier block can start before as many bytes as that padding has
    fn allows(&self, start: usize, size: usize) -> bool {
        self.live > 0
            && size > 0
            && size <= self.end
            && start <= self.end - size
            && (start + size < self.end || self.padding <= start)
    }

    /// The reservations are in order above the cursor, and the counters fit
    ///
    /// The use of all descendants fits into the reservations, so it fits above the first one
    fn holds(&self, capacity: usize) -> bool {
        ordered(&self.slots, self.end, capacity)
            && (self.live > 0 || (self.end == 0 && self.padding == 0))
            && self.padding <= self.end
            && self.end <= self.used
            && self.used - self.end <= capacity - self.ceiling(capacity)
            && self.used <= self.peak
            && self.peak <= capacity
    }
}

/// Any use by descendants and any highest use so far, as long as they fit into the buffer
fn any_counters<const N: usize>(scratch: &Scratch<'_, N>) {
    let end = scratch.blocks.get().end;
    kani::assume(end <= scratch.capacity);
    let nested = kani::any_where(|&nested| nested <= scratch.capacity - end);
    scratch.nested.set(nested);
    scratch.settled.set(kani::any());
}

/// Puts a new scope into an arbitrary state that satisfies the invariant
fn any_scratch<'a, const N: usize>(
    storage: Storage,
    parent: Option<&'a Scratch<'a, N>>,
) -> (ManuallyDrop<Scratch<'a, N>>, State<N>) {
    let scratch = Scratch::empty(storage.base, storage.capacity, parent);
    scratch.blocks.set(Blocks {
        end: kani::any(),
        live: kani::any(),
        padding: kani::any(),
    });
    fill(&scratch.scopes);
    any_counters(&scratch);
    let state = State::of(&scratch);
    kani::assume(state.holds(scratch.capacity));
    // blocks are nonempty and disjoint, see `BlocksIn.length_le` in the Lean model
    kani::assume(state.live <= state.end);
    (ManuallyDrop::new(scratch), state)
}

/// Makes one proof of each claim of a harness
///
/// One solver query for all claims takes minutes, and one for each takes seconds. They have the
/// same assumptions, and the claim `Reached` shows that a program can satisfy them. The number
/// limits how often Kani unrolls a loop, and it fails if a loop can go on
macro_rules! prove {
    // only the ranges of a copy matter
    (record: $($proofs:tt)*) => {
        prove! {
            [cfg_attr(
                kani,
                kani::stub(std::ptr::copy_nonoverlapping, recorded::record_copy),
                kani::stub(std::ptr::write_bytes, recorded::record_fill)
            )]
            [small_storage(), any_storage()]
            $($proofs)*
        }
    };
    // only addresses matter, and they are not limited to those of an object of Kani
    (wide: $($proofs:tt)*) => {
        prove! {
            [cfg_attr(
                kani,
                kani::stub(std::ptr::copy_nonoverlapping, recorded::record_copy),
                kani::stub(std::ptr::write_bytes, recorded::record_fill),
                kani::stub(std::ptr::NonNull::add, recorded::add_address)
            )]
            [wide_storage(48), wide_storage(isize::MAX as usize)]
            $($proofs)*
        }
    };
    // a growth step does anything that its own proofs allow, see `lists`
    (grown: $($proofs:tt)*) => {
        prove! {
            [cfg_attr(kani, kani::stub(crate::scratch::fallible::reserve, any_reserve))]
            [small_storage(), any_storage()]
            $($proofs)*
        }
    };
    ([$extra:meta] [$small:expr, $any:expr] $($name:ident = $harness:expr, $loops:literal => $($claim:ident)*;)*) => {$(
        #[allow(non_snake_case)]
        mod $name {
            use super::*;
            $(
                #[kani::proof]
                #[kani::unwind($loops)]
                #[$extra]
                fn $claim() {
                    let reached = matches!(Claim::$claim, Claim::Reached);
                    $harness(
                        Claim::$claim,
                        if reached { $small } else { $any },
                    );
                }
            )*
        }
    )*};
    ($($proofs:tt)*) => {
        prove! { [allow(non_snake_case)] [small_storage(), any_storage()] $($proofs)* }
    };
}
use prove;
