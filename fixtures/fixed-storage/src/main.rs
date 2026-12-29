//! Contracts that fixed storage alone does not keep
//!
//! Each one breaks on purpose. Stable Rust accepts them all, and the budget of a run only notices
//! the heap once the fixed storage is full

use std::{
    alloc::{AllocError, Allocator, Global, Global as Quiet, Layout, System},
    env,
    ffi::c_void,
    hint::black_box,
    ptr::NonNull,
    time::Instant,
};

use bloodlust::{Counting, contract, prepare_counting};
use fixed_storage::Fixed;

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

/// Fixed storage that continues on the heap of the program
struct OrGlobal<'a>(&'a Fixed<256>);

// SAFETY: every block comes from one of two allocators, and none is ever returned
unsafe impl Allocator for OrGlobal<'_> {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        self.0.allocate(layout).or_else(|_| Global.allocate(layout))
    }

    unsafe fn deallocate(&self, _block: NonNull<u8>, _layout: Layout) {}
}

/// Fixed storage that continues on the heap of the operating system
struct OrSystem<'a>(&'a Fixed<256>);

// SAFETY: every block comes from one of two allocators, and none is ever returned
unsafe impl Allocator for OrSystem<'_> {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        self.0.allocate(layout).or_else(|_| System.allocate(layout))
    }

    unsafe fn deallocate(&self, _block: NonNull<u8>, _layout: Layout) {}
}

/// Fixed storage that measures how long a request takes
struct Timed<'a>(&'a Fixed<256>);

// SAFETY: every method is the one of the fixed storage
unsafe impl Allocator for Timed<'_> {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        black_box(Instant::now());
        self.0.allocate(layout)
    }

    unsafe fn deallocate(&self, block: NonNull<u8>, layout: Layout) {
        // SAFETY: the caller promises the same
        unsafe { self.0.deallocate(block, layout) }
    }
}

unsafe extern "C" {
    fn aligned_alloc(alignment: usize, size: usize) -> *mut c_void;
    fn free(block: *mut c_void);
}

/// Storage of a library that is not written in Rust
struct Foreign;

// SAFETY: the C library returns new blocks, and gets each one back once
unsafe impl Allocator for Foreign {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let layout = layout
            .align_to(size_of::<usize>())
            .map_err(|_| AllocError)?
            .pad_to_align();
        // SAFETY: the alignment is a power of two, and the size is a multiple of it
        let block = unsafe { aligned_alloc(layout.align(), layout.size()) };
        let block = NonNull::new(block.cast()).ok_or(AllocError)?;
        Ok(NonNull::slice_from_raw_parts(block, layout.size()))
    }

    unsafe fn deallocate(&self, block: NonNull<u8>, _layout: Layout) {
        // SAFETY: the block came from `aligned_alloc`
        unsafe { free(block.as_ptr().cast()) }
    }
}

/// Value whose destructor reads the clock
struct Sample(u32);

impl Drop for Sample {
    fn drop(&mut self) {
        black_box(Instant::now());
    }
}

/// Breaks its contract when the fixed storage is full
#[contract(effects(), no_alloc(runtime))]
fn continues_on_global(storage: &Fixed<256>, input: &[u32]) -> u32 {
    let mut values = Vec::new_in(OrGlobal(storage));
    values.extend_from_slice(input);

    values.iter().sum()
}

/// Breaks its contract when the fixed storage is full, unseen by the budget of the run
#[contract(effects(), no_alloc(runtime))]
fn continues_on_system(storage: &Fixed<256>, input: &[u32]) -> u32 {
    let mut values = Vec::new_in(OrSystem(storage));
    values.extend_from_slice(input);

    values.iter().sum()
}

/// Breaks its contract behind a reference to the same allocator
#[contract(effects(), no_alloc(runtime))]
fn continues_behind_a_reference(storage: &Fixed<256>) -> u32 {
    let allocator = OrGlobal(storage);
    let value = Box::new_in(8, &allocator);

    *value
}

/// Breaks its contract in the allocator, before the vector has a value
#[contract(effects(), no_alloc(runtime))]
fn reads_the_clock(storage: &Fixed<256>) -> u32 {
    let mut values = Vec::new_in(Timed(storage));
    values.push(9);

    values[0]
}

/// Cannot be judged, because any allocator can be behind the trait object
#[contract(effects(), no_alloc(runtime))]
fn any_allocator(storage: &dyn Allocator) -> u32 {
    let mut values = Vec::new_in(storage);
    values.push(10);

    values[0]
}

/// Cannot be judged, because the checker does not see foreign code
#[contract(effects(), no_alloc(runtime))]
fn foreign_code() -> u32 {
    let mut values = Vec::new_in(Foreign);
    values.push(11);

    values[0]
}

/// Breaks its contract in the destructor of an element
#[contract(effects(), no_alloc(runtime))]
fn drops_elements(storage: &Fixed<256>) -> u32 {
    let mut values = Vec::new_in(storage);
    values.push(Sample(12));

    values[0].0
}

/// Breaks its contract with the heap under a harmless name
#[contract(effects(), no_alloc(runtime))]
fn renamed_heap() -> Vec<u32, Quiet> {
    let mut values = Vec::new_in(Quiet);
    if black_box(false) {
        values.push(13);
    }

    values
}

/// Breaks its contract, because a stable sort takes its buffer from the heap for long inputs
#[contract(effects(), no_alloc(runtime))]
fn stable_sort(storage: &Fixed<256>, input: &[u32]) -> u32 {
    let mut values = Vec::new_in(storage);
    values.extend_from_slice(input);
    values.sort();

    values[0]
}

fn main() {
    prepare_counting().unwrap();
    let storage = Fixed::new();
    match env::args().nth(1).as_deref() {
        Some("--global") => {
            println!("{}", continues_on_global(&storage, &[1; 100]));
            return;
        }
        Some("--system") => {
            println!("{}", continues_on_system(&storage, &[1; 100]));
            return;
        }
        Some("--abort") => {
            println!("{}", fixed_storage::grow(&storage, &[1; 100]));
            return;
        }
        Some(_) => panic!("usage: fixed-storage [--global | --system | --abort]"),
        None => {}
    }

    let results = [
        continues_on_global(&storage, &[1, 2]),
        continues_on_system(&storage, &[1, 2]),
        continues_behind_a_reference(&storage),
        reads_the_clock(&storage),
        any_allocator(&&storage),
        foreign_code(),
        drops_elements(&storage),
        stable_sort(&storage, &[3, 1, 2]),
    ];
    assert!(renamed_heap().is_empty());
    println!("{results:?}");
}
