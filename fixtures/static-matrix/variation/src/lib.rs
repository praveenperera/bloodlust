//! Contracts that forbid listed sources of variation, next to operations that have one or that
//! nobody reviewed

pub mod everyday;
pub mod hidden;
pub mod memory;

use std::{
    alloc::{Layout, alloc, dealloc},
    arch::asm,
    cell::{Cell, UnsafeCell},
    collections::{BTreeMap, HashMap},
    env,
    hash::{BuildHasherDefault, DefaultHasher},
    mem::MaybeUninit,
    process, ptr,
    sync::{
        Arc, LazyLock, Mutex, OnceLock, RwLock, Weak,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use bl::{Scratch, ScratchVecExt, contract};

/// Table with a fixed seed, whose order still depends on what it held before
pub type Table = HashMap<u32, u32, BuildHasherDefault<DefaultHasher>>;

/// Lists the keys of a tree, which have one order
#[contract(effects(), deterministic)]
pub fn tree_keys(tree: &BTreeMap<u32, u32>) -> Vec<u32> {
    tree.keys().copied().collect()
}

/// Lists the keys of a table in the order of their hashes
#[contract(effects(), deterministic)]
pub fn table_keys(table: &HashMap<u32, u32>) -> Vec<u32> {
    table.keys().copied().collect()
}

/// Lists the keys of a table without a random seed
#[contract(effects(), deterministic)]
pub fn fixed_table_keys(table: &Table) -> Vec<u32> {
    table.keys().copied().collect()
}

/// Prints a table
#[contract(effects(), deterministic)]
pub fn table_debug(table: &Table) -> String {
    format!("{table:?}")
}

/// Takes the entries out of a table behind two adapters
#[contract(effects(), deterministic)]
pub fn table_into_iter(table: Table) -> Option<u32> {
    table
        .into_iter()
        .find_map(|(key, value)| (value > 1).then_some(key))
}

/// Finds one entry, although no order shows
#[contract(effects(), deterministic)]
pub fn table_get(table: &Table) -> Option<u32> {
    table.get(&1).copied()
}

/// Reads the clock that the contract declares
#[contract(effects(clock), deterministic)]
pub fn clock(start: Instant) -> u128 {
    start.elapsed().as_nanos()
}

/// Reads the clock without the clause
#[contract(effects(clock))]
pub fn clock_without_promise(start: Instant) -> u128 {
    start.elapsed().as_nanos()
}

/// Reads the date
#[contract(effects(clock), deterministic)]
pub fn date() -> Option<Duration> {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
}

/// Compares two times from the caller, which reads no clock
#[contract(effects(), deterministic)]
pub fn times(start: Instant, end: Instant) -> Option<Duration> {
    end.checked_duration_since(start)
}

/// Reads a variable
#[contract(effects(env), deterministic)]
pub fn variable() -> bool {
    env::var_os("PRESET").is_some()
}

/// Reads a file
#[contract(effects(fs), deterministic)]
pub fn file() -> Option<Vec<u8>> {
    std::fs::read("preset.bin").ok()
}

/// Asks for the number of the process
#[contract(effects(process), deterministic)]
pub fn process_id() -> u32 {
    process::id()
}

/// Asks which thread runs
#[contract(effects(), deterministic)]
pub fn thread_id() -> thread::ThreadId {
    thread::current().id()
}

/// Asks whether the thread unwinds
#[contract(effects(), deterministic)]
pub fn thread_panicking() -> bool {
    thread::panicking()
}

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Reads what earlier calls of this thread left
#[contract(effects(), deterministic)]
pub fn thread_local_cell() -> u32 {
    DEPTH.replace(1)
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);
static NESTED: &AtomicUsize = &COUNTER;
static TABLE: LazyLock<u32> = LazyLock::new(|| 7);
static FIRST: OnceLock<u32> = OnceLock::new();
static mut PLAIN: u32 = 0;

struct Shared(UnsafeCell<u32>);

// SAFETY: nobody writes the cell
unsafe impl Sync for Shared {}

static CELL: Shared = Shared(UnsafeCell::new(0));

/// Reads a table that nothing can change
#[contract(effects(), deterministic)]
pub fn static_table(at: usize) -> u32 {
    static TABLE: [u32; 4] = [1, 2, 3, 4];
    TABLE[at & 3]
}

/// Counts its calls
#[contract(effects(), deterministic)]
pub fn static_atomic() -> usize {
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// Reaches the counter through another static
#[contract(effects(), deterministic)]
pub fn static_nested() -> usize {
    NESTED.load(Ordering::Relaxed)
}

/// Reads a mutable static
#[contract(effects(), deterministic)]
pub fn static_mutable() -> u32 {
    // SAFETY: nobody writes the static
    unsafe { PLAIN }
}

/// Reads a cell in a static without a call that could name it
#[contract(effects(), deterministic)]
pub fn static_cell() -> u32 {
    // SAFETY: nobody writes the cell
    unsafe { *CELL.0.get() }
}

/// Reads a value that the first use computes
#[contract(effects(), deterministic)]
pub fn static_lazy() -> u32 {
    *TABLE
}

/// Keeps the value of whichever call came first
#[contract(effects(), deterministic)]
pub fn static_once(value: u32) -> u32 {
    *FIRST.get_or_init(|| value)
}

/// Loads a value that another thread can change
#[contract(effects(), deterministic)]
pub fn atomic_load(value: &AtomicU32) -> u32 {
    value.load(Ordering::Relaxed)
}

/// Reads an atomic value that no other thread can reach
#[contract(effects(), deterministic)]
pub fn atomic_owned(value: &mut AtomicU32) -> u32 {
    *value.get_mut()
}

/// Reads a shared atomic value like an ordinary number
#[contract(effects(), deterministic)]
pub fn atomic_pointer(value: &AtomicU32) -> u32 {
    // SAFETY: nobody writes the value
    unsafe { *value.as_ptr() }
}

/// Hands the pointer function to a library function
#[contract(effects(), deterministic)]
pub fn atomic_pointer_item(value: Option<&AtomicU32>) -> bool {
    value.map(AtomicU32::as_ptr).is_some()
}

/// Sees a shared atomic value as an ordinary number
#[contract(effects(), deterministic)]
pub fn atomic_view(value: &AtomicU32) -> u32 {
    // SAFETY: both types have the same layout, and nobody writes the value
    unsafe { *std::ptr::from_ref(value).cast::<u32>() }
}

/// Copies a shared atomic value as a whole and reads the copy
#[contract(effects(), deterministic)]
pub fn atomic_copy(value: &AtomicU32) -> u32 {
    // SAFETY: the value is initialized and aligned, nobody writes it, and a copy frees nothing
    unsafe { ptr::read(value) }.into_inner()
}

/// Gives up an atomic value that no other thread can reach
#[contract(effects(), deterministic)]
pub fn atomic_taken(value: AtomicU32) -> u32 {
    value.into_inner()
}

/// Takes a lock
#[contract(effects(), deterministic)]
pub fn lock(value: &Mutex<u32>) -> u32 {
    value.lock().map_or(0, |value| *value)
}

/// Asks whether a lock is free
#[contract(effects(), deterministic)]
pub fn try_read(value: &RwLock<u32>) -> bool {
    value.try_read().is_ok()
}

/// Counts owners that other threads can add
#[contract(effects(), deterministic)]
pub fn arc_count(value: &Arc<u32>) -> usize {
    Arc::strong_count(value)
}

/// Drops the last owner only when no other thread has one
#[contract(effects(), deterministic)]
pub fn arc_drop(value: Arc<Vec<u32>>) {
    drop(value);
}

/// Reaches a value only while another thread keeps it
#[contract(effects(), deterministic)]
pub fn arc_upgrade(value: &Weak<u32>) -> bool {
    value.upgrade().is_some()
}

/// Compares floats, which has one result
#[contract(effects(), deterministic)]
pub fn float_compare(left: f64, right: f64) -> bool {
    left < right && left.total_cmp(&right).is_lt()
}

/// Adds floats, which leaves the bits of a `NaN` open
#[contract(effects(), deterministic)]
pub fn float_add(left: f32, right: f32) -> u32 {
    (left + right).to_bits()
}

/// Adds floats in an iterator
#[contract(effects(), deterministic)]
pub fn float_sum(values: &[f32]) -> f32 {
    values.iter().sum()
}

/// Asks the library of the target for a sine
#[contract(effects(), deterministic)]
pub fn float_sin(value: f64) -> f64 {
    value.sin()
}

/// Picks a float, and may pick either zero
#[contract(effects(), deterministic)]
pub fn float_min(left: f64, right: f64) -> f64 {
    left.min(right)
}

/// Widens a float, which can change the bits of a `NaN`
#[contract(effects(), deterministic)]
pub fn float_widen(value: f32) -> u64 {
    f64::from(value).to_bits()
}

/// Asks for storage and aborts without it
#[contract(effects(), deterministic)]
pub fn storage_abort(values: &mut Vec<u32>) {
    values.reserve(64);
}

/// Shows whether storage was left
#[contract(effects(), deterministic)]
pub fn storage_try(values: &mut Vec<u32>) -> bool {
    values.try_reserve(64).is_ok()
}

/// Shows whether storage was left through a pointer
#[contract(effects(), deterministic)]
pub fn storage_null(size: usize) -> bool {
    let Ok(layout) = Layout::from_size_align(size.max(1), 1) else {
        return false;
    };
    // SAFETY: the size is not zero, and the block goes back with the same layout
    unsafe {
        let block = alloc(layout);
        if block.is_null() {
            return false;
        }
        dealloc(block, layout);
    }
    true
}

/// Fills a vector on fixed storage, or ends the program
#[contract(effects(), deterministic)]
pub fn scratch_push(storage: &mut [MaybeUninit<u8>], from: &[u32]) -> usize {
    let scratch = Scratch::new(storage);
    let mut values = Vec::new_in(&scratch);
    values.extend_from_slice(from);
    values.len()
}

/// Shows whether fixed storage was left, which depends on the address of the buffer
#[contract(effects(), deterministic)]
pub fn scratch_try_push(storage: &mut [MaybeUninit<u8>]) -> bool {
    let scratch = Scratch::new(storage);
    let mut values = Vec::new_in(&scratch);
    values.try_push(3_u64).is_ok()
}

/// Shows how much padding the address of the buffer needed
#[contract(effects(), deterministic)]
pub fn scratch_used(scratch: &Scratch<'_>) -> usize {
    scratch.used()
}

/// Asks what the processor can do
#[contract(effects(), deterministic)]
pub fn processor() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
}

unsafe extern "C" {
    safe fn getpid() -> i32;
}

/// Calls into another language
#[contract(effects(), deterministic)]
pub fn foreign() -> i32 {
    getpid()
}

/// Calls into another language without the clause, and still fails for the services
#[contract(effects())]
pub fn foreign_without_promise() -> i32 {
    getpid()
}

/// Runs instructions that promise to depend only on their operands
#[contract(effects(), deterministic)]
pub fn pure_assembly(value: u32) -> u32 {
    double(value)
}

/// Runs the same instructions without the clause
#[contract(effects(), no_alloc(runtime))]
pub fn pure_assembly_without_promise(value: u32) -> u32 {
    double(value)
}

#[inline(never)]
fn double(value: u32) -> u32 {
    let result;
    // SAFETY: the instruction only doubles the register
    unsafe {
        asm!("lea {0:e}, [{1:r} + {1:r}]", out(reg) result, in(reg) value,
            options(pure, nomem, nostack, preserves_flags));
    }
    result
}

/// Reads memory that the hardware can change
#[contract(effects(), deterministic)]
pub fn volatile(value: &u32) -> u32 {
    // SAFETY: a reference points to a valid value
    unsafe { ptr::read_volatile(value) }
}

/// Holds every promise at once
#[contract(effects(), no_alloc(runtime), no_copy, steps, no_block, deterministic)]
pub fn all_clauses(left: u32, right: u32) -> Option<u32> {
    left.checked_mul(right)?.checked_div(3)
}

/// Appends bytes or ends the process when the vector cannot grow
#[contract(effects(), deterministic)]
pub fn write_bytes(to: &mut Vec<u8>, bytes: &[u8]) -> std::io::Result<usize> {
    std::io::Write::write(to, bytes)
}

/// Reports a refused reservation as an I/O error
#[contract(effects(), deterministic)]
pub fn read_bytes(mut bytes: &[u8], to: &mut Vec<u8>) -> std::io::Result<usize> {
    std::io::Read::read_to_end(&mut bytes, to)
}

/// Reads from a cursor with the same failure mode
#[contract(effects(), deterministic)]
pub fn read_cursor(
    from: &mut std::io::Cursor<Vec<u8>>,
    to: &mut Vec<u8>,
) -> std::io::Result<usize> {
    std::io::Read::read_to_end(from, to)
}

/// Leaves the reader to dispatch at run time
#[contract(effects(), deterministic)]
pub fn read_unknown(from: &mut dyn std::io::Read, to: &mut Vec<u8>) -> std::io::Result<usize> {
    from.read_to_end(to)
}

/// Takes an owned atomic through its container
#[contract(effects(), deterministic)]
pub fn atomic_cell(value: &Cell<AtomicU32>) -> u32 {
    value.replace(AtomicU32::new(0)).into_inner()
}

/// Keeps unique access through a mutable slice of an owned vector
#[contract(effects(), deterministic)]
pub fn atomic_first(values: &mut Vec<AtomicU32>) -> u32 {
    *values.as_mut_slice()[0].get_mut()
}

/// Reads through a unique reference made from a raw pointer
#[contract(effects(), deterministic)]
pub fn atomic_reference(n: u32) -> u32 {
    let value = AtomicU32::new(n);
    let raw = ptr::from_ref(&value).cast_mut();
    // SAFETY: only this call accesses the local atomic
    unsafe { *(&mut *raw).get_mut() }
}

/// Takes an atomic through a raw pointer
#[contract(effects(), deterministic)]
pub fn atomic_replace(n: u32) -> u32 {
    let value = AtomicU32::new(n);
    let raw = ptr::from_ref(&value).cast_mut();
    // SAFETY: only this call accesses the local atomic
    unsafe { ptr::replace(raw, AtomicU32::new(0)) }.into_inner()
}

/// Takes an atomic through NonNull
#[contract(effects(), deterministic)]
pub fn atomic_nonnull(n: u32) -> u32 {
    let value = AtomicU32::new(n);
    let raw = ptr::NonNull::from(&value);
    // SAFETY: only this call accesses the local atomic
    unsafe { raw.replace(AtomicU32::new(0)) }.into_inner()
}

/// Swaps two atomics before reading one
#[contract(effects(), deterministic)]
pub fn atomic_swap(n: u32) -> u32 {
    let value = AtomicU32::new(n);
    let mut other = AtomicU32::new(0);
    // SAFETY: the two local values are distinct and only this call accesses them
    unsafe { ptr::swap_nonoverlapping(ptr::from_ref(&value).cast_mut(), &mut other, 1) };
    other.into_inner()
}

/// Leaves the operation on the atomic to a function pointer
#[contract(effects(), deterministic)]
pub fn atomic_unknown(value: &AtomicU32, take: fn(&AtomicU32) -> u32) -> u32 {
    take(value)
}

/// Reads through a pointer without dropping a second copy of the value
#[contract(effects(), deterministic)]
pub fn inspect<T>(value: &T) {
    // SAFETY: the reference supplies a live, aligned value and the duplicate is never used
    std::mem::forget(unsafe { ptr::read(value) });
}

/// Copies a value whose storage is known at the call
#[contract(effects(), deterministic)]
pub fn inspect_number(value: &u32) {
    inspect(value);
}

/// Copies a value that another thread could change
#[contract(effects(), deterministic)]
pub fn inspect_atomic(value: &AtomicU32) {
    inspect(value);
}

/// Reads a pair with a field supplied by the caller
#[contract(effects(), deterministic)]
pub fn inspect_pair<T>(value: &(u32, T)) {
    inspect(value);
}

/// Leaves the source of a copy unresolved
#[contract(effects(), deterministic)]
pub fn inspect_unknown<T>(value: &T, read: fn(&T)) {
    read(value);
}

/// Formats a number with a reviewed formatter
#[contract(effects(), deterministic)]
pub fn hex_number(value: u64) -> String {
    format!("{value:#018x}")
}

/// Prints a pointer instead of its value
#[contract(effects(), deterministic)]
pub fn pointer_text(value: &u64) -> String {
    format!("{value:p}")
}

/// Uses the formatter for wide integers
#[contract(effects(), deterministic)]
pub fn wide_text(value: i128) -> String {
    value.to_string()
}

/// Uses the debug list formatter
#[contract(effects(), deterministic)]
pub fn list_text(values: &[Option<u32>]) -> String {
    format!("{values:?}")
}

/// Converts text with Unicode case rules
#[contract(effects(), deterministic)]
pub fn uppercase(value: &str) -> String {
    value.to_uppercase()
}

/// Copies text into a reference counted allocation
#[contract(effects(), deterministic)]
pub fn shared_text(value: &str) -> std::rc::Rc<str> {
    value.into()
}

/// Allocates a buffer without returning a storage error
#[contract(effects(), deterministic)]
pub fn text_buffer(len: usize) -> Box<[MaybeUninit<u8>]> {
    Box::new_uninit_slice(len)
}

/// Takes a value through a cell without an atomic instruction
#[contract(effects(), deterministic)]
pub fn cell_view(value: &mut AtomicU32) -> u32 {
    // SAFETY: Cell is transparent and the reference gives exclusive access
    let cell = unsafe { &*ptr::from_mut(value).cast::<Cell<AtomicU32>>() };
    cell.take().into_inner()
}

/// Uses an atomic instruction after recovering the original pointer
#[contract(effects(), deterministic)]
pub fn cast_load(value: &AtomicU32) -> u32 {
    // SAFETY: the original reference supplies the required alignment and lifetime
    unsafe { AtomicU32::from_ptr(value.as_ptr()) }.load(Ordering::Relaxed)
}

/// Orders memory accesses without loading an atomic
#[contract(effects(), deterministic)]
pub fn fence() {
    std::sync::atomic::fence(Ordering::SeqCst);
}

/// Returns a pointer to a global atomic without an atomic instruction
#[contract(effects(), deterministic)]
pub fn static_pointer() -> *mut usize {
    COUNTER.as_ptr()
}

/// Recovers ownership of an atomic after a round trip through a raw pointer
#[contract(effects(), deterministic)]
pub fn box_round_trip(value: Box<AtomicU32>) -> u32 {
    let raw = Box::into_raw(value);
    // SAFETY: the pointer came from this box and ownership transfers once
    (*unsafe { Box::from_raw(raw) }).into_inner()
}

/// Reports a short input with a fixed error message
#[contract(effects(), deterministic)]
pub fn exact(mut src: &[u8], dst: &mut [u8]) -> std::io::Result<()> {
    std::io::Read::read_exact(&mut src, dst)
}

/// Reports a short output with a fixed error message
#[contract(effects(), deterministic)]
pub fn write_slice(mut dst: &mut [u8], src: &[u8]) -> std::io::Result<()> {
    std::io::Write::write_all(&mut dst, src)
}

/// The iterator remembers whether it has advanced inside its own buffer
#[contract(effects(), deterministic)]
pub fn sorted_entries(items: Vec<(u32, u32)>) -> BTreeMap<u32, u32> {
    items.into_iter().collect()
}

/// Exchanges the contents even when the two cells are the same
#[contract(effects(), deterministic)]
pub fn swap_cells(a: &Cell<u32>, b: &Cell<u32>) {
    a.swap(b);
}

/// Clones the value if another owner still needs it
#[contract(effects(), deterministic)]
pub fn update_shared(value: &mut std::rc::Rc<u32>) {
    *std::rc::Rc::make_mut(value) = 5;
}

/// Moves a box into shared storage
#[contract(effects(), deterministic)]
pub fn share_box(value: Box<u32>) -> std::rc::Rc<u32> {
    value.into()
}

/// Moves a vector into shared storage
#[contract(effects(), deterministic)]
pub fn share_vec(value: Vec<u32>) -> std::rc::Rc<[u32]> {
    value.into()
}

/// Allocates the empty string and its counts
#[contract(effects(), deterministic)]
pub fn empty_text() -> std::rc::Rc<String> {
    std::rc::Rc::default()
}

/// Removes spaces and then drains the string
#[contract(effects(), deterministic)]
pub fn edit_text(text: &mut String) -> usize {
    text.retain(|c| c != ' ');
    text.drain(..).count()
}

/// The predicate can still consult a clock
#[contract(effects(clock), deterministic)]
pub fn timed_text(text: &mut String, deadline: Instant) {
    text.retain(|_| Instant::now() < deadline);
}

/// An error kind alone says nothing about storage
#[contract(effects(), deterministic)]
pub fn invalid_data() -> std::io::Error {
    std::io::ErrorKind::InvalidData.into()
}

/// The conversion reports a storage failure even when the caller supplied it
#[contract(effects(), deterministic)]
pub fn reserve_error(error: std::collections::TryReserveError) -> std::io::Error {
    std::io::Error::from(error)
}

/// A predicate supplied as a pointer can run unreviewed code
#[contract(effects(), deterministic)]
pub fn filter_text(text: &mut String, keep: fn(char) -> bool) {
    text.retain(keep);
}
