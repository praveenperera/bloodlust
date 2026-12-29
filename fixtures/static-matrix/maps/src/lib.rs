//! Hash table construction, growth and cleanup with two choices of hasher

use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, BuildHasherDefault, DefaultHasher, Hash, Hasher, RandomState},
    time::Instant,
};

use bloodlust::contract;
use hashbrown::raw::Fallibility;

type Fixed = BuildHasherDefault<DefaultHasher>;

// keep the operation identical for both hashers and both policies
macro_rules! growth {
    ($name:ident, $operation:ident) => {
        growth!($name, $operation, super::$operation::<super::RandomState>());
    };
    ($name:ident, $operation:ident, $random:expr) => {
        #[doc = concat!("Checks of `", stringify!($operation), "`")]
        pub mod $name {
            use super::{Fixed, contract};

            /// A fixed builder needs no file service
            #[contract(effects())]
            pub fn fixed() {
                super::$operation::<Fixed>();
            }

            /// Growth can request heap storage
            #[contract(effects(), no_alloc(runtime))]
            pub fn heap() {
                super::$operation::<Fixed>();
            }

            /// Seeding the default builder can open a file
            #[contract(effects())]
            pub fn seed() {
                $random;
            }

            /// The seed's file access is declared
            #[contract(effects(fs))]
            pub fn declared() {
                $random;
            }
        }
    };
}

fn insert_map<S: BuildHasher + Default>() {
    let mut map = HashMap::with_hasher(S::default());
    map.insert(1u32, 2u32);
}

fn insert_set<S: BuildHasher + Default>() {
    let mut set = HashSet::with_hasher(S::default());
    set.insert(1u32);
}

fn entry_map<S: BuildHasher + Default>() {
    let mut map = HashMap::with_hasher(S::default());
    map.entry(1u32).or_insert(2u32);
}

fn reserve_map<S: BuildHasher + Default>() {
    let mut map = HashMap::<u32, u32, S>::with_hasher(S::default());
    map.reserve(3);
}

fn reserve_set<S: BuildHasher + Default>() {
    let mut set = HashSet::<u32, S>::with_hasher(S::default());
    set.reserve(3);
}

fn extend_map<S: BuildHasher + Default>() {
    let mut map = HashMap::with_hasher(S::default());
    map.extend([(1u32, 2u32)]);
}

fn extend_set<S: BuildHasher + Default>() {
    let mut set = HashSet::with_hasher(S::default());
    set.extend([1u32]);
}

fn collect_map<S: BuildHasher + Default>() {
    let _: HashMap<_, _, S> = [(1u32, 2u32)].into_iter().collect();
}

fn collect_set<S: BuildHasher + Default>() {
    let _: HashSet<_, S> = [1u32].into_iter().collect();
}

fn capacity_map<S: BuildHasher + Default>() {
    let _ = HashMap::<u32, u32, S>::with_capacity_and_hasher(3, S::default());
}

fn capacity_set<S: BuildHasher + Default>() {
    let _ = HashSet::<u32, S>::with_capacity_and_hasher(3, S::default());
}

growth!(map_insert, insert_map);
growth!(set_insert, insert_set);
growth!(map_entry, entry_map);
growth!(map_reserve, reserve_map);
growth!(set_reserve, reserve_set);
growth!(map_extend, extend_map);
growth!(set_extend, extend_set);
growth!(map_collect, collect_map);
growth!(set_collect, collect_set);
growth!(
    map_capacity,
    capacity_map,
    drop(super::HashMap::<u32, u32>::with_capacity(3))
);
growth!(
    set_capacity,
    capacity_set,
    drop(super::HashSet::<u32>::with_capacity(3))
);

/// The first seed can come from the file system
#[contract(effects(), no_alloc(runtime))]
pub fn new_map() -> HashMap<u32, u32> {
    HashMap::new()
}

/// A recoverable failure does not enter the allocation error handler
#[contract(effects(), no_alloc(runtime))]
pub fn try_map(map: &mut HashMap<u32, u32>) -> bool {
    map.try_reserve(1).is_ok()
}

/// Sets can return allocation errors too
#[contract(effects(), no_alloc(runtime))]
pub fn try_set(set: &mut HashSet<u32>) -> bool {
    set.try_reserve(1).is_ok()
}

/// An element with a harmless destructor
pub struct Plain;

impl Drop for Plain {
    fn drop(&mut self) {}
}

/// An element that needs the clock when a rehash unwinds
pub struct Timed;

impl Drop for Timed {
    fn drop(&mut self) {
        let _ = Instant::now();
    }
}

/// The same helper gets distinct cleanup callbacks for each element type
fn grow<T>(map: &mut HashMap<u32, T>) {
    map.reserve(3);
}

/// Reserving in a borrowed map does not need a new seed
#[contract(effects())]
pub fn plain(map: &mut HashMap<u32, Plain>) {
    grow(map);
}

/// Rehashing can drop the stored element
#[contract(effects())]
pub fn timed(map: &mut HashMap<u32, Timed>) {
    grow(map);
}

/// Only the second call can reach a clock
#[contract(effects())]
pub fn both(a: &mut HashMap<u32, Plain>, b: &mut HashMap<u32, Timed>) {
    grow(a);
    grow(b);
}

/// Insertion can rehash a table even when the old value is returned
#[contract(effects())]
pub fn replace(map: &mut HashMap<u32, Timed>) -> Option<Timed> {
    map.insert(1, Timed)
}

/// A key whose hash reads the clock
#[derive(Eq, PartialEq)]
pub struct Key(u32);

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let _ = Instant::now();
        self.0.hash(state);
    }
}

/// Rehashing calls the key's hash method
#[contract(effects())]
pub fn hash(set: &mut HashSet<Key>) {
    set.reserve(3);
}

/// Definition names alone cannot establish either error rule
#[contract(effects(), no_alloc(runtime))]
pub fn lookalike() {
    Fallibility::Infallible.capacity_overflow();
    Fallibility::Fallible.alloc_err();
}

pub mod generic;
