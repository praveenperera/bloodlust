//! Storage that is made or grown while lists are in use, `retained` has the matched pair

use std::{
    alloc::{Allocator, Global},
    array,
    marker::PhantomData,
    mem::MaybeUninit,
};

use bloodlust::{Scratch, ScratchVecExt};
use bump_scope::Bump;
use cache_key::{KeyError, WORK};

use super::{
    BUFFER, FITS, GROUPS, Method, Ordinary, Store, group,
    keys::{Lists, Targets, build_key, is_tracking, request},
};

/// Builds one key after another in new lists, and passes them on when the batch is complete
#[inline(always)]
fn batch<M: Method<L> + Method<K>, L: Allocator + Copy, K: Allocator + Copy>(
    lists: L,
    keys: K,
    targets: &Targets,
    mut each: impl FnMut(Option<&[u8]>),
) {
    let mut batch = Vec::with_capacity_in(targets.len(), keys);
    for target in targets {
        let mut key = Vec::new_in(keys);
        let built = build_key::<M, _, _>(&mut Lists::new_in(lists), &mut key, request(target));
        batch.push(built.map(|()| key));
    }
    for key in &batch {
        each(key.as_deref());
    }
}

#[inline(always)]
fn append<M: Method<A>, A: Allocator>(
    mut list: Vec<u32, A>,
    values: &[u32],
    mut done: impl FnMut(&[u32]),
) {
    for value in values {
        M::push(&mut list, *value);
    }
    done(&list);
}

#[inline(always)]
fn collect<M: Method<A>, A: Allocator>(
    mut list: Vec<u32, A>,
    values: &[u32],
    mut done: impl FnMut(&[u32]),
) {
    M::extend(&mut list, values.iter().copied());
    done(&list);
}

#[inline(always)]
fn append_to_groups<M: Method<A>, A: Allocator>(
    groups: &mut [Vec<u32, A>; GROUPS],
    values: &[u32],
) {
    for value in values {
        M::push(&mut groups[group(*value)], *value);
    }
}

#[inline(always)]
fn new_groups<M: Method<A>, A: Allocator + Copy>(
    storage: A,
    values: &[u32],
    mut each: impl FnMut(&[u32]),
) {
    let mut groups = array::from_fn::<_, GROUPS, _>(|_| Vec::new_in(storage));
    append_to_groups::<M, _>(&mut groups, values);
    for group in &groups {
        each(group);
    }
}

/// New lists from the global allocator for every operation, filled with the methods `M`
pub struct Fresh<M>(PhantomData<M>);

impl<M: Method<Global>> Store for Fresh<M> {
    type State = ();

    fn state() {}

    #[inline(never)]
    fn keys((): &mut (), targets: &Targets, each: impl FnMut(Option<&[u8]>)) {
        batch::<M, _, _>(Global, Global, targets, each);
    }

    #[inline(never)]
    fn list((): &mut (), values: &[u32], done: impl FnMut(&[u32])) {
        append::<M, _>(Vec::new(), values, done);
    }

    #[inline(never)]
    fn known((): &mut (), values: &[u32], done: impl FnMut(&[u32])) {
        collect::<M, _>(Vec::new(), values, done);
    }

    #[inline(never)]
    fn groups((): &mut (), values: &[u32], each: impl FnMut(&[u32])) {
        new_groups::<M, _>(Global, values, each);
    }
}

/// Lists from the global allocator that are cleared and used again
pub struct Reused {
    lists: Lists<Global>,
    keys: Vec<(bool, Vec<u8>)>,
    list: Vec<u32>,
    groups: [Vec<u32>; GROUPS],
}

impl Store for Reused {
    type State = Self;

    fn state() -> Self {
        Self {
            lists: Lists::new_in(Global),
            keys: Vec::new(),
            list: Vec::new(),
            groups: Default::default(),
        }
    }

    #[inline(never)]
    fn keys(state: &mut Self, targets: &Targets, mut each: impl FnMut(Option<&[u8]>)) {
        state.keys.resize_with(targets.len(), Default::default);
        for (target, (built, key)) in targets.iter().zip(&mut state.keys) {
            state.lists.clear();
            key.clear();
            *built = build_key::<Ordinary, _, _>(&mut state.lists, key, request(target)).is_some();
        }
        for (built, key) in &state.keys {
            each(built.then_some(key));
        }
    }

    #[inline(never)]
    fn list(state: &mut Self, values: &[u32], mut done: impl FnMut(&[u32])) {
        state.list.clear();
        for value in values {
            state.list.push(*value);
        }
        done(&state.list);
    }

    #[inline(never)]
    fn known(state: &mut Self, values: &[u32], mut done: impl FnMut(&[u32])) {
        state.list.clear();
        state.list.extend(values.iter().copied());
        done(&state.list);
    }

    #[inline(never)]
    fn groups(state: &mut Self, values: &[u32], mut each: impl FnMut(&[u32])) {
        for group in &mut state.groups {
            group.clear();
        }
        append_to_groups::<Ordinary, _>(&mut state.groups, values);
        for group in &state.groups {
            each(group);
        }
    }
}

/// Fixed storage of [`Scratch`], with the methods that abort when it is full
pub struct FixedOrdinary;

/// Bytes for the lists of one request, more than [`WORK`] because `push` doubles a list
const ROUNDED_WORK: usize = 4 * WORK;

type Buffer = Box<[MaybeUninit<u8>]>;

impl Store for FixedOrdinary {
    type State = Buffer;

    fn state() -> Buffer {
        Box::new_uninit_slice(BUFFER)
    }

    #[inline(never)]
    fn keys(buffer: &mut Buffer, targets: &Targets, mut each: impl FnMut(Option<&[u8]>)) {
        let space = Scratch::new(buffer);
        let mut keys = Vec::with_capacity_in(targets.len(), &space);
        for target in targets {
            let mut key = Vec::new_in(&space);
            // every request gets a scope of its own, like in the fixture
            let built = space.scope_with_limit(ROUNDED_WORK).is_ok_and(|work| {
                build_key::<Ordinary, _, _>(&mut Lists::new_in(&work), &mut key, request(target))
                    .is_some()
            });
            keys.push(built.then_some(key));
        }
        for key in &keys {
            each(key.as_deref());
        }
    }

    #[inline(never)]
    fn list(buffer: &mut Buffer, values: &[u32], done: impl FnMut(&[u32])) {
        append::<Ordinary, _>(Vec::new_in(&Scratch::new(buffer)), values, done);
    }

    #[inline(never)]
    fn known(buffer: &mut Buffer, values: &[u32], done: impl FnMut(&[u32])) {
        collect::<Ordinary, _>(Vec::new_in(&Scratch::new(buffer)), values, done);
    }

    #[inline(never)]
    fn groups(buffer: &mut Buffer, values: &[u32], each: impl FnMut(&[u32])) {
        new_groups::<Ordinary, _>(&Scratch::new(buffer), values, each);
    }
}

/// Fixed storage of [`Scratch`], with the methods that return an error when it is full
pub struct FixedTry;

impl Store for FixedTry {
    type State = Buffer;

    fn state() -> Buffer {
        Box::new_uninit_slice(BUFFER)
    }

    #[inline(never)]
    fn keys(buffer: &mut Buffer, targets: &Targets, mut each: impl FnMut(Option<&[u8]>)) {
        let space = Scratch::new(buffer);
        let mut keys = Vec::new_in(&space);
        keys.try_reserve_exact(targets.len()).expect(FITS);
        for target in targets {
            let key = match cache_key::build_key(&space, WORK, request(target), is_tracking) {
                Ok(key) => Some(key),
                Err(KeyError::Refused(_)) => None,
                Err(KeyError::Full(_)) => panic!("{FITS}"),
            };
            keys.try_push(key).expect(FITS);
        }
        for key in &keys {
            each(key.as_ref().map(cache_key::Key::as_bytes));
        }
    }

    #[inline(never)]
    fn list(buffer: &mut Buffer, values: &[u32], mut done: impl FnMut(&[u32])) {
        let space = Scratch::new(buffer);
        let mut list = Vec::new_in(&space);
        for value in values {
            list.try_push(*value).expect(FITS);
        }
        done(&list);
    }

    #[inline(never)]
    fn known(buffer: &mut Buffer, values: &[u32], mut done: impl FnMut(&[u32])) {
        let space = Scratch::new(buffer);
        done(&space.try_collect(values.iter().copied()).expect(FITS));
    }

    #[inline(never)]
    fn groups(buffer: &mut Buffer, values: &[u32], mut each: impl FnMut(&[u32])) {
        let space = Scratch::new(buffer);
        let mut groups = array::from_fn::<_, GROUPS, _>(|_| Vec::new_in(&space));
        for value in values {
            groups[group(*value)].try_push(*value).expect(FITS);
        }
        for group in &groups {
            each(group);
        }
    }
}

/// Growing storage of `bump-scope`, emptied after every operation
pub struct BumpScope;

impl Store for BumpScope {
    type State = Bump<'static>;

    fn state() -> Self::State {
        Bump::new()
    }

    #[inline(never)]
    fn keys(bump: &mut Self::State, targets: &Targets, each: impl FnMut(Option<&[u8]>)) {
        batch::<Ordinary, _, _>(&*bump, &*bump, targets, each);
        bump.reset();
    }

    #[inline(never)]
    fn list(bump: &mut Self::State, values: &[u32], done: impl FnMut(&[u32])) {
        append::<Ordinary, _>(Vec::new_in(&*bump), values, done);
        bump.reset();
    }

    #[inline(never)]
    fn known(bump: &mut Self::State, values: &[u32], done: impl FnMut(&[u32])) {
        collect::<Ordinary, _>(Vec::new_in(&*bump), values, done);
        bump.reset();
    }

    #[inline(never)]
    fn groups(bump: &mut Self::State, values: &[u32], each: impl FnMut(&[u32])) {
        new_groups::<Ordinary, _>(&*bump, values, each);
        bump.reset();
    }
}
