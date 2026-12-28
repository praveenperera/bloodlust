//! Ordinary operations without a listed source of variation, one contract for each
//!
//! A clause that rejects them would be of no use, so each one is a control

use std::{
    borrow::Cow,
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet, BinaryHeap, LinkedList, VecDeque},
    ffi::OsStr,
    fmt::Write as _,
    hash::{DefaultHasher, Hash, Hasher},
    mem::MaybeUninit,
    num::ParseIntError,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use arrayvec::{ArrayString, ArrayVec, CapacityError};
use bl::{Scratch, Steps, StepsExhausted, contract};
use either::Either;

/// Value with bytes that belong to no field
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Point {
    pub x: u8,
    pub y: u32,
}

/// Value that owns storage
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Named {
    pub name: String,
    pub tags: Vec<u16>,
    pub at: Option<Point>,
}

#[contract(effects(), deterministic)]
pub fn int_checked(a: u32, b: u32) -> Option<u32> {
    a.checked_mul(b)?.wrapping_add(a).checked_div(b)
}

#[contract(effects(), deterministic)]
pub fn int_pow(a: u32) -> u32 {
    a.pow(3) + a.isqrt() + a.ilog2() + a.abs_diff(4)
}

#[contract(effects(), deterministic)]
pub fn int_bytes(a: u32) -> [u8; 4] {
    a.to_le_bytes()
}

#[contract(effects(), deterministic)]
pub fn int_wide(a: u128, b: u128) -> u128 {
    a / b + a % b
}

#[contract(effects(), deterministic)]
pub fn float_bits(a: f32) -> u32 {
    a.to_bits()
}

#[contract(effects(), deterministic)]
pub fn float_cast(a: i32, b: f32) -> (f32, i32) {
    (a as f32, b as i32)
}

#[contract(effects(), deterministic)]
pub fn float_abs(a: f32) -> f32 {
    -a.abs().copysign(a)
}

#[contract(effects(), deterministic)]
pub fn slice_index(v: &[u32], at: usize) -> u32 {
    v[at]
}

#[contract(effects(), deterministic)]
pub fn slice_range(v: &[u32], r: Range<usize>) -> &[u32] {
    &v[r]
}

#[contract(effects(), deterministic)]
pub fn slice_for(v: &[u32]) -> u32 {
    let mut sum = 0u32;
    for x in v {
        sum = sum.wrapping_add(*x);
    }
    sum
}

#[contract(effects(), deterministic)]
pub fn slice_sum(v: &[u32]) -> u32 {
    v.iter().sum()
}

#[contract(effects(), deterministic)]
pub fn slice_enumerate(v: &[u32]) -> usize {
    v.iter().enumerate().map(|(i, x)| i ^ *x as usize).sum()
}

#[contract(effects(), deterministic)]
pub fn slice_zip(a: &[u32], b: &[u32]) -> u32 {
    a.iter().zip(b).map(|(a, b)| a ^ b).sum()
}

#[contract(effects(), deterministic)]
pub fn slice_rev(v: &[u32]) -> Option<u32> {
    v.iter().rev().copied().next()
}

#[contract(effects(), deterministic)]
pub fn slice_iter_mut(v: &mut [u32]) {
    for x in v.iter_mut() {
        *x += 1;
    }
}

#[contract(effects(), deterministic)]
pub fn slice_chunks_exact(v: &mut [u32], n: usize) {
    for c in v.chunks_exact_mut(n) {
        c.reverse();
    }
}

#[contract(effects(), deterministic)]
pub fn slice_windows(v: &[u32]) -> bool {
    v.windows(2).all(|w| w[0] <= w[1])
}

#[contract(effects(), deterministic)]
pub fn slice_split(v: &[u32]) -> usize {
    v.split(|x| *x == 0).count()
}

#[contract(effects(), deterministic)]
pub fn slice_swap(v: &mut [u32]) {
    v.swap(0, 1);
    v.reverse();
    v.rotate_left(1);
}

#[contract(effects(), deterministic)]
pub fn slice_copy(a: &mut [u32], b: &[u32]) {
    a.copy_from_slice(b);
    a.copy_within(1.., 0);
}

#[contract(effects(), deterministic)]
pub fn slice_fill(v: &mut [u32]) {
    v.fill(3);
}

#[contract(effects(), deterministic)]
pub fn slice_eq_struct(a: &[Point], b: &[Point]) -> bool {
    a == b
}

#[contract(effects(), deterministic)]
pub fn slice_cmp(a: &[u8], b: &[u8]) -> bool {
    a < b
}

#[contract(effects(), deterministic)]
pub fn slice_contains(v: &[u32]) -> bool {
    v.contains(&7)
}

#[contract(effects(), deterministic)]
pub fn slice_contains_byte(v: &[u8]) -> bool {
    v.contains(&7)
}

#[contract(effects(), deterministic)]
pub fn slice_starts(v: &[u8]) -> bool {
    v.starts_with(b"ab") || v.ends_with(b"cd")
}

#[contract(effects(), deterministic)]
pub fn slice_search(v: &[u32]) -> Result<usize, usize> {
    v.binary_search(&7)
}

#[contract(effects(), deterministic)]
pub fn slice_concat(v: &[Vec<u32>]) -> Vec<u32> {
    v.concat()
}

#[contract(effects(), deterministic)]
pub fn slice_join(v: &[&str]) -> String {
    v.join(",")
}

#[contract(effects(), deterministic)]
pub fn slice_to_vec_struct(v: &[Named]) -> Vec<Named> {
    v.to_vec()
}

#[contract(effects(), deterministic)]
pub fn slice_iter_eq(a: &[u32], b: &[u32]) -> bool {
    a.iter().eq(b.iter())
}

#[contract(effects(), deterministic)]
pub fn slice_zst(v: &[()]) -> usize {
    v.iter().rev().count()
}

#[contract(effects(), deterministic)]
pub fn slice_rotate(v: &mut [Named]) {
    v.rotate_left(v.len() / 2);
}

#[contract(effects(), deterministic)]
pub fn array_map(v: [u32; 4]) -> [u32; 4] {
    v.map(|x| x + 1)
}

#[contract(effects(), deterministic)]
pub fn array_iter(v: [String; 2]) -> usize {
    v.into_iter().map(|s| s.len()).sum()
}

#[contract(effects(), deterministic)]
pub fn array_try_from(v: &[u32]) -> Option<[u32; 4]> {
    v.try_into().ok()
}

#[contract(effects(), deterministic)]
pub fn sort_stable(v: &mut [u32]) {
    v.sort();
}

#[contract(effects(), deterministic)]
pub fn sort_unstable(v: &mut [u32]) {
    v.sort_unstable();
}

#[contract(effects(), deterministic)]
pub fn sort_struct(v: &mut [Named]) {
    v.sort();
}

#[contract(effects(), deterministic)]
pub fn sort_by(v: &mut [Named]) {
    v.sort_by(|a, b| b.name.cmp(&a.name));
}

#[contract(effects(), deterministic)]
pub fn sort_cached(v: &mut [Named]) {
    v.sort_by_cached_key(|a| a.name.clone());
}

#[contract(effects(), deterministic)]
pub fn sort_select(v: &mut [u32]) -> u32 {
    *v.select_nth_unstable(2).1
}

#[contract(effects(), deterministic)]
pub fn vec_with_capacity() -> Vec<u32> {
    Vec::with_capacity(8)
}

#[contract(effects(), deterministic)]
pub fn vec_macro_n(n: usize) -> Vec<u32> {
    vec![0; n]
}

#[contract(effects(), deterministic)]
pub fn vec_push(v: &mut Vec<u32>) {
    v.push(1);
}

#[contract(effects(), deterministic)]
pub fn vec_push_struct(v: &mut Vec<Named>, x: Named) {
    v.push(x);
}

#[contract(effects(), deterministic)]
pub fn vec_pop(v: &mut Vec<u32>) -> Option<u32> {
    v.pop()
}

#[contract(effects(), deterministic)]
pub fn vec_insert(v: &mut Vec<u32>) {
    v.insert(1, 2);
}

#[contract(effects(), deterministic)]
pub fn vec_remove(v: &mut Vec<u32>) -> u32 {
    v.remove(1) + v.swap_remove(0)
}

#[contract(effects(), deterministic)]
pub fn vec_truncate(v: &mut Vec<Named>) {
    v.truncate(1);
    v.clear();
}

#[contract(effects(), deterministic)]
pub fn vec_extend_slice(v: &mut Vec<u32>, w: &[u32]) {
    v.extend_from_slice(w);
}

#[contract(effects(), deterministic)]
pub fn vec_extend_iter(v: &mut Vec<u32>, w: &[u32]) {
    v.extend(w.iter().map(|x| x + 1));
}

#[contract(effects(), deterministic)]
pub fn vec_append(v: &mut Vec<u32>, w: &mut Vec<u32>) {
    v.append(w);
}

#[contract(effects(), deterministic)]
pub fn vec_resize(v: &mut Vec<u32>) {
    v.resize(8, 0);
}

#[contract(effects(), deterministic)]
pub fn vec_shrink(v: &mut Vec<u32>) {
    v.shrink_to_fit();
}

#[contract(effects(), deterministic)]
pub fn vec_len_capacity(v: &Vec<u32>) -> usize {
    v.len() + v.capacity()
}

#[contract(effects(), deterministic)]
pub fn vec_retain(v: &mut Vec<Named>) {
    v.retain(|x| !x.name.is_empty());
}

#[contract(effects(), deterministic)]
pub fn vec_drain_struct(v: &mut Vec<Named>) -> usize {
    v.drain(..1).map(|x| x.name.len()).sum()
}

#[contract(effects(), deterministic)]
pub fn vec_dedup(v: &mut Vec<u32>) {
    v.dedup();
}

#[contract(effects(), deterministic)]
pub fn vec_splice(v: &mut Vec<u32>) {
    v.splice(0..1, [4, 5]).for_each(drop);
}

#[contract(effects(), deterministic)]
pub fn vec_split_off(v: &mut Vec<u32>) -> Vec<u32> {
    v.split_off(1)
}

#[expect(clippy::ptr_arg, reason = "a slice would test another operation")]
#[contract(effects(), deterministic)]
pub fn vec_clone(v: &Vec<Named>) -> Vec<Named> {
    v.clone()
}

#[contract(effects(), deterministic)]
pub fn vec_eq(a: &Vec<Named>, b: &Vec<Named>) -> bool {
    a == b
}

#[contract(effects(), deterministic)]
pub fn vec_into_iter(v: Vec<Named>) -> usize {
    v.into_iter().map(|x| x.tags.len()).sum()
}

#[contract(effects(), deterministic)]
pub fn vec_into_boxed(v: Vec<u32>) -> Box<[u32]> {
    v.into_boxed_slice()
}

#[contract(effects(), deterministic)]
pub fn vec_collect(v: &[u32]) -> Vec<u32> {
    v.iter().map(|x| x * 2).collect()
}

#[contract(effects(), deterministic)]
pub fn vec_collect_filter(v: &[u32]) -> Vec<u32> {
    v.iter().copied().filter(|x| x % 2 == 0).collect()
}

#[contract(effects(), deterministic)]
pub fn vec_collect_in_place(v: Vec<u32>) -> Vec<u32> {
    v.into_iter().map(|x| x ^ 1).collect()
}

#[contract(effects(), deterministic)]
pub fn vec_collect_result(v: &[&str]) -> Result<Vec<u32>, ParseIntError> {
    v.iter().map(|x| x.parse()).collect()
}

#[contract(effects(), deterministic)]
pub fn vec_drop(v: Vec<Named>) {
    drop(v)
}

#[contract(effects(), deterministic)]
pub fn deque_push(v: &mut VecDeque<u32>) {
    v.push_back(1);
    v.push_front(2);
}

#[contract(effects(), deterministic)]
pub fn deque_pop(v: &mut VecDeque<u32>) -> Option<u32> {
    v.pop_front().or(v.pop_back())
}

#[contract(effects(), deterministic)]
pub fn deque_iter(v: &VecDeque<u32>) -> u32 {
    v.iter().sum()
}

#[contract(effects(), deterministic)]
pub fn deque_rotate(v: &mut VecDeque<u32>) -> usize {
    v.rotate_left(1);
    v.make_contiguous().len()
}

#[contract(effects(), deterministic)]
pub fn heap_push(v: &mut BinaryHeap<u32>) {
    v.push(1);
}

#[contract(effects(), deterministic)]
pub fn heap_pop(v: &mut BinaryHeap<u32>) -> Option<u32> {
    v.pop()
}

#[contract(effects(), deterministic)]
pub fn list_push(v: &mut LinkedList<u32>) -> usize {
    v.push_back(1);
    v.iter().count()
}

#[contract(effects(), deterministic)]
pub fn tree_get_str(t: &BTreeMap<String, u32>) -> bool {
    t.contains_key("a")
}

#[contract(effects(), deterministic)]
pub fn tree_insert_string(t: &mut BTreeMap<String, Named>, k: String, v: Named) {
    t.insert(k, v);
}

#[contract(effects(), deterministic)]
pub fn tree_remove(t: &mut BTreeMap<u32, u32>) -> Option<u32> {
    t.remove(&1)
}

#[contract(effects(), deterministic)]
pub fn tree_entry(t: &mut BTreeMap<String, u32>, k: String) {
    *t.entry(k).or_insert(0) += 1;
}

#[contract(effects(), deterministic)]
pub fn tree_iter(t: &BTreeMap<u32, u32>) -> u32 {
    t.iter().map(|(k, v)| k ^ v).sum()
}

#[contract(effects(), deterministic)]
pub fn tree_values_mut(t: &mut BTreeMap<u32, u32>) {
    for v in t.values_mut() {
        *v += 1;
    }
}

#[contract(effects(), deterministic)]
pub fn tree_range(t: &BTreeMap<u32, u32>) -> usize {
    t.range(1..4).count()
}

#[contract(effects(), deterministic)]
pub fn tree_first(t: &mut BTreeMap<u32, u32>) -> Option<(u32, u32)> {
    t.pop_first()
}

#[contract(effects(), deterministic)]
pub fn tree_collect(v: &[u32]) -> BTreeMap<u32, usize> {
    v.iter().copied().zip(0..).collect()
}

#[contract(effects(), deterministic)]
pub fn tree_into_iter(t: BTreeMap<String, u32>) -> usize {
    t.into_iter().map(|(k, v)| k.len() ^ v as usize).sum()
}

#[contract(effects(), deterministic)]
pub fn tree_clone(t: &BTreeMap<String, u32>) -> BTreeMap<String, u32> {
    t.clone()
}

#[contract(effects(), deterministic)]
pub fn tree_eq(a: &BTreeMap<u32, u32>, b: &BTreeMap<u32, u32>) -> bool {
    a == b
}

#[contract(effects(), deterministic)]
pub fn tree_retain(t: &mut BTreeMap<u32, u32>) {
    t.retain(|k, _| k % 2 == 0);
}

#[contract(effects(), deterministic)]
pub fn tree_drop(t: BTreeMap<String, Named>) {
    drop(t)
}

#[contract(effects(), deterministic)]
pub fn set_insert(s: &mut BTreeSet<u32>) -> bool {
    s.insert(1)
}

#[contract(effects(), deterministic)]
pub fn set_union(a: &BTreeSet<u32>, b: &BTreeSet<u32>) -> usize {
    a.union(b).count()
}

#[contract(effects(), deterministic)]
pub fn text_lines(s: &str) -> usize {
    s.lines().count()
}

#[contract(effects(), deterministic)]
pub fn text_split(s: &str) -> usize {
    s.split(',').map(str::len).sum()
}

#[contract(effects(), deterministic)]
pub fn text_split_str(s: &str) -> usize {
    s.split(", ").count()
}

#[contract(effects(), deterministic)]
pub fn text_split_white(s: &str) -> usize {
    s.split_whitespace().count()
}

#[contract(effects(), deterministic)]
pub fn text_find(s: &str) -> Option<usize> {
    s.find("ab").or(s.find('c'))
}

#[contract(effects(), deterministic)]
pub fn text_trim(s: &str) -> &str {
    s.trim().trim_matches('x')
}

#[contract(effects(), deterministic)]
pub fn text_replace(s: &str) -> String {
    s.replace("a", "b")
}

#[contract(effects(), deterministic)]
pub fn text_repeat(s: &str) -> String {
    s.repeat(3)
}

#[contract(effects(), deterministic)]
pub fn text_lossy(s: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(s)
}

#[contract(effects(), deterministic)]
pub fn text_utf8(s: &[u8]) -> bool {
    std::str::from_utf8(s).is_ok()
}

#[contract(effects(), deterministic)]
pub fn text_parse_int(s: &str) -> Result<i64, ParseIntError> {
    s.trim().parse()
}

#[contract(effects(), deterministic)]
pub fn text_parse_u128(v: &str) -> Result<u128, ParseIntError> {
    v.parse()
}

#[contract(effects(), deterministic)]
pub fn string_push(s: &mut String) {
    s.push_str("mix");
    s.push('\u{e4}');
}

#[contract(effects(), deterministic)]
pub fn string_pop(s: &mut String) -> Option<char> {
    s.pop()
}

#[contract(effects(), deterministic)]
pub fn string_insert(s: &mut String) {
    s.insert(0, 'a');
    s.insert_str(0, "bc");
}

#[contract(effects(), deterministic)]
pub fn string_remove(s: &mut String) -> char {
    s.remove(0)
}

#[contract(effects(), deterministic)]
pub fn string_concat(a: String, b: &str) -> String {
    a + b
}

#[contract(effects(), deterministic)]
pub fn string_collect(a: &str) -> String {
    a.chars().filter(|c| *c != 'a').collect()
}

#[contract(effects(), deterministic)]
pub fn string_from_utf8(a: Vec<u8>) -> Option<String> {
    String::from_utf8(a).ok()
}

#[contract(effects(), deterministic)]
pub fn format_int(v: u32) -> String {
    format!("{v} {v:04} {v:x} {v:#b}")
}

#[contract(effects(), deterministic)]
pub fn format_signed(v: i64) -> String {
    format!("{v:+}")
}

#[contract(effects(), deterministic)]
pub fn format_text(v: &str) -> String {
    format!("<{v:>8}>")
}

#[contract(effects(), deterministic)]
pub fn format_char(v: char) -> String {
    format!("{v}{v:?}")
}

#[contract(effects(), deterministic)]
pub fn format_debug_text(v: &str) -> String {
    format!("{v:?}")
}

#[contract(effects(), deterministic)]
pub fn format_display(x: &Point) -> String {
    format!("{}-{}", x.x, x.y)
}

#[contract(effects(), deterministic)]
pub fn format_write(s: &mut String, v: u32) -> bool {
    write!(s, "{v}").is_ok()
}

#[contract(effects(), deterministic)]
pub fn int_to_string(v: u32) -> String {
    v.to_string()
}

#[contract(effects(), deterministic)]
pub fn box_new(v: u32) -> Box<u32> {
    Box::new(v)
}

#[expect(
    clippy::boxed_local,
    reason = "a plain value would test another operation"
)]
#[contract(effects(), deterministic)]
pub fn box_unbox(v: Box<Named>) -> Named {
    *v
}

#[contract(effects(), deterministic)]
pub fn box_slice(v: &[u32]) -> Box<[u32]> {
    v.into()
}

#[expect(
    clippy::borrowed_box,
    reason = "a plain reference would test another operation"
)]
#[contract(effects(), deterministic)]
pub fn box_clone(v: &Box<Named>) -> Box<Named> {
    v.clone()
}

#[contract(effects(), deterministic)]
pub fn rc_new(v: u32) -> Rc<u32> {
    Rc::new(v)
}

#[contract(effects(), deterministic)]
pub fn rc_clone(v: &Rc<u32>) -> Rc<u32> {
    Rc::clone(v)
}

#[contract(effects(), deterministic)]
pub fn rc_count(v: &Rc<u32>) -> usize {
    Rc::strong_count(v) + Rc::weak_count(v)
}

#[contract(effects(), deterministic)]
pub fn rc_weak(v: &Rc<u32>) -> Option<Rc<u32>> {
    Rc::downgrade(v).upgrade()
}

#[contract(effects(), deterministic)]
pub fn rc_drop(v: Rc<Named>) {
    drop(v)
}

#[contract(effects(), deterministic)]
pub fn rc_unwrap(v: Rc<u32>) -> Option<u32> {
    Rc::try_unwrap(v).ok()
}

#[contract(effects(), deterministic)]
pub fn cell(v: &Cell<u32>) -> u32 {
    v.replace(1) + v.get()
}

#[contract(effects(), deterministic)]
pub fn refcell(v: &RefCell<Vec<u32>>) -> usize {
    v.borrow_mut().push(1);
    v.borrow().len()
}

#[contract(effects(), deterministic)]
pub fn option_ops(v: Option<u32>) -> Option<u32> {
    v.map(|x| x + 1).filter(|x| *x > 2).or(Some(1))
}

#[contract(effects(), deterministic)]
pub fn option_take(v: &mut Option<Named>) -> Option<Named> {
    v.take()
}

#[contract(effects(), deterministic)]
pub fn mem_replace(a: &mut Named, b: Named) -> Named {
    std::mem::replace(a, b)
}

#[contract(effects(), deterministic)]
pub fn struct_cmp(a: &Named, b: &Named) -> bool {
    a < b && a != b
}

#[contract(effects(), deterministic)]
pub fn struct_hash(a: &Named) -> u64 {
    let mut h = DefaultHasher::new();
    a.hash(&mut h);
    h.finish()
}

#[contract(effects(), deterministic)]
pub fn range_step(n: usize) -> usize {
    (0..n).step_by(2).rev().take(3).sum()
}

#[contract(effects(), deterministic)]
pub fn iter_chain(a: &[u32], b: &[u32]) -> u32 {
    a.iter().chain(b).skip(1).fold(0, |a, b| a ^ b)
}

#[contract(effects(), deterministic)]
pub fn iter_peek(a: &[u32]) -> u32 {
    let mut i = a.iter().peekable();
    while i.next_if(|x| **x == 1).is_some() {}
    i.count() as u32
}

#[contract(effects(), deterministic)]
pub fn iter_max(v: &[u32]) -> Option<u32> {
    v.iter().copied().max()
}

#[contract(effects(), deterministic)]
pub fn const_text() -> &'static str {
    const NAMES: &[&str] = &["a", "b"];
    NAMES[1]
}

#[contract(effects(), deterministic)]
pub fn panic_message(v: u32) -> u32 {
    assert!(v < 4, "too large {v}");
    v
}

#[contract(effects(), deterministic)]
pub fn steps(v: &[u32], s: &mut Steps<'_>) -> Result<u32, StepsExhausted> {
    let mut sum = 0;
    for x in v {
        s.tick()?;
        sum ^= x;
    }
    Ok(sum)
}

#[contract(effects(), deterministic)]
pub fn scratch_push(m: &mut [MaybeUninit<u8>], from: &[u32]) -> usize {
    let s = Scratch::new(m);
    let mut v = Vec::new_in(&s);
    v.extend_from_slice(from);
    v.push(1);
    v.len()
}

#[contract(effects(), deterministic)]
pub fn scratch_with_capacity(m: &mut [MaybeUninit<u8>]) -> usize {
    let s = Scratch::new(m);
    let mut v = Vec::with_capacity_in(8, &s);
    v.push(1_u32);
    v.iter().rev().count()
}

#[contract(effects(), deterministic)]
pub fn scratch_reset(s: &mut Scratch<'_>) -> usize {
    s.reset();
    s.capacity()
}

#[contract(effects(), deterministic)]
pub fn array_vec_remaining(v: &ArrayVec<u32, 8>) -> usize {
    v.remaining_capacity()
}

#[contract(effects(), deterministic)]
pub fn array_vec_try_push(v: &mut ArrayVec<u32, 8>, x: u32) -> Result<(), CapacityError<u32>> {
    v.try_push(x)
}

#[contract(effects(), deterministic)]
pub fn array_vec_pop(v: &mut ArrayVec<u32, 8>) -> Option<u32> {
    v.pop()
}

#[contract(effects(), deterministic)]
pub fn array_vec_first(v: &ArrayVec<u32, 8>) -> Option<u32> {
    v.first().copied()
}

#[contract(effects(), deterministic)]
pub fn array_vec_guarded_push(v: &mut ArrayVec<u32, 8>, x: u32) {
    if v.remaining_capacity() > 0 {
        v.push(x);
    }
}

#[contract(effects(), deterministic)]
pub fn array_vec_extend(v: &mut ArrayVec<u32, 8>, x: &[u32]) -> bool {
    v.try_extend_from_slice(x).is_ok()
}

#[contract(effects(), deterministic)]
pub fn array_vec_iter(v: &ArrayVec<u32, 8>) -> u32 {
    v.iter().sum()
}

#[contract(effects(), deterministic)]
pub fn array_vec_struct(v: &mut ArrayVec<Named, 8>, x: Named) -> bool {
    v.try_push(x).is_ok()
}

#[contract(effects(), deterministic)]
pub fn array_vec_insert(v: &mut ArrayVec<u32, 8>) {
    v.insert(0, 1);
    v.remove(0);
}

#[contract(effects(), deterministic)]
pub fn array_vec_into_iter(v: ArrayVec<Named, 8>) -> usize {
    v.into_iter().map(|x| x.name.len()).sum()
}

#[contract(effects(), deterministic)]
pub fn array_string_push(v: &mut ArrayString<8>) -> bool {
    v.try_push_str("ab").is_ok()
}

#[contract(effects(), deterministic)]
pub fn either_either(v: Either<u32, u16>) -> u32 {
    v.either(|a| a, u32::from)
}

#[contract(effects(), deterministic)]
pub fn either_left(v: Either<u32, u16>) -> Option<u32> {
    v.left()
}

#[contract(effects(), deterministic)]
pub fn either_iter(v: &[u32], w: bool) -> u32 {
    let i = if w {
        Either::Left(v.iter())
    } else {
        Either::Right(v.iter().rev())
    };
    i.copied().sum()
}

#[contract(effects(), deterministic)]
pub fn once_cell(v: &OnceCell<u32>) -> u32 {
    *v.get_or_init(|| 3)
}

#[contract(effects(), deterministic)]
pub fn duration_add(v: Duration) -> u128 {
    (v * 2).as_nanos()
}

#[contract(effects(), deterministic)]
pub fn path_parts(v: &Path) -> Option<&OsStr> {
    v.file_name()
}

#[contract(effects(), deterministic)]
pub fn path_join(v: &Path) -> PathBuf {
    v.join("a").with_extension("b")
}

#[contract(effects(), deterministic)]
pub fn format_float(v: f64) -> String {
    format!("{v}")
}

#[contract(effects(), deterministic)]
pub fn format_float_precision(v: f64) -> String {
    format!("{v:.2}")
}
