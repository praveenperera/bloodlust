//! Ordinary operations that no thread waits in, one contract for each
//!
//! A clause that rejects them would be of no use, so each one is a control

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, VecDeque},
    hash::{BuildHasherDefault, DefaultHasher},
    mem::MaybeUninit,
    num::ParseIntError,
    panic::catch_unwind,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicU32, Ordering, fence},
    },
    thread,
    time::Instant,
};

use bl::{Scratch, Steps, StepsExhausted, contract};

/// Table with a fixed seed, because the usual one can read a file for its first seed
pub type Table = HashMap<u32, u32, BuildHasherDefault<DefaultHasher>>;

#[contract(effects(), no_block)]
pub fn integers(a: u32, b: u32) -> Option<u32> {
    a.checked_mul(b)?.wrapping_add(a).checked_div(b)
}

#[contract(effects(), no_block)]
pub fn floats(a: f32, b: f32) -> f32 {
    a.mul_add(b, 0.5).sqrt().clamp(0.0, 1.0)
}

#[contract(effects(), no_block)]
pub fn waves(phase: f32) -> f32 {
    phase.sin() * phase.exp()
}

#[contract(effects(), no_block)]
pub fn slice_index(values: &[u32], at: usize) -> u32 {
    values[at]
}

#[contract(effects(), no_block)]
pub fn slice_sum(values: &[u32]) -> u32 {
    values.iter().sum()
}

#[contract(effects(), no_block)]
pub fn slice_chunks(values: &mut [f32], channels: usize) {
    for frame in values.chunks_exact_mut(channels) {
        frame.reverse();
    }
}

#[contract(effects(), no_block)]
pub fn slice_copy(to: &mut [f32], from: &[f32]) {
    to.copy_from_slice(from);
}

#[contract(effects(), no_block)]
pub fn slice_fill(values: &mut [f32]) {
    values.fill(0.0);
}

#[contract(effects(), no_block)]
pub fn slice_sort_unstable(values: &mut [u32]) {
    values.sort_unstable();
}

#[contract(effects(), no_block)]
pub fn slice_sort(values: &mut [u32]) {
    values.sort();
}

#[contract(effects(), no_block)]
pub fn slice_search(values: &[u32]) -> bool {
    values.binary_search(&7).is_ok() || values.contains(&7)
}

#[contract(effects(), no_block)]
pub fn text_parse(text: &str) -> Result<u32, ParseIntError> {
    text.trim().parse()
}

#[contract(effects(), no_block)]
pub fn text_format(value: u32) -> String {
    format!("{value:04}")
}

#[contract(effects(), no_block)]
pub fn text_push(text: &mut String) {
    text.push_str("mix");
}

#[contract(effects(), no_block)]
pub fn vec_create() -> Vec<u32> {
    Vec::with_capacity(8)
}

#[contract(effects(), no_block)]
pub fn vec_push(values: &mut Vec<u32>) {
    values.push(1);
}

#[contract(effects(), no_block)]
pub fn vec_extend(values: &mut Vec<u32>, more: &[u32]) {
    values.extend_from_slice(more);
}

#[contract(effects(), no_block)]
pub fn vec_resize(values: &mut Vec<u32>) {
    values.resize(64, 0);
}

#[contract(effects(), no_block)]
pub fn vec_reserve(values: &mut Vec<u32>) -> bool {
    values.try_reserve(64).is_ok()
}

#[contract(effects(), no_block)]
pub fn vec_shrink(values: &mut Vec<u32>) -> Option<u32> {
    values.truncate(8);
    values.pop()
}

#[contract(effects(), no_block)]
pub fn vec_remove(values: &mut Vec<String>) {
    values.retain(|value| !value.is_empty());
    values.drain(..1).for_each(drop);
}

#[expect(clippy::ptr_arg, reason = "a slice would test another operation")]
#[contract(effects(), no_block)]
pub fn vec_clone(values: &Vec<String>) -> Vec<String> {
    values.clone()
}

#[contract(effects(), no_block)]
pub fn vec_collect(values: &[u32]) -> Vec<u32> {
    values.iter().map(|value| value * 2).collect()
}

#[contract(effects(), no_block)]
pub fn vec_drop(values: Vec<String>) {
    drop(values);
}

#[contract(effects(), no_block)]
pub fn deque(values: &mut VecDeque<u32>) -> Option<u32> {
    values.push_back(1);
    values.pop_front()
}

#[contract(effects(), no_block)]
pub fn boxed(value: u32) -> Box<u32> {
    Box::new(value)
}

#[contract(effects(), no_block)]
pub fn rc(value: &Rc<u32>) -> Rc<u32> {
    Rc::clone(value)
}

#[contract(effects(), no_block)]
pub fn arc(value: &Arc<String>) -> usize {
    let other = Arc::clone(value);
    Arc::strong_count(&other)
}

#[contract(effects(), no_block)]
pub fn table_get(table: &Table) -> Option<u32> {
    table.get(&1).copied()
}

#[contract(effects(), no_block)]
pub fn table_insert(table: &mut Table) -> Option<u32> {
    table.insert(1, 2)
}

#[contract(effects(), no_block)]
pub fn tree(tree: &mut BTreeMap<u32, u32>) -> Option<u32> {
    tree.insert(1, 2);
    tree.remove(&3)
}

#[contract(effects(), no_alloc(runtime), no_block)]
pub fn scratch(storage: &mut [MaybeUninit<u8>], from: &[u32]) -> usize {
    let scratch = Scratch::new(storage);
    let mut values = Vec::new_in(&scratch);
    if values.try_reserve_exact(from.len()).is_err() {
        return 0;
    }
    values.extend_from_slice(from);
    values.len()
}

#[contract(effects(), no_alloc(runtime), no_block)]
pub fn scratch_scope(scratch: &Scratch<'_>) -> bool {
    let Ok(scope) = scratch.scope() else {
        return false;
    };
    scope.try_box(7_u32).is_ok()
}

#[contract(effects(), steps, no_block)]
pub fn steps(values: &[u32], steps: &mut Steps<'_>) -> Result<u32, StepsExhausted> {
    let mut sum = 0;
    for value in values {
        steps.tick()?;
        sum ^= value;
    }
    Ok(sum)
}

#[contract(effects(), no_block)]
pub fn cells(cell: &Cell<u32>, shared: &RefCell<u32>) -> u32 {
    cell.replace(1) + shared.try_borrow().map_or(0, |value| *value)
}

#[contract(effects(), no_block)]
pub fn atomic_load_store(value: &AtomicU32) -> u32 {
    value.store(1, Ordering::Release);
    fence(Ordering::SeqCst);
    value.load(Ordering::Acquire)
}

#[contract(effects(), no_block)]
pub fn atomic_exchange(value: &AtomicU32) -> bool {
    value
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
}

#[contract(effects(), no_block)]
pub fn atomic_update(value: &AtomicU32) -> u32 {
    value.update(Ordering::AcqRel, Ordering::Acquire, |value| value / 2)
}

#[contract(effects(), no_block)]
pub fn try_lock_write(value: &Mutex<Vec<u32>>) -> bool {
    let Ok(mut value) = value.try_lock() else {
        return false;
    };
    value.push(1);
    true
}

#[contract(effects(), no_block)]
pub fn try_read(value: &RwLock<u32>) -> Option<u32> {
    value.try_read().ok().map(|value| *value)
}

#[contract(effects(), no_block)]
pub fn try_write(value: &RwLock<u32>) -> bool {
    value.try_write().map(|mut value| *value = 1).is_ok()
}

#[contract(effects(), no_block)]
pub fn owned_lock(value: &mut Mutex<u32>) -> u32 {
    value.get_mut().map_or(0, |value| *value)
}

#[contract(effects(), no_block)]
pub fn once_get(value: &OnceLock<u32>) -> Option<u32> {
    value.get().copied()
}

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

#[contract(effects(), no_block)]
pub fn thread_local_cell() -> u32 {
    DEPTH.replace(1)
}

#[contract(effects(clock), no_block)]
pub fn clock(start: Instant) -> u128 {
    start.elapsed().as_nanos()
}

#[contract(effects(), no_block)]
pub fn catch(at: usize) -> thread::Result<u32> {
    catch_unwind(|| [1, 2][at])
}
