//! Runs the real adapter and scopes under Miri, without a substitute for either
//!
//! ```text
//! cargo +nightly-2026-08-21 miri test --test meter_miri
//! ```

#![cfg(feature = "budget")]

use std::{alloc::System, hint::black_box};

use bloodlust::{Counting, Limits, Run, check, prepare_counting};

#[path = "meter/adapter.rs"]
mod adapter;
#[path = "meter/scopes.rs"]
mod scopes;

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

#[test]
fn collections_keep_their_contents_while_measured() {
    prepare_counting().unwrap();

    let run = check(Limits::both(8, 1024), || {
        let mut numbers = Vec::with_capacity(2);
        for number in 0..8_u64 {
            numbers.push(number);
        }
        numbers.truncate(3);
        numbers.shrink_to_fit();

        // two live blocks, written through one while the other is borrowed
        let zeros = vec![0_u64; black_box(3)];
        let (first, rest) = numbers.split_at_mut(1);
        first[0] = rest[1] + zeros[2];
        numbers.into_boxed_slice()
    });

    match run {
        Ok(Run::Within { value, usage }) => {
            assert_eq!(*value, [2, 1, 2]);
            // capacities 2, 4 and 8, the shrink to 3, and the zeroed block
            assert_eq!(
                (usage.requests(), usage.bytes()),
                (5, 8 * (2 + 4 + 8 + 3 + 3))
            );
        }
        other => panic!("expected a run within its limits, got {other:?}"),
    }
}
