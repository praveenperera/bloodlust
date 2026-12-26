//! Reserving a range for a child and giving it back, `slots` covers more slots

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Every interesting case can happen
    Reached,
    /// The range is inside the buffer, above the cursor, and has the requested length
    Inside,
    /// The range is apart from every other child
    Apart,
    /// The child starts empty and borrows from this parent
    Fresh,
    /// Exactly this range is added or removed, and the order stays
    Slots,
    /// Nothing else changes, and after a failure nothing at all
    Rest,
    /// The state satisfies the invariant
    Holds,
}

prove! {
    reserve_0 = reserve::<0>, 2 => Reached Inside Fresh Rest Holds;
    reserve_1 = reserve::<1>, 2 => Reached Inside Apart Fresh Slots Rest Holds;
    reserve_2 = reserve::<2>, 3 => Reached Inside Apart Fresh Slots Rest Holds;
    release_1 = release::<1>, 2 => Reached Slots Rest Holds;
    release_2 = release::<2>, 3 => Reached Slots Rest Holds;
}

fn child<'a, const N: usize>(
    parent: &'a Scratch<'a, N>,
    limit: Option<usize>,
) -> Option<ManuallyDrop<Scratch<'a, N>>> {
    match limit {
        Some(bytes) => parent.scope_with_limit(bytes),
        None => parent.scope(),
    }
    .ok()
    .map(ManuallyDrop::new)
}

/// The new child is inside the buffer, above the cursor and apart from every other child. The
/// parent records exactly this range, and otherwise nothing changes
fn reserve<const N: usize>(claim: Claim, storage: Storage) {
    let (address, capacity) = (storage.as_ptr().addr(), storage.len());
    let (parent, before) = any_scratch::<N>(storage, None);
    let limit: Option<usize> = kani::any();
    let result = child(&parent, limit);
    let after = State::of(&parent);
    if claim == Claim::Holds {
        assert!(after.holds(capacity));
    }
    let Some(child) = result else {
        match claim {
            Claim::Rest => assert!(after == before),
            Claim::Reached => kani::cover!(true),
            _ => {}
        }
        return;
    };
    let start = child.base.addr().get() - address;
    let range = (start, start + child.capacity);
    let empty = child.capacity == 0;
    match claim {
        Claim::Inside => {
            assert!(before.end <= range.0 && range.1 <= capacity);
            assert!(limit.is_none_or(|bytes| bytes == child.capacity));
        }
        Claim::Apart => {
            let index: usize = kani::any_where(|&index| index < N);
            if let Some(slot) = before.slots[index] {
                assert!(empty || range.1 <= slot.0 || slot.1 <= range.0);
            }
        }
        Claim::Fresh => {
            let fresh = State::of(&child);
            assert!(fresh.end == 0 && fresh.live == 0 && fresh.padding == 0);
            assert!(fresh.used == 0 && fresh.peak == 0);
            assert!(same(&fresh.slots, &[None; N]));
            assert!(child.scopes.ceiling() == child.capacity);
            assert!(
                child
                    .parent
                    .is_some_and(|scope| std::ptr::eq(scope, &*parent))
            );
        }
        Claim::Slots => assert!(empty || inserted(&before.slots, &after.slots, range)),
        Claim::Rest => {
            assert!(
                State {
                    slots: before.slots,
                    ..after
                } == before
            );
            assert!(!empty || after == before);
        }
        Claim::Reached => {
            kani::cover!(empty);
            kani::cover!(N == 0 || !empty && after.slots[N - 1].is_some());
        }
        Claim::Holds => {}
    }
}

/// Dropping any child gives back exactly its range and its use, whatever the others do
fn release<const N: usize>(claim: Claim, storage: Storage) {
    let base = NonNull::from(&mut *storage).cast::<u8>();
    let capacity = storage.len();
    let (parent, before) = any_scratch::<N>(storage, None);
    let index: usize = kani::any_where(|&index| index < N);
    kani::assume(before.slots[index].is_some());
    let range = before.slots[index].unwrap();

    // SAFETY: the range is inside the buffer
    let child = Scratch::empty(unsafe { base.add(range.0) }, len(range), Some(&*parent));
    child.used.set(kani::any());
    let used = child.used();
    // the use of the other children fits into their own ranges, see `usedBy` in the Lean model
    let others: usize = kani::any();
    let mut room = 0;
    let mut i = 0;
    while i < N {
        room += before.slots[i].filter(|_| i != index).map_or(0, len);
        i += 1;
    }
    kani::assume(used <= len(range) && others <= room);
    kani::assume(before.used - before.end == used + others);
    drop(child);

    let after = State::of(&parent);
    match claim {
        Claim::Slots => assert!(removed(&before.slots, &after.slots, index)),
        Claim::Rest => {
            assert!(after.used == before.used - used);
            assert!(
                State {
                    slots: before.slots,
                    used: before.used,
                    ..after
                } == before
            );
        }
        Claim::Holds => assert!(after.holds(capacity)),
        _ => kani::cover!(N == 1 || index + 1 < N && after.slots[index].is_some()),
    }
}
