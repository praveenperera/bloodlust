//! A growing table with implementations chosen at each call

use std::{
    collections::HashMap,
    hash::{BuildHasher, DefaultHasher, Hash},
    time::Instant,
};

use bloodlust::contract;

use super::{Key, Timed};

/// The builder can call the key's hash method
#[contract(effects())]
pub fn with_builder<K: Eq + Hash, V, S: BuildHasher>(map: &mut HashMap<K, V, S>, key: K, value: V) {
    map.insert(key, value);
}

/// The standard builder fixes the type of the hasher
#[contract(effects())]
pub fn insert<K: Eq + Hash, V>(map: &mut HashMap<K, V>, key: K, value: V) {
    with_builder(map, key, value);
}

/// Growth can rehash and drop the key and value on cleanup
#[contract(effects(), no_alloc(static))]
pub fn reserve<K: Eq + Hash, V>(map: &mut HashMap<K, V>) {
    map.reserve(1);
}

/// The same cleanup can run on a recoverable request
#[contract(effects())]
pub fn try_grow<V>(map: &mut HashMap<u32, V>) -> bool {
    map.try_reserve(2).is_ok()
}

/// An integer key and value use no services
#[contract(effects())]
pub fn plain(map: &mut HashMap<u32, u32>) {
    with_builder(map, 1, 2);
}

/// The key hashes with a clock
#[contract(effects())]
pub fn hash(map: &mut HashMap<Key, u32>) {
    insert(map, Key(1), 2);
}

/// A collision can reach the comparison
#[derive(Eq)]
pub struct Compared(u32);

impl PartialEq for Compared {
    fn eq(&self, other: &Self) -> bool {
        let _ = Instant::now();
        self.0 == other.0
    }
}

impl Hash for Compared {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

/// The caller supplies equality as well as hashing
#[contract(effects())]
pub fn equality(map: &mut HashMap<Compared, u32>) {
    insert(map, Compared(1), 2);
}

/// A builder with its own service
pub struct Builder;

impl BuildHasher for Builder {
    type Hasher = DefaultHasher;
    fn build_hasher(&self) -> DefaultHasher {
        let _ = Instant::now();
        DefaultHasher::new()
    }
}

/// The builder runs even with plain keys
#[contract(effects())]
pub fn builder(map: &mut HashMap<u32, u32, Builder>) {
    with_builder(map, 1, 2);
}

/// Rehash cleanup drops the caller's value
#[contract(effects())]
pub fn cleanup(map: &mut HashMap<u32, Timed>) -> bool {
    try_grow(map)
}

/// Replacing an entry drops the old value
#[contract(effects())]
pub fn replaced(map: &mut HashMap<u32, Timed>) {
    insert(map, 1, Timed);
}
