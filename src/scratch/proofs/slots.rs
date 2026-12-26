//! Choosing, recording and releasing ranges, for a fixed number of slots and any `usize` positions

use super::*;
use crate::scratch::scopes::Scopes;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Every interesting case can happen
    Reached,
    /// The range is between the cursor and the end, and has the requested length
    Inside,
    /// The range is apart from every other child
    Apart,
    /// Exactly this range is added or removed, and the order stays
    Slots,
    /// Without a limit the child gets the largest range
    Largest,
    /// A refusal means that no slot is free or the limit fits nowhere, and it changes nothing
    Refusal,
}

prove! {
    place_0 = place::<0>, 2 => Reached Inside Largest Refusal;
    place_1 = place::<1>, 2 => Reached Inside Apart Slots Largest Refusal;
    place_2 = place::<2>, 3 => Reached Inside Apart Slots Largest Refusal;
    place_3 = place::<3>, 4 => Reached Inside Apart Slots Largest Refusal;
    place_4 = place::<4>, 5 => Reached Inside Apart Slots Largest Refusal;
    remove_1 = remove::<1>, 2 => Reached Slots;
    remove_2 = remove::<2>, 3 => Reached Slots;
    remove_3 = remove::<3>, 4 => Reached Slots;
    remove_4 = remove::<4>, 5 => Reached Slots;
}

/// Any slots that satisfy the invariant, with the cursor and the length of the buffer
fn any_slots<const N: usize>() -> (Scopes<N>, Slots<N>, usize, usize) {
    let (cursor, capacity) = (kani::any(), kani::any());
    let scopes = Scopes::new(capacity);
    fill(&scopes);
    let slots = ranges(&scopes);
    kani::assume(cursor <= capacity && ordered(&slots, cursor, capacity));
    (scopes, slots, cursor, capacity)
}

fn place<const N: usize>(claim: Claim, _: Storage) {
    let (scopes, before, cursor, capacity) = any_slots::<N>();
    let limit: Option<usize> = kani::any();
    // any free range
    let free: Range = kani::any();
    kani::assume(cursor <= free.0 && free.0 < free.1 && free.1 <= capacity);
    let mut i = 0;
    while i < N {
        kani::assume(before[i].is_none_or(|slot| free.1 <= slot.0 || slot.1 <= free.0));
        i += 1;
    }
    let slot = N > 0 && before[N - 1].is_none();

    let Ok(span) = scopes.reserve(cursor, limit) else {
        match claim {
            Claim::Refusal => {
                assert!(!slot || limit.is_some_and(|bytes| bytes > len(free)));
                assert!(same(&ranges(&scopes), &before));
            }
            Claim::Reached => kani::cover!(true),
            _ => {}
        }
        return;
    };
    let after = ranges(&scopes);
    let range = (span.start, span.end);
    let empty = range.0 == range.1;
    match claim {
        Claim::Inside => {
            assert!(cursor <= range.0 && range.0 <= range.1 && range.1 <= capacity);
            assert!(limit.is_none_or(|bytes| bytes == len(range)));
        }
        Claim::Apart => {
            let index: usize = kani::any_where(|&index| index < N);
            if let Some(slot) = before[index] {
                assert!(empty || range.1 <= slot.0 || slot.1 <= range.0);
            }
        }
        Claim::Slots => {
            assert!(ordered(&after, cursor, capacity));
            assert!(if empty {
                same(&after, &before)
            } else {
                inserted(&before, &after, range)
            });
        }
        Claim::Largest => {
            assert!(limit.is_some() || len(range) >= len(free));
            assert!(slot || empty);
        }
        Claim::Reached => {
            kani::cover!(empty);
            kani::cover!(N == 0 || !empty && after[N - 1].is_some());
        }
        Claim::Refusal => {}
    }
}

/// Releasing the start of any child removes exactly its range
fn remove<const N: usize>(claim: Claim, _: Storage) {
    let (scopes, before, cursor, capacity) = any_slots::<N>();
    let index: usize = kani::any_where(|&index| index < N);
    kani::assume(before[index].is_some());
    scopes.release(before[index].unwrap().0);

    let after = ranges(&scopes);
    if claim == Claim::Slots {
        assert!(removed(&before, &after, index));
        assert!(ordered(&after, cursor, capacity));
    } else {
        kani::cover!(N == 1 || index + 1 < N && after[index].is_some());
    }
}
