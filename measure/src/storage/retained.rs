//! The same vectors for all operations, on the heap or in a [`Scratch`] that stays alive
//!
//! Both sides run the code of [`Retained`] with the same capacities, which are enough for every
//! operation. So a difference between them comes from the place of the vectors and from the code
//! that their allocator adds to a method, and never from making or growing a vector

use std::{
    alloc::{Allocator, Global},
    array,
    marker::PhantomData,
};

use bloodlust::Scratch;
use color_eyre::eyre::{Result, ensure};

use super::{
    BUFFER, GROUPS, Method, Store, VALUES, group,
    keys::{BATCH, LONGEST, Lists, Targets, build_key, request},
};

/// Place for vectors that stay in use until the program ends
pub trait Place {
    /// Allocator of the vectors
    type Storage: Allocator + Copy;

    /// Prepares the storage
    fn storage() -> Self::Storage;

    /// Returns the most bytes that the storage ever lent, when it counts them
    fn peak(storage: Self::Storage) -> Option<usize>;
}

/// The global allocator
pub struct Heap;

impl Place for Heap {
    type Storage = Global;

    fn storage() -> Global {
        Global
    }

    fn peak(Global: Global) -> Option<usize> {
        None
    }
}

/// A [`Scratch`] that is never reset or dropped
pub struct Fixed;

impl Place for Fixed {
    type Storage = &'static Scratch<'static>;

    fn storage() -> Self::Storage {
        // the vectors borrow the `Scratch` next to them. A leaked one lives long enough without
        // a struct that refers to itself
        let buffer = Box::leak(Box::new_uninit_slice(BUFFER));
        Box::leak(Box::new(Scratch::new(buffer)))
    }

    fn peak(storage: Self::Storage) -> Option<usize> {
        Some(storage.peak())
    }
}

/// Numbers that the vectors have room for from the start
#[derive(Debug, Clone, Copy)]
pub struct Room {
    /// Numbers in the single list
    pub list: usize,
    /// Numbers in each of the [`GROUPS`] lists
    pub group: usize,
    /// Bytes in each key
    pub key: usize,
}

impl Room {
    /// Enough for every operation, and a power of two like the capacity that `push` ends with
    pub const ENOUGH: Self = Self {
        list: VALUES,
        group: 2 * VALUES / GROUPS,
        key: LONGEST,
    };
}

/// Vectors that every operation clears and fills again, with the methods `M`
///
/// The working lists of a request are kept as well. That leaves out the scope with a limit that
/// each request has in the fixture, because a list cannot outlive its scope
pub struct Retained<P, M>(PhantomData<(P, M)>);

/// The vectors of [`Retained`] and where they were when they were made
pub struct Vectors<A: Allocator> {
    storage: A,
    lists: Lists<A>,
    keys: [(bool, Vec<u8, A>); BATCH],
    list: Vec<u32, A>,
    groups: [Vec<u32, A>; GROUPS],
    homes: Vec<Home>,
    peak: Option<usize>,
}

/// Address and capacity of a vector
type Home = (usize, usize);

fn home<T, A: Allocator>(list: &Vec<T, A>) -> Home {
    (list.as_ptr().addr(), list.capacity())
}

impl<A: Allocator> Vectors<A> {
    fn homes(&self) -> impl Iterator<Item = Home> {
        let Lists {
            text,
            segments,
            parameters,
        } = &self.lists;

        [home(text), home(segments), home(parameters)]
            .into_iter()
            .chain(self.keys.iter().map(|(_, key)| home(key)))
            .chain([home(&self.list)])
            .chain(self.groups.iter().map(home))
    }
}

impl<P: Place, M> Retained<P, M> {
    /// Makes all vectors with room for as many values
    pub fn with_room(room: Room) -> Vectors<P::Storage> {
        let storage = P::storage();
        let mut vectors = Vectors {
            storage,
            lists: Lists::with_room_in(storage),
            keys: array::from_fn(|_| (false, Vec::with_capacity_in(room.key, storage))),
            list: Vec::with_capacity_in(room.list, storage),
            groups: array::from_fn(|_| Vec::with_capacity_in(room.group, storage)),
            homes: Vec::new(),
            peak: P::peak(storage),
        };
        vectors.homes = vectors.homes().collect();

        vectors
    }
}

impl<P: Place, M: Method<P::Storage>> Store for Retained<P, M> {
    type State = Vectors<P::Storage>;

    fn state() -> Self::State {
        Self::with_room(Room::ENOUGH)
    }

    #[inline(never)]
    fn keys(state: &mut Self::State, targets: &Targets, mut each: impl FnMut(Option<&[u8]>)) {
        for (target, (built, key)) in targets.iter().zip(&mut state.keys) {
            state.lists.clear();
            key.clear();
            *built = build_key::<M, _, _>(&mut state.lists, key, request(target)).is_some();
        }
        for (built, key) in &state.keys {
            each(built.then_some(key));
        }
    }

    #[inline(never)]
    fn list(state: &mut Self::State, values: &[u32], mut done: impl FnMut(&[u32])) {
        state.list.clear();
        for value in values {
            M::push(&mut state.list, *value);
        }
        done(&state.list);
    }

    #[inline(never)]
    fn known(state: &mut Self::State, values: &[u32], mut done: impl FnMut(&[u32])) {
        state.list.clear();
        M::extend(&mut state.list, values.iter().copied());
        done(&state.list);
    }

    #[inline(never)]
    fn groups(state: &mut Self::State, values: &[u32], mut each: impl FnMut(&[u32])) {
        for group in &mut state.groups {
            group.clear();
        }
        for value in values {
            M::push(&mut state.groups[group(*value)], *value);
        }
        for group in &state.groups {
            each(group);
        }
    }

    /// Fails when any vector ever grew
    ///
    /// Nothing here makes a capacity smaller, so one look after the last operation covers them
    /// all. A growth is also the only request that these vectors can make
    fn verify_storage(state: &Self::State) -> Result<()> {
        ensure!(
            state.homes().eq(state.homes.iter().copied()),
            "a kept vector grew or moved"
        );
        ensure!(
            P::peak(state.storage) == state.peak,
            "the storage of the kept vectors lent more bytes"
        );

        Ok(())
    }
}
