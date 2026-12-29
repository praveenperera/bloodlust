//! Counts the bytes that lists need on the heap and in fixed storage
//!
//! The numbers do not depend on the machine, so `docs/performance.md` quotes them

use std::{alloc::System, array, mem::MaybeUninit};

use bloodlust::{Counting, Limits, Run, Scratch, ScratchVecExt, check, prepare_counting};
use bloodlust_measure::storage::{
    self, BUFFER, Fallible, Fixed, GROUPS, Heap, Method, Ordinary, Place, Retained, Room, Store,
    group,
};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

const VALUES: u32 = 1024;
const LIVE: usize = 4 * VALUES as usize;

/// Runs `body` on an aligned empty buffer and returns the most bytes it used
fn peak(body: impl FnOnce(&Scratch<'_>)) -> usize {
    let mut buffer = vec![MaybeUninit::<u128>::uninit(); BUFFER / 16];
    // SAFETY: the bytes belong to the vector, and uninitialized bytes stay valid for it
    let bytes = unsafe { buffer.align_to_mut::<MaybeUninit<u8>>().1 };
    let space = Scratch::new(bytes);
    body(&space);

    space.peak()
}

#[test]
fn one_list_only_uses_its_own_bytes() {
    let exact = peak(|space| {
        let mut list = Vec::new_in(space);
        for value in 0..VALUES {
            list.try_push(value).unwrap();
        }
    });
    assert_eq!(exact, LIVE);

    // `push` reserves more than it needs unless the length is a power of two
    let doubled = peak(|space| {
        let mut list = Vec::new_in(space);
        for value in 0..=VALUES {
            list.push(value);
        }
    });
    assert_eq!(doubled, 2 * LIVE);
}

#[test]
fn lists_that_grow_in_turn_leave_holes() {
    let fallible = peak(|space| {
        let mut groups = array::from_fn::<_, GROUPS, _>(|_| Vec::new_in(space));
        for value in 0..VALUES {
            groups[group(value)].try_push(value).unwrap();
        }
    });
    let ordinary = peak(|space| {
        let mut groups = array::from_fn::<_, GROUPS, _>(|_| Vec::new_in(space));
        for value in 0..VALUES {
            groups[group(value)].push(value);
        }
    });
    let reserved = peak(|space| {
        let mut groups = array::from_fn::<_, GROUPS, _>(|_| Vec::new_in(space));
        for group in &mut groups {
            group.try_reserve_exact(VALUES as usize / GROUPS).unwrap();
        }
        for value in 0..VALUES {
            groups[group(value)].try_push(value).unwrap();
        }
    });
    // the old blocks of a list stay behind, 4 + 8 + ... + 128 bytes of `try_push` for each group
    assert_eq!((fallible, ordinary, reserved), (8128, 7936, LIVE));
}

#[test]
fn the_heap_gets_a_request_for_each_growth() {
    prepare_counting().unwrap();
    let run = check(Limits::both(1_000, 1_000_000), || {
        let mut groups = array::from_fn::<_, GROUPS, _>(|_| Vec::new());
        for value in 0..VALUES {
            groups[group(value)].push(value);
        }
        groups
    })
    .unwrap();
    let Run::Within { usage, .. } = run else {
        panic!("{run:?}");
    };
    assert_eq!((usage.requests(), usage.bytes()), (80, 7936));
}

/// Inputs of the measured lists
fn inputs() -> Vec<Vec<u32>> {
    (0..256).map(storage::values).collect()
}

/// Runs every list workload on kept vectors with this room, and says whether they stayed as they were
fn stays<P: Place, M: Method<P::Storage>>(room: Room) -> bool {
    let mut state = Retained::<P, M>::with_room(room);
    for values in inputs() {
        Retained::<P, M>::list(&mut state, &values, |list| assert_eq!(list, values));
        Retained::<P, M>::known(&mut state, &values, |list| assert_eq!(list, values));
        Retained::<P, M>::groups(&mut state, &values, |_| {});
    }
    for targets in storage::batches() {
        Retained::<P, M>::keys(&mut state, &targets, |_| {});
    }

    Retained::<P, M>::verify_storage(&state).is_ok()
}

fn longest_key() -> usize {
    let mut longest = 0;
    let mut state = Retained::<Heap, Ordinary>::state();
    for targets in storage::batches() {
        Retained::<Heap, Ordinary>::keys(&mut state, &targets, |key| {
            longest = longest.max(key.map_or(0, <[u8]>::len));
        });
    }
    longest
}

#[test]
fn a_kept_vector_that_grows_is_noticed() {
    let inputs = inputs();
    let count = |values: &Vec<u32>, index| values.iter().filter(|v| group(**v) == index).count();
    let exact = Room {
        list: inputs.iter().map(Vec::len).max().unwrap(),
        group: inputs
            .iter()
            .flat_map(|values| (0..GROUPS).map(move |index| count(values, index)))
            .max()
            .unwrap(),
        key: longest_key(),
    };
    let short_list = Room {
        list: exact.list - 1,
        ..exact
    };
    let short_group = Room {
        group: exact.group - 1,
        ..exact
    };
    let short_key = Room {
        key: exact.key - 1,
        ..exact
    };
    for (room, expected) in [
        (Room::ENOUGH, true),
        (exact, true),
        (short_list, false),
        (short_group, false),
        (short_key, false),
    ] {
        assert_eq!(stays::<Heap, Ordinary>(room), expected, "{room:?}");
        assert_eq!(stays::<Fixed, Ordinary>(room), expected, "{room:?}");
        assert_eq!(stays::<Fixed, Fallible>(room), expected, "{room:?}");
    }
}

#[test]
fn kept_vectors_request_nothing() {
    fn requests<P: Place, M: Method<P::Storage>>(room: Room) -> u64 {
        let (inputs, batches) = (inputs(), storage::batches());
        let mut state = Retained::<P, M>::with_room(room);
        let run = check(Limits::both(1_000, 1_000_000), || {
            for values in &inputs {
                Retained::<P, M>::list(&mut state, values, |_| {});
                Retained::<P, M>::known(&mut state, values, |_| {});
                Retained::<P, M>::groups(&mut state, values, |_| {});
            }
            for targets in &batches {
                Retained::<P, M>::keys(&mut state, targets, |_| {});
            }
        })
        .unwrap();
        let Run::Within { usage, .. } = run else {
            panic!("{run:?}");
        };
        usage.requests()
    }

    prepare_counting().unwrap();
    assert_eq!(requests::<Heap, Ordinary>(Room::ENOUGH), 0);
    assert_eq!(requests::<Fixed, Ordinary>(Room::ENOUGH), 0);
    assert_eq!(requests::<Fixed, Fallible>(Room::ENOUGH), 0);

    // one vector without room makes the count react
    let short = Room {
        list: 512,
        ..Room::ENOUGH
    };
    assert_eq!(requests::<Heap, Ordinary>(short), 1);
}
