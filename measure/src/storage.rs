//! Workloads that build lists of unknown length, on the heap and in storage that is reused
//!
//! [`KeysWorkload`] is the program of the `cache-key` fixture. The other two are the extremes for a
//! buffer that is filled from front to back: one list at its end, and many lists that all grow

mod keys;
mod stores;

use std::{hint::black_box, marker::PhantomData};

use color_eyre::eyre::{Result, ensure};
use serde::{Deserialize, Serialize};

pub use keys::{KeysWorkload, REQUESTS, Targets};
pub use stores::{BumpScope, FixedOrdinary, FixedTry, Fresh, Reused};

use crate::{
    noise,
    worker::{Job, Task, Workload},
};

/// Bytes of the reused buffer, enough for every operation
pub const BUFFER: usize = 128 * 1024;

/// Largest number of values in one list
pub const VALUES: usize = 1024;

/// Lists that grow at the same time
pub const GROUPS: usize = 16;

/// Inputs in one pass of [`ListWorkload`] and [`GroupsWorkload`]
pub const OPERATIONS: usize = 256;

/// What the lists are for
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Load {
    /// Cache keys for a batch of requests
    Keys,
    /// One list that grows at the end of the buffer
    List,
    /// One list whose length is known before the first value
    Known,
    /// Many lists that grow in turn
    Groups,
}

/// Where the lists are
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// [`Fresh`]
    Fresh,
    /// [`Reused`]
    Reused,
    /// [`FixedOrdinary`]
    FixedOrdinary,
    /// [`FixedTry`]
    FixedTry,
    /// [`BumpScope`]
    BumpScope,
}

/// Returns every load in every kind of storage
pub fn tasks() -> Vec<Task> {
    [
        tasks_in::<Fresh>(Kind::Fresh),
        tasks_in::<Reused>(Kind::Reused),
        tasks_in::<FixedOrdinary>(Kind::FixedOrdinary),
        tasks_in::<FixedTry>(Kind::FixedTry),
        tasks_in::<BumpScope>(Kind::BumpScope),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn tasks_in<S: Store + 'static>(kind: Kind) -> [Task; 4] {
    [
        Task::new::<KeysWorkload<S>>(Job::Storage(Load::Keys, kind)),
        Task::new::<ListWorkload<S, false>>(Job::Storage(Load::List, kind)),
        Task::new::<ListWorkload<S, true>>(Job::Storage(Load::Known, kind)),
        Task::new::<GroupsWorkload<S>>(Job::Storage(Load::Groups, kind)),
    ]
}

/// Way to get and grow lists, whose results only live until the callback returns
pub trait Store {
    /// Storage that outlives one operation
    type State;

    /// Prepares everything that is reused
    fn state() -> Self::State;

    /// Builds the keys of one batch
    fn keys(state: &mut Self::State, targets: &Targets, each: impl FnMut(Option<&[u8]>));

    /// Appends one value after another to one list
    fn list(state: &mut Self::State, values: &[u32], done: impl FnMut(&[u32]));

    /// Makes one list from an iterator that knows its length
    fn known(state: &mut Self::State, values: &[u32], done: impl FnMut(&[u32]));

    /// Appends each value to the list of its group, all in one pass
    fn groups(state: &mut Self::State, values: &[u32], each: impl FnMut(&[u32]));
}

/// Returns the group of a value
pub const fn group(value: u32) -> usize {
    value as usize % GROUPS
}

/// Values of one operation, whose number the code under test does not know in advance
pub fn values(operation: usize) -> Vec<u32> {
    let count = 1 + noise(21, operation as u64) as usize % VALUES;

    (0..count)
        .map(|index| noise(22, (operation * VALUES + index) as u64) as u32)
        .collect()
}

/// State of [`ListWorkload`] and [`GroupsWorkload`]
pub struct ValuesState<S: Store> {
    store: S::State,
    inputs: Vec<Vec<u32>>,
}

impl<S: Store> ValuesState<S> {
    fn new() -> Self {
        Self {
            store: S::state(),
            inputs: (0..OPERATIONS).map(values).collect(),
        }
    }
}

/// One list for each operation, the best case for storage with a cursor
///
/// `KNOWN` says whether the length is known in advance
pub struct ListWorkload<S, const KNOWN: bool>(PhantomData<S>);

impl<S: Store, const KNOWN: bool> ListWorkload<S, KNOWN> {
    #[inline(always)]
    fn list(store: &mut S::State, values: &[u32], done: impl FnMut(&[u32])) {
        if KNOWN {
            S::known(store, values, done);
        } else {
            S::list(store, values, done);
        }
    }

    fn check(state: &mut ValuesState<S>, expected: &[u32], operation: usize) -> Result<()> {
        let mut lists = 0;
        let mut equal = true;
        Self::list(&mut state.store, &state.inputs[operation], |list| {
            lists += 1;
            equal &= list == expected;
        });
        ensure!(
            lists == 1 && equal,
            "list {operation} differs from its input"
        );

        Ok(())
    }
}

impl<S: Store, const KNOWN: bool> Workload for ListWorkload<S, KNOWN> {
    const OPERATIONS: u64 = OPERATIONS as u64;
    type State = ValuesState<S>;

    fn state() -> Self::State {
        ValuesState::new()
    }

    fn once(state: &mut Self::State) {
        Self::list(&mut state.store, &state.inputs[0], |list| {
            black_box(list);
        });
    }

    fn pass(state: &mut Self::State) -> u64 {
        let mut completed = 0;
        for input in &state.inputs {
            Self::list(&mut state.store, black_box(input), |list| {
                black_box(list);
                completed += 1;
            });
        }

        completed
    }

    fn verify(state: &mut Self::State) -> Result<()> {
        for operation in 0..OPERATIONS {
            Self::check(state, &values(operation), operation)?;
        }

        let mut wrong = values(0);
        wrong[0] ^= 1;
        ensure!(
            Self::check(state, &wrong, 0).is_err(),
            "a changed value went unnoticed"
        );

        Ok(())
    }

    fn verify_last(_: &Self::State) -> Result<()> {
        // a list is gone when its callback returns, and every pass repeats the verified operations
        Ok(())
    }
}

/// Many lists that grow in turn, the worst case for storage with a cursor
pub struct GroupsWorkload<S>(PhantomData<S>);

impl<S: Store> GroupsWorkload<S> {
    fn check(state: &mut ValuesState<S>, expected: &[u32], operation: usize) -> Result<()> {
        let mut index = 0;
        let mut equal = true;
        S::groups(&mut state.store, &state.inputs[operation], |list| {
            let members = expected.iter().filter(|value| group(**value) == index);
            equal &= members.eq(list);
            index += 1;
        });
        ensure!(
            index == GROUPS && equal,
            "the groups of input {operation} are wrong"
        );

        Ok(())
    }
}

impl<S: Store> Workload for GroupsWorkload<S> {
    const OPERATIONS: u64 = OPERATIONS as u64;
    type State = ValuesState<S>;

    fn state() -> Self::State {
        ValuesState::new()
    }

    fn once(state: &mut Self::State) {
        S::groups(&mut state.store, &state.inputs[0], |list| {
            black_box(list);
        });
    }

    fn pass(state: &mut Self::State) -> u64 {
        let mut completed = 0;
        for input in &state.inputs {
            S::groups(&mut state.store, black_box(input), |list| {
                black_box(list);
            });
            completed += 1;
        }

        completed
    }

    fn verify(state: &mut Self::State) -> Result<()> {
        for operation in 0..OPERATIONS {
            Self::check(state, &values(operation), operation)?;
        }

        let mut wrong = values(0);
        wrong[0] ^= 1;
        ensure!(
            Self::check(state, &wrong, 0).is_err(),
            "a changed value went unnoticed"
        );

        Ok(())
    }

    fn verify_last(_: &Self::State) -> Result<()> {
        // the same as for one list
        Ok(())
    }
}
