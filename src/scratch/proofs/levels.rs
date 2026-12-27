//! Counting on every level above a scope, for up to three ancestors

use super::*;

#[kani::proof]
#[kani::unwind(6)]
fn create() {
    let storage = any_storage();
    let (address, capacity) = (storage.address(), storage.capacity);
    // SAFETY: the storage is inside one object that nothing else uses
    let bytes = unsafe { std::slice::from_raw_parts_mut(storage.base.cast().as_ptr(), capacity) };
    let scratch: Scratch<'_, 4> = Scratch::with_slots(bytes);
    let state = State::of(&scratch);
    assert!(scratch.base.addr().get() == address && scratch.capacity() == capacity);
    assert!(state.holds(capacity) && state.used == 0 && state.end == 0 && state.live == 0);
    assert!(scratch.remaining() == capacity && scratch.peak() == 0);
    assert!(scratch.parent.is_none());
}

/// What the accessors return for any allowed state
#[kani::proof]
#[kani::unwind(6)]
fn read() {
    let storage = any_storage();
    let capacity = storage.capacity;
    let (scratch, state) = any_scratch::<4>(storage, None);
    assert!(scratch.used() == state.used && scratch.peak() == state.peak);
    assert!(scratch.remaining() == state.ceiling(capacity) - state.end);
    assert!(scratch.used() + scratch.remaining() <= capacity);
    kani::cover!(scratch.used() + scratch.remaining() < capacity);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Every interesting case can happen
    Reached,
    /// Every ancestor counts the same change
    Used,
    /// Every ancestor has the highest total as its peak
    Peak,
    /// A scope that is no ancestor does not change
    Apart,
}

const ALLOCATE: u8 = 0;
const FREE: u8 = 1;
const GROW: u8 = 2;
const SHRINK: u8 = 3;
const RESET: u8 = 4;
const DROP: u8 = 5;
const EXTEND: u8 = 6;

prove! {
    count_allocate = count::<ALLOCATE>, 5 => Reached Used Peak Apart;
    count_free = count::<FREE>, 5 => Reached Used Peak Apart;
    count_grow = count::<GROW>, 5 => Reached Used Peak Apart;
    count_shrink = count::<SHRINK>, 5 => Reached Used Peak Apart;
    count_extend = count::<EXTEND>, 5 => Reached Used Peak Apart;
    count_reset = count::<RESET>, 5 => Reached Used Peak Apart;
    count_drop = count::<DROP>, 5 => Reached Used Peak Apart;
}

/// An ancestor with any counters and the same first byte as the scope below it
fn above<'a>(
    base: NonNull<u8>,
    parent: Option<&'a Scratch<'a, 1>>,
) -> ManuallyDrop<Scratch<'a, 1>> {
    let scratch = Scratch::empty(base, kani::any(), parent);
    scratch.used.set(kani::any());
    scratch.peak.set(kani::any());
    ManuallyDrop::new(scratch)
}

/// The total of `outer` includes that of `inner`, and the rest of it lies outside the range of
/// `inner`, see `Inv` in the Lean model
fn assume_includes(outer: &Scratch<'_, 1>, inner: &Scratch<'_, 1>) {
    kani::assume(outer.capacity <= MAX_OFFSET && inner.capacity <= outer.capacity);
    kani::assume(outer.used() >= inner.used());
    kani::assume(outer.used() - inner.used() <= outer.capacity - inner.capacity);
    kani::assume(outer.used() <= outer.peak() && outer.peak() <= outer.capacity);
}

/// An operation changes the total of every ancestor by the same amount as its own, and raises
/// each peak to the new total
fn count<const STEP: u8>(claim: Claim, storage: Storage) {
    let base = storage.base;
    let depth: usize = kani::any_where(|&depth| depth <= 3);
    let far = above(base, None);
    let middle = above(base, (depth == 3).then_some(&*far));
    let near = above(base, (depth >= 2).then_some(&*middle));
    let (mut scratch, before) = any_scratch::<1>(storage, (depth >= 1).then_some(&*near));
    assume_includes(&near, &scratch);
    assume_includes(&middle, &near);
    assume_includes(&far, &middle);
    let chain = [&*near, &*middle, &*far];
    let old = chain.map(|scope| (scope.used(), scope.peak()));

    let capacity = scratch.capacity;
    let layout = any_layout();
    let start: usize = kani::any();
    if matches!(STEP, FREE | GROW | SHRINK | EXTEND) {
        kani::assume(before.allows(start, layout.size()));
        kani::assume((base.addr().get() + start) & (layout.align() - 1) == 0);
    }
    match STEP {
        ALLOCATE => {
            let _ = (&*scratch).allocate(layout);
        }
        // SAFETY: a block with this layout is live at this position
        FREE => unsafe { (&*scratch).deallocate(base.add(start), layout) },
        GROW | SHRINK => {
            // the last block, so that it stays where it is. A move allocates and then frees
            kani::assume(start + layout.size() == before.end);
            let next = Layout::from_size_align(kani::any(), layout.align());
            kani::assume(next.as_ref().is_ok_and(|next| match STEP {
                GROW => next.size() >= layout.size(),
                _ => next.size() <= layout.size(),
            }));
            let next = next.unwrap();
            // SAFETY: a block with this layout is live at this position, and the new size is on
            // the right side of it
            let _ = unsafe {
                let ptr = base.add(start);
                if STEP == GROW {
                    (&*scratch).grow(ptr, layout, next)
                } else {
                    (&*scratch).shrink(ptr, layout, next)
                }
            };
        }
        EXTEND => {
            kani::assume(start + layout.size() == before.end);
            let _ = scratch.extend_last(base.addr().get() + before.end, kani::any());
        }
        RESET => {
            scratch.reset();
            let empty = State {
                end: 0,
                live: 0,
                padding: 0,
                slots: [None],
                used: 0,
                peak: 0,
            };
            assert!(State::of(&scratch) == empty);
            assert!(scratch.remaining() == capacity);
        }
        // SAFETY: the counters of the dropped scope stay readable, and nothing else is used
        _ => unsafe { ManuallyDrop::drop(&mut scratch) },
    }
    let now = if STEP == DROP { 0 } else { scratch.used() };
    for (level, scope) in chain.into_iter().enumerate() {
        let (used, peak) = old[level];
        match claim {
            Claim::Used if level < depth => assert!(scope.used() == used - before.used + now),
            Claim::Peak if level < depth => {
                assert!(scope.peak() == peak.max(scope.used()) && scope.peak() <= scope.capacity);
            }
            Claim::Apart if level >= depth => assert!((scope.used(), scope.peak()) == (used, peak)),
            _ => {}
        }
    }
    if claim == Claim::Reached {
        kani::cover!(depth == 3 && now != before.used);
        kani::cover!(STEP != FREE || before.padding > start);
    }
}
