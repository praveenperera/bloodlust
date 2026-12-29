//! Rust 1.101 call shims, optimization attributes and standard library operations

use bloodlust::contract;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::Instant;
use std::{alloc::Allocator, num::NonZero, ptr::NonNull, sync::SyncView};

extern "C" fn clean(x: u32) -> u32 {
    x ^ 7
}
extern "C" fn clock(x: u32) -> u32 {
    let _ = Instant::now();
    x
}
extern "C" fn heap(x: u32) -> u32 {
    *std::hint::black_box(Box::new(x))
}
extern "system" fn clock_system(x: u32) -> u32 {
    let _ = Instant::now();
    x
}
extern "C-unwind" fn heap_unwind(x: u32) -> u32 {
    *std::hint::black_box(Box::new(x))
}
extern "sysv64" fn clean_sysv(x: u32) -> u32 {
    x ^ 9
}
unsafe extern "C" {
    safe fn abs(x: i32) -> i32;
}

fn apply(f: impl Fn(u32) -> u32, x: u32) -> u32 {
    f(x)
}
fn apply_once<F: FnOnce(u32) -> u32>(f: F, x: u32) -> u32 {
    f(x)
}
fn dynamic(f: &dyn Fn(u32) -> u32, x: u32) -> u32 {
    f(x)
}

#[contract(effects(), no_alloc(runtime))]
pub fn pass_direct(x: u32) -> u32 {
    clean(x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_generic(x: u32) -> u32 {
    apply(clean, x) + apply_once(clean_sysv, x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_iterator(xs: &[u32]) -> u32 {
    xs.iter().copied().map(clean).sum()
}
#[contract(effects(clock))]
pub fn pass_declared(x: u32) -> u32 {
    apply(clock, x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_direct(x: u32) -> u32 {
    clock(x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_generic(x: u32) -> u32 {
    apply(clock, x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_once(x: u32) -> u32 {
    apply_once(clock_system, x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_iterator(xs: &[u32]) -> u32 {
    xs.iter().copied().map(heap).sum()
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_option(x: Option<u32>) -> Option<u32> {
    x.map(heap_unwind)
}
#[contract(effects(), no_alloc(runtime))]
pub fn unknown_pointer(x: u32) -> u32 {
    let f: extern "C" fn(u32) -> u32 = std::hint::black_box(clean);
    apply(f, x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn unknown_dyn(x: u32) -> u32 {
    dynamic(std::hint::black_box(&clock), x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn unknown_foreign(x: Option<i32>) -> Option<i32> {
    x.map(abs)
}

#[optimize(speed)]
fn clock_speed(x: u32) -> u32 {
    let _ = Instant::now();
    x
}
#[optimize(none)]
fn heap_none(x: u32) -> u32 {
    *std::hint::black_box(Box::new(x))
}
#[contract(effects(), no_alloc(runtime))]
#[optimize(speed)]
pub fn pass_below(x: u32) -> u32 {
    x ^ 1
}
#[optimize(size)]
#[contract(effects(), no_alloc(runtime))]
pub fn pass_above(x: u32) -> u32 {
    x ^ 1
}
#[optimize(none)]
#[contract(effects(), budget(allocations = 1, bytes = 4, runtime))]
pub fn pass_budget(x: u32) -> Box<u32> {
    Box::new(x)
}
#[contract(effects(), no_alloc(runtime))]
#[optimize(speed)]
pub fn bad_speed(x: u32) -> u32 {
    clock_speed(x)
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_none(x: u32) -> u32 {
    heap_none(x)
}

#[contract(effects(), no_alloc(runtime))]
pub fn pass_into_chars(s: String) -> usize {
    s.into_chars().count()
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_try_remove(v: &mut Vec<u32>) -> Option<u32> {
    v.try_remove(3)
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_split(v: &[u8]) -> usize {
    v.split_once(|b| *b == 1).map_or(0, |(a, _)| a.len())
        + v.rsplit_once(|b| *b == 1).map_or(0, |(a, _)| a.len())
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_split(v: &[u8]) -> usize {
    v.split_once(|b| {
        drop(std::hint::black_box(Box::new(1u8)));
        *b == 1
    })
    .map_or(0, |(a, _)| a.len())
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_funnel(a: u32, b: u32) -> u32 {
    a.funnel_shl(b, 3) ^ a.funnel_shr(b, 5)
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_pointers(x: &mut [u32; 4]) -> bool {
    let p = NonNull::from(&mut x[0]);
    p.cast::<u8>().try_cast_aligned::<u32>().is_some()
        & (p.cast_slice(4).len() == 4)
        & (&raw const x[0])
            .cast::<u8>()
            .try_cast_aligned::<u64>()
            .is_some()
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_nonzero(x: [u32; 2]) -> bool {
    <[NonZero<u32>; 2]>::try_from(x).is_ok_and(|n| <[u32; 2]>::from(n) == x)
        & <&NonZero<u32>>::try_from(&x[0]).is_ok()
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_sync_view(x: u32) -> u32 {
    let mut v = SyncView::new(x);
    *v.as_mut() += 1;
    v.into_inner()
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_boxed_exact(x: Vec<u8>) -> Box<[u8]> {
    if x.len() == x.capacity() {
        x.into_boxed_slice()
    } else {
        Box::default()
    }
}
#[contract(effects(), no_alloc(runtime))]
pub fn bad_boxed(x: Vec<u8>) -> Box<[u8]> {
    x.into_boxed_slice()
}
fn first<A: Allocator>(v: Vec<u32, A>) -> Option<u32> {
    let mut i: std::vec::IntoIter<u32, A> = v.into_iter();
    let _ = i.allocator();
    i.next()
}
#[contract(effects(), no_alloc(runtime))]
pub fn pass_into_iter(v: Vec<u32>) -> Option<u32> {
    first(v)
}

/// A lookup can compare keys through a borrowed closure
#[contract(effects(), no_alloc(runtime))]
pub fn pass_lookup(map: &HashMap<u32, u32>, set: &HashSet<u32>, key: u32) -> bool {
    set.contains(&key) && map.get(&key).is_some_and(|value| *value != 0)
}

/// A key with visible work in both lookup callbacks
#[derive(Eq)]
pub struct Key(pub u32);

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        let _ = Instant::now();
        self.0 == other.0
    }
}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::hint::black_box(Box::new(self.0)).hash(state);
    }
}

/// The key hashes on the heap and reads the clock during equality checks
#[contract(effects(), no_alloc(runtime))]
pub fn bad_lookup(map: &HashMap<Key, u32>, key: &Key) -> Option<u32> {
    map.get(key).copied()
}

/// A known callback stays visible when the helper takes a trait object
#[contract(effects(), no_alloc(runtime))]
pub fn pass_dyn(x: u32) -> u32 {
    dynamic(&clean, x)
}

/// The same helper can receive a different method table
#[contract(effects(), no_alloc(runtime))]
pub fn bad_dyn(x: u32) -> u32 {
    dynamic(&clock, x)
}

/// Two possible method tables keep this call unresolved
#[contract(effects(), no_alloc(runtime))]
pub fn either_dyn(flag: bool, x: u32) -> u32 {
    let f: &dyn Fn(u32) -> u32 = if flag { &clean } else { &clock };
    dynamic(f, x)
}
