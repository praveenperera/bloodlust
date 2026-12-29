//! Vectors and boxes on storage that already exists, in contracts that allow no heap storage
//!
//! No rule of the checker knows the allocators in this package. A contract here holds because
//! their code reaches nothing that it excludes. The program next to this library has the
//! allocators that only look like them

use std::{
    alloc::{AllocError, Allocator, Layout},
    cell::{Cell, UnsafeCell},
    collections::TryReserveError,
    mem::MaybeUninit,
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
};

use bloodlust::contract;

/// Storage of a fixed size, which lends out one block after another
///
/// A block is not used again before the storage is dropped. Only a reference is an allocator,
/// because the blocks have to stay where they are
pub struct Fixed<const SIZE: usize> {
    bytes: UnsafeCell<[MaybeUninit<u8>; SIZE]>,
    used: Cell<usize>,
}

impl<const SIZE: usize> Fixed<SIZE> {
    /// Creates storage without any block
    pub const fn new() -> Self {
        Self {
            bytes: UnsafeCell::new([MaybeUninit::uninit(); SIZE]),
            used: Cell::new(0),
        }
    }
}

impl<const SIZE: usize> Default for Fixed<SIZE> {
    fn default() -> Self {
        Self::new()
    }
}

// SAFETY: every block is inside of the borrowed storage and starts behind all earlier ones
unsafe impl<const SIZE: usize> Allocator for &Fixed<SIZE> {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let base = self.bytes.get().cast::<u8>();
        let used = self.used.get();
        let padding = base.wrapping_add(used).align_offset(layout.align());
        let start = used.checked_add(padding).ok_or(AllocError)?;
        let end = start.checked_add(layout.size()).ok_or(AllocError)?;
        if end > SIZE {
            return Err(AllocError);
        }

        self.used.set(end);
        let block = NonNull::new(base.wrapping_add(start)).ok_or(AllocError)?;
        Ok(NonNull::slice_from_raw_parts(block, layout.size()))
    }

    unsafe fn deallocate(&self, _block: NonNull<u8>, _layout: Layout) {}
}

/// Allocator without a size, whose storage is one block that the whole program shares
pub struct Page;

const PAGE_SIZE: usize = 64;

#[repr(align(16))]
struct Shared(UnsafeCell<[MaybeUninit<u8>; PAGE_SIZE]>);

// SAFETY: `PAGE_TAKEN` gives the storage to one owner at a time
unsafe impl Sync for Shared {}

static PAGE: Shared = Shared(UnsafeCell::new([MaybeUninit::uninit(); PAGE_SIZE]));
static PAGE_TAKEN: AtomicBool = AtomicBool::new(false);

// SAFETY: the static storage has one owner until that owner returns it
unsafe impl Allocator for Page {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let fits = layout.size() <= PAGE_SIZE && layout.align() <= align_of::<Shared>();
        if !fits || PAGE_TAKEN.swap(true, Ordering::Acquire) {
            return Err(AllocError);
        }

        let block = NonNull::new(PAGE.0.get().cast::<u8>()).ok_or(AllocError)?;
        Ok(NonNull::slice_from_raw_parts(block, layout.size()))
    }

    unsafe fn deallocate(&self, _block: NonNull<u8>, _layout: Layout) {
        PAGE_TAKEN.store(false, Ordering::Release);
    }
}

/// Module with the path of the heap of the standard library
pub mod alloc {
    /// Module with the path of the heap of the standard library
    #[expect(clippy::module_inception, reason = "the library has this path too")]
    pub mod alloc {
        use std::{
            alloc::{AllocError, Allocator, Layout},
            ptr::NonNull,
        };

        use crate::Fixed;

        /// Allocator with the name of the heap, which only uses fixed storage
        pub struct Global<'a>(pub &'a Fixed<256>);

        // SAFETY: every method is the one of the fixed storage
        unsafe impl Allocator for Global<'_> {
            fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
                self.0.allocate(layout)
            }

            unsafe fn deallocate(&self, block: NonNull<u8>, layout: Layout) {
                // SAFETY: the caller promises the same
                unsafe { self.0.deallocate(block, layout) }
            }
        }
    }
}

/// Adds values in every way that can ask for more storage
///
/// Aborts when the storage is too small, so the result notes that separately
#[contract(effects(), no_alloc(runtime))]
pub fn grow(storage: &Fixed<256>, input: &[u32]) -> u32 {
    let mut values = Vec::with_capacity_in(input.len(), storage);
    values.extend_from_slice(input);
    values.push(1);
    values.extend(input.iter().map(|value| value + 1));
    values.reserve(1);
    values.insert(0, 7);

    values.iter().sum()
}

/// Uses a vector in every way that works with the storage it already has
#[contract(effects(), no_alloc(runtime))]
pub fn rearrange(values: &mut Vec<u32, &Fixed<256>>) -> Option<u32> {
    let last = values.pop();
    values.retain(|value| value % 2 == 1);
    values.sort_unstable();
    for value in values.iter_mut() {
        *value += 1;
    }
    values.truncate(2);
    let sum = values.iter().sum::<u32>();
    values.clear();

    last.map(|last| last + sum)
}

/// Consumes a vector and returns its storage
#[contract(effects(), no_alloc(runtime))]
pub fn consume(values: Vec<u32, &Fixed<256>>) -> u32 {
    values
        .into_iter()
        .rev()
        .fold(0, |sum, value| sum * 10 + value)
}

/// Moves values into boxes, also a vector into a boxed slice
#[contract(effects(), no_alloc(runtime))]
pub fn boxed(storage: &Fixed<256>) -> u32 {
    let mut values = Vec::new_in(storage);
    values.push(20);
    let values = values.into_boxed_slice();
    let value = Box::new_in(22, storage);

    values[0] + *value
}

/// Appends a copy of the input, or returns the error when the storage is too small
///
/// `push` and `extend` contain a call that aborts, also after a successful reservation. Writing
/// to the reserved storage directly has none
///
/// # Errors
///
/// Fails without a change when there is no storage for all of the input
#[contract(effects(), no_alloc(runtime))]
pub fn try_append(
    values: &mut Vec<u32, &Fixed<256>>,
    input: &[u32],
) -> Result<(), TryReserveError> {
    values.try_reserve_exact(input.len())?;
    for (slot, value) in values.spare_capacity_mut().iter_mut().zip(input) {
        slot.write(*value);
    }
    let length = values.len() + input.len();
    // SAFETY: the reservation has room for the input, and the loop wrote all of it
    unsafe { values.set_len(length) };

    Ok(())
}

/// Uses an allocator that is only a name for static storage
///
/// # Errors
///
/// Fails when another vector has the storage
#[contract(effects(), no_alloc(runtime))]
pub fn through_handle() -> Result<u32, TryReserveError> {
    let mut values = Vec::new_in(Page);
    values.try_reserve_exact(4)?;
    values.extend_from_slice(&[4, 3, 2, 1]);

    Ok(values.iter().sum())
}

/// Uses an allocator through one more reference
#[contract(effects(), no_alloc(runtime))]
pub fn through_reference(storage: &&Fixed<256>) -> u32 {
    let mut values = Vec::new_in(storage);
    values.push(5);

    values[0]
}

/// Uses fixed storage that has the name of the heap
#[contract(effects(), no_alloc(runtime))]
pub fn named_like_the_heap(storage: &Fixed<256>) -> u32 {
    let mut values = Vec::new_in(alloc::alloc::Global(storage));
    values.push(6);

    values[0]
}
