//! Diagnostic workload: calls of a function that does almost nothing
//!
//! It shows the fixed cost of a guard in nanoseconds. Its percentages describe no real program

use std::{hint::black_box, marker::PhantomData};

use color_eyre::eyre::{Result, ensure};

use crate::worker::Workload;

const CALLS: u64 = 4096;

/// Function without real work under the contract of one variant
pub trait Empties {
    /// Returns its argument, through a free function that is never inlined
    fn empty(value: u64) -> u64;
}

/// Empty workload of one variant
pub struct EmptyWorkload<V>(PhantomData<V>);

impl<V: Empties> Workload for EmptyWorkload<V> {
    const OPERATIONS: u64 = CALLS;
    type State = u64;

    fn state() -> u64 {
        0
    }

    fn once(state: &mut u64) {
        *state = V::empty(0);
    }

    fn pass(state: &mut u64) -> u64 {
        let mut completed = 0;
        for call in 0..CALLS {
            *state = black_box(V::empty(black_box(call)));
            completed += 1;
        }

        completed
    }

    fn verify(_: &mut u64) -> Result<()> {
        for call in 0..CALLS {
            ensure!(V::empty(call) == call, "an empty call changed its argument");
        }

        Ok(())
    }

    fn verify_last(state: &u64) -> Result<()> {
        ensure!(*state == CALLS - 1, "the last call returned {state}");

        Ok(())
    }
}
