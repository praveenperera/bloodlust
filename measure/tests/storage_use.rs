//! Counts the bytes that lists need on the heap and in fixed storage
//!
//! The numbers do not depend on the machine, so `docs/performance.md` quotes them

use std::{alloc::System, array, mem::MaybeUninit};

use bloodlust::{Counting, Limits, Run, Scratch, ScratchVecExt, check, prepare_thread};
use bloodlust_measure::storage::{BUFFER, GROUPS, group};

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
    prepare_thread().unwrap();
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
