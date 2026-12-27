//! Allocating, freeing, growing and shrinking one block

use super::*;

/// A live block, relative to the buffer of its scope
#[derive(Clone, Copy, PartialEq, Eq, kani::Arbitrary)]
struct Block {
    start: usize,
    size: usize,
}

impl Block {
    fn of(block: NonNull<[u8]>, base: usize) -> Self {
        Self {
            start: block.cast::<u8>().addr().get() - base,
            size: block.len(),
        }
    }

    fn end(self) -> usize {
        self.start + self.size
    }

    /// Nonempty and below the cursor
    fn fits(self, cursor: usize) -> bool {
        self.size > 0 && self.size <= cursor && self.start <= cursor - self.size
    }

    fn disjoint(self, other: Self) -> bool {
        self.end() <= other.start || other.end() <= self.start
    }
}

impl<const N: usize> State<N> {
    /// The part of the invariant about live blocks, for any two of them
    ///
    /// The cursor is behind `one`, `two` and `top`. While padding is tracked, `top` is the last
    /// block, it ends at the cursor, and nothing else reaches into the padding in front of it.
    /// The live count covers all blocks that are different
    fn covers(&self, one: Option<Block>, two: Option<Block>, top: Block) -> bool {
        let tracked = self.padding > 0;
        let is_top = |block| tracked && block == top;
        let allowed = |block: Block| {
            block.fits(self.end)
                && (!tracked || block == top || block.end() <= top.start - self.padding)
        };
        let counted = |block: Option<Block>| usize::from(block.is_some_and(|b| !is_top(b)));
        (!tracked || top.fits(self.end) && top.end() == self.end && self.padding <= top.start)
            && one.is_none_or(allowed)
            && two.is_none_or(allowed)
            && one.is_none_or(|one| two.is_none_or(|two| one.disjoint(two)))
            && usize::from(tracked) + counted(one) + counted(two) <= self.live
    }

    /// Exactly the cursor, padding and count after freeing `old`
    fn rewound(&self, before: &Self, old: Block) -> bool {
        self.live == before.live - 1
            && if self.live == 0 {
                self.end == 0 && self.padding == 0
            } else if old.end() == before.end {
                self.end == old.start - before.padding && self.padding == 0
            } else {
                self.end == before.end && self.padding == before.padding
            }
    }

    /// Exactly the counters after the cursor moved, with the highest cursor in between
    fn counted(&self, before: &Self, highest: usize) -> bool {
        self.used - self.end == before.used - before.end
            && self.peak == before.peak.max(before.used - before.end + highest)
    }

    /// A refused request really had no room, whatever the exact arithmetic is
    fn cannot_place(&self, address: usize, capacity: usize, layout: Layout) {
        let cursor = address + self.end;
        let pad: usize = kani::any_where(|&pad| pad < layout.align());
        if cursor
            .checked_add(pad)
            .is_some_and(|start| start & (layout.align() - 1) == 0)
        {
            let end = self.end as u128 + pad as u128 + layout.size() as u128;
            assert!(end > self.ceiling(capacity) as u128);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Every interesting case can happen
    Reached,
    /// The block has the size and alignment of the layout
    Shape,
    /// The block has the expected position
    Position,
    /// Cursor, padding, live count and reservations are exactly as expected
    Cursor,
    /// Used and peak bytes are exactly as expected
    Counters,
    /// The state satisfies the invariant
    Holds,
    /// The live blocks are in range and disjoint, and the padding belongs to the last one
    Apart,
    /// After a failure nothing has changed
    Failure,
}

prove! {
    allocate_1 = allocate::<1>, 2 => Reached Shape Position Cursor Counters Holds Apart Failure;
    allocate_4 = allocate::<4>, 5 => Reached Shape Position Cursor Counters Holds Apart Failure;
    refuse_0 = refuse::<0>, 2 => Reached Failure;
    refuse_1 = refuse::<1>, 2 => Reached Failure;
    free_1 = free::<1>, 2 => Reached Cursor Counters Holds Apart;
    free_4 = free::<4>, 5 => Reached Cursor Counters Holds Apart;
    nothing_1 = nothing::<1>, 2 => Reached Shape Cursor Failure;
    extend_1 = extend::<1>, 2 => Reached Cursor Counters Holds Apart Failure;
    extend_4 = extend::<4>, 5 => Reached Cursor Counters Holds Apart Failure;
    empty_1 = resize::<1, EMPTY>, 2 => Reached Shape Cursor Counters Holds Apart;
    keep_1 = resize::<1, KEEP>, 2 => Reached Shape Position Cursor Counters Holds Apart Failure;
}

// only the position of a moved block matters here, `contents` covers its bytes
prove! {
    record:
    move_1 = resize::<1, MOVE>, 2 => Reached Shape Position Cursor Counters Holds Apart Failure;
}

// the same operations on a buffer at any address, which Kani has no object for
prove! {
    wide:
    allocate_wide = allocate::<1>, 2 => Reached Shape Position Cursor Counters Holds Apart Failure;
    refuse_wide = refuse::<1>, 2 => Reached Failure;
    free_wide = free::<1>, 2 => Reached Cursor Counters Holds Apart;
    nothing_wide = nothing::<1>, 2 => Reached Shape Cursor Failure;
    extend_wide = extend::<1>, 2 => Reached Cursor Counters Holds Apart Failure;
    empty_wide = resize::<1, EMPTY>, 2 => Reached Shape Cursor Counters Holds Apart;
    keep_wide = resize::<1, KEEP>, 2 => Reached Shape Position Cursor Counters Holds Apart Failure;
    move_wide = resize::<1, MOVE>, 2 => Reached Shape Position Cursor Counters Holds Apart Failure;
}

fn aligned(address: usize, layout: Layout) -> bool {
    address & (layout.align() - 1) == 0
}

fn allocate<const N: usize>(claim: Claim, storage: Storage) {
    let (address, capacity) = (storage.address(), storage.capacity);
    let (scratch, before) = any_scratch::<N>(storage, None);
    let (other, top): (Option<Block>, _) = (kani::any(), kani::any());
    let occupied = other.is_some();
    if matches!(claim, Claim::Apart | Claim::Reached) {
        kani::assume(before.covers(None, other, top));
    }

    let layout = any_layout();
    let result = (&*scratch).allocate(layout);
    let after = State::of(&scratch);
    let Ok(block) = result else {
        match claim {
            Claim::Failure => assert!(after == before),
            Claim::Reached => kani::cover!(occupied),
            _ => {}
        }
        return;
    };
    let at = block.cast::<u8>().addr().get();
    if claim == Claim::Shape {
        assert!(block.len() == layout.size() && aligned(at, layout));
    }
    if layout.size() == 0 {
        if claim == Claim::Cursor {
            assert!(after == before);
        }
        return;
    }
    let new = Block::of(block, address);
    match claim {
        // the first aligned position
        Claim::Position => {
            assert!(new.start >= before.end && new.start - before.end < layout.align());
        }
        Claim::Cursor => {
            assert!(after.end == new.end() && after.padding == new.start - before.end);
            assert!(after.live == before.live + 1 && after.slots == before.slots);
        }
        Claim::Counters => assert!(after.counted(&before, after.end)),
        Claim::Holds => assert!(after.holds(capacity)),
        Claim::Apart => assert!(after.covers(Some(new), other, new)),
        Claim::Reached => {
            let full = new.end() == before.ceiling(capacity);
            kani::cover!(occupied && new.start > before.end && full);
        }
        Claim::Shape | Claim::Failure => {}
    }
}

/// A refusal means that the request really does not fit
fn refuse<const N: usize>(claim: Claim, storage: Storage) {
    let (address, capacity) = (storage.address(), storage.capacity);
    let (scratch, before) = any_scratch::<N>(storage, None);
    let layout = any_layout();
    if (&*scratch).allocate(layout).is_ok() {
        return;
    }
    if claim == Claim::Failure {
        before.cannot_place(address, capacity, layout);
    } else {
        kani::cover!(before.end > 0);
    }
}

/// Any live block of `scratch` and the layout with which it was allocated
fn any_old<const N: usize>(state: &State<N>, address: usize) -> (Block, Layout) {
    let layout = any_layout();
    let start: usize = kani::any();
    let old = Block {
        start,
        size: layout.size(),
    };
    kani::assume(old.fits(state.end));
    kani::assume(aligned(address + start, layout));
    (old, layout)
}

fn free<const N: usize>(claim: Claim, storage: Storage) {
    let base = storage.base;
    let capacity = storage.capacity;
    let (scratch, before) = any_scratch::<N>(storage, None);
    let (old, layout) = any_old(&before, base.addr().get());
    let (other, top): (Option<Block>, _) = (kani::any(), kani::any());
    let shared = other.is_some();
    kani::assume(before.covers(Some(old), other, top));

    // SAFETY: the block is live and has this layout
    unsafe { (&*scratch).deallocate(base.add(old.start), layout) };
    let after = State::of(&scratch);
    match claim {
        Claim::Cursor => assert!(after.rewound(&before, old) && after.slots == before.slots),
        Claim::Counters => assert!(after.counted(&before, before.end)),
        Claim::Holds => assert!(after.holds(capacity)),
        Claim::Apart => assert!(after.covers(None, other, top)),
        _ => {
            kani::cover!(shared && before.padding > 0 && old == top);
            kani::cover!(shared && before.padding > 0 && other == Some(top));
            kani::cover!(after.live == 0);
        }
    }
}

/// The last block gets longer where it is, as it does when it grows in place
///
/// A refusal means that it is not the last one, or that the bytes really do not fit
fn extend<const N: usize>(claim: Claim, storage: Storage) {
    let (address, capacity) = (storage.address(), storage.capacity);
    let (scratch, before) = any_scratch::<N>(storage, None);
    let (old, _) = any_old(&before, address);
    let (other, top): (Option<Block>, _) = (kani::any(), kani::any());
    let shared = other.is_some();
    kani::assume(before.covers(Some(old), other, top));
    let bytes: usize = kani::any_where(|&bytes| bytes <= isize::MAX as usize);
    let last = old.end() == before.end;
    let extended = scratch.extend_last(old.end(), bytes);
    let after = State::of(&scratch);
    if claim == Claim::Reached {
        kani::cover!(shared && extended && after.end == before.ceiling(capacity) && bytes > 0);
        kani::cover!(shared && last && !extended);
        kani::cover!(shared && !last && !extended);
        return;
    }
    if !extended {
        assert!(claim != Claim::Failure || after == before);
        let full = before.end as u128 + bytes as u128 > before.ceiling(capacity) as u128;
        assert!(claim != Claim::Failure || !last || full);
        return;
    }
    // cannot overflow when the new end is inside the buffer
    assert!(last && bytes <= capacity - before.end);
    let new = Block {
        start: old.start,
        size: old.size + bytes,
    };
    match claim {
        Claim::Cursor => {
            assert!(after.end == new.end() && after.padding == before.padding);
            assert!(after.live == before.live && after.slots == before.slots);
        }
        Claim::Counters => assert!(after.counted(&before, after.end)),
        Claim::Holds => assert!(after.holds(capacity)),
        Claim::Apart => assert!(after.covers(Some(new), other, new)),
        _ => {}
    }
}

/// An empty block takes no space, so freeing it changes nothing and growing it allocates
fn nothing<const N: usize>(claim: Claim, storage: Storage) {
    let address = storage.address();
    let (scratch, before) = any_scratch::<N>(storage, None);
    let (old, layout) = (any_layout(), any_layout());
    kani::assume(old.size() == 0);
    // SAFETY: an empty block has no bytes, and any aligned address stands for it
    unsafe { (&*scratch).deallocate(old.dangling_ptr(), old) };
    assert!(State::of(&scratch) == before);
    // SAFETY: as above, and no size is smaller than nothing
    let result = unsafe { (&*scratch).grow(old.dangling_ptr(), old, layout) };

    let after = State::of(&scratch);
    if claim == Claim::Reached {
        kani::cover!(result.is_err());
        kani::cover!(result.is_ok() && layout.size() > 0);
        return;
    }
    let Ok(block) = result else {
        assert!(claim != Claim::Failure || after == before);
        return;
    };
    if claim == Claim::Shape {
        let at = block.cast::<u8>().addr().get();
        assert!(block.len() == layout.size() && aligned(at, layout));
    }
    if claim == Claim::Cursor {
        if layout.size() == 0 {
            assert!(after == before);
            return;
        }
        let new = Block::of(block, address);
        assert!(new.start >= before.end && new.start - before.end < layout.align());
        assert!(after.end == new.end() && after.padding == new.start - before.end);
        assert!(after.live == before.live + 1 && after.slots == before.slots);
        assert!(after.counted(&before, after.end));
    }
}

/// The new layout is empty, the block stays, or the block moves
const EMPTY: u8 = 0;
const KEEP: u8 = 1;
const MOVE: u8 = 2;

/// Growing or shrinking, `contents` covers the bytes
fn resize<const N: usize, const CASE: u8>(claim: Claim, storage: Storage) {
    let base = storage.base;
    let (address, capacity) = (base.addr().get(), storage.capacity);
    let (scratch, before) = any_scratch::<N>(storage, None);
    let (old, old_layout) = any_old(&before, address);
    let (other, top): (Option<Block>, _) = (kani::any(), kani::any());
    let shared = other.is_some();
    kani::assume(before.covers(Some(old), other, top));
    let layout = any_layout();
    let last = old.end() == before.end;
    let stays = aligned(address + old.start, layout) && (last || layout.size() <= old.size);
    kani::assume(match CASE {
        EMPTY => layout.size() == 0,
        KEEP => layout.size() > 0 && stays,
        _ => layout.size() > 0 && !stays,
    });

    // SAFETY: the block is live and has the old layout, and the new size is on the right side of it
    let result = unsafe {
        let old_ptr = base.add(old.start);
        if layout.size() >= old.size {
            (&*scratch).grow(old_ptr, old_layout, layout)
        } else {
            (&*scratch).shrink(old_ptr, old_layout, layout)
        }
    };
    let after = State::of(&scratch);
    if claim == Claim::Reached {
        // a request for nothing cannot fail
        kani::cover!(shared && (CASE == EMPTY || result.is_err()));
        let grows = (last || !stays) && layout.size() > old.size;
        kani::cover!(shared && result.is_ok() && (CASE == EMPTY || grows));
        return;
    }
    let Ok(block) = result else {
        assert!(claim != Claim::Failure || after == before);
        return;
    };
    let at = block.cast::<u8>().addr().get();
    if claim == Claim::Shape {
        assert!(block.len() == layout.size() && aligned(at, layout));
    }
    if claim == Claim::Holds {
        assert!(after.holds(capacity));
    }
    if CASE == EMPTY {
        match claim {
            Claim::Cursor => assert!(after.rewound(&before, old) && after.slots == before.slots),
            Claim::Counters => assert!(after.counted(&before, before.end)),
            Claim::Apart => assert!(after.covers(None, other, top)),
            _ => {}
        }
        return;
    }
    let new = Block::of(block, address);
    match claim {
        Claim::Position => assert!(if stays {
            new.start == old.start
        } else {
            new.start >= before.end && new.start - before.end < layout.align()
        }),
        Claim::Cursor => {
            assert!(after.live == before.live && after.slots == before.slots);
            if stays {
                // only the last block moves the cursor
                assert!(after.padding == before.padding);
                assert!(after.end == if last { new.end() } else { before.end });
            } else {
                assert!(after.end == new.end() && after.padding == new.start - before.end);
            }
        }
        // both blocks of a move are live for a moment, below the new cursor
        Claim::Counters => assert!(after.counted(&before, after.end.max(before.end))),
        Claim::Apart => {
            let next_top = if last || !stays { new } else { top };
            assert!(stays || new.disjoint(old));
            assert!(after.covers(Some(new), other, next_top));
        }
        Claim::Reached | Claim::Shape | Claim::Holds | Claim::Failure => {}
    }
}
