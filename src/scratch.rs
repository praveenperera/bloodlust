//! Fixed storage for standard collections

mod fallible;
#[cfg(kani)]
mod proofs;
mod scopes;

use std::{
    alloc::{AllocError, Allocator, Layout},
    cell::Cell,
    error::Error,
    fmt::{self, Debug, Display, Formatter},
    marker::PhantomData,
    mem::MaybeUninit,
    ptr::NonNull,
};

pub use fallible::{CollectResult, Rejected, ScratchVecExt};
use scopes::Scopes;

/// A request did not fit the available scratch space or scope slots
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScratchFull;

impl Display for ScratchFull {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("scratch space exhausted")
    }
}

impl Error for ScratchFull {}

/// A fixed-capacity allocator that borrows a byte buffer
///
/// Pass a shared reference to [`Vec::new_in`] or [`Box::new_in`]. The collection
/// owns its elements and drops them as usual, including on early return and unwind.
/// A leaked slice or box still borrows the allocator. Leaking or forgetting a
/// collection skips its destructors. [`reset`](Self::reset) recovers space once
/// all borrows end, without running skipped destructors or clearing bytes
///
/// Each nonempty block costs its exact size plus enough padding to align its
/// start from the current cursor. A zero-sized block is always free. No header
/// goes in the buffer. The last block can grow or shrink in place if alignment
/// permits and the new end fits. A move needs space for both blocks. Freeing the
/// block at the cursor returns its bytes and any padding still tracked for the
/// most recent allocation. Older holes and padding can persist until the last
/// live block is freed, reset or scope exit
///
/// Ordinary collection operations such as `push` can abort on exhaustion.
/// Use [`ScratchVecExt`], [`try_box`](Self::try_box) and [`try_collect`](Self::try_collect)
/// to recover the input on failure without calling the allocation error handler.
/// Scratch never requests global storage. Elements and iterators can still do so
///
/// ```
/// use bloodlust::Scratch;
/// use std::mem::MaybeUninit;
///
/// let mut bytes = [MaybeUninit::uninit(); 8];
/// let mut scratch = Scratch::new(&mut bytes);
/// let mut outer = Vec::new_in(&scratch);
/// outer.try_reserve_exact(4)?;
/// outer.push(7_u8);
/// {
///     let inner = scratch.scope_with_limit(2)?;
///     let pair = Box::new_in([outer[0], 8], &inner);
///     assert_eq!(*pair, [7, 8]);
///     assert_eq!(scratch.peak(), 6);
/// }
/// assert_eq!(scratch.remaining(), 4);
/// drop(outer);
/// scratch.reset();
/// assert_eq!(scratch.peak(), 0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Scratch<'buf, const SLOTS: usize = 4> {
    base: NonNull<u8>,
    capacity: usize,
    storage: PhantomData<&'buf mut [MaybeUninit<u8>]>,
    blocks: Cell<Blocks>,
    scopes: Scopes<SLOTS>,
    parent: Option<&'buf Scratch<'buf, SLOTS>>,
    /// Bytes that all descendants use
    nested: Cell<usize>,
    /// Highest use before the last time that bytes were given back. Only then can
    /// the use at present stop being the highest, so nothing has to look at it before
    settled: Cell<usize>,
}

impl<const SLOTS: usize> Debug for Scratch<'_, SLOTS> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scratch")
            .field("capacity", &self.capacity())
            .field("used", &self.used())
            .field("peak", &self.peak())
            .finish()
    }
}

#[derive(Default, Clone, Copy)]
struct Blocks {
    end: usize,
    live: usize,
    padding: usize,
}

impl<'buf> Scratch<'buf> {
    /// Borrows a slice, with room for four simultaneous children at each level
    ///
    /// A stack array and a reusable `Box<[MaybeUninit<u8>]>` both coerce to
    /// this slice. [`Self::with_slots`] selects a different sibling count
    pub fn new(storage: &'buf mut [MaybeUninit<u8>]) -> Self {
        Self::with_slots(storage)
    }
}

impl<'buf, const SLOTS: usize> Scratch<'buf, SLOTS> {
    /// Borrows a buffer with space for `SLOTS` simultaneous nonempty child scopes
    ///
    /// Each level has its own slots, outside the byte buffer. For example,
    /// `Scratch::<8>::with_slots(&mut bytes)` supports eight siblings per level
    pub fn with_slots(storage: &'buf mut [MaybeUninit<u8>]) -> Self {
        Self::empty(NonNull::from(&mut *storage).cast(), storage.len(), None)
    }

    fn empty(base: NonNull<u8>, capacity: usize, parent: Option<&'buf Self>) -> Self {
        Self {
            base,
            capacity,
            storage: PhantomData,
            blocks: Cell::default(),
            scopes: Scopes::new(capacity),
            parent,
            nested: Cell::new(0),
            settled: Cell::new(0),
        }
    }

    /// Returns the byte length of this scope's buffer
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the contiguous bytes available at this scope's cursor, before padding
    ///
    /// Child reservations stop the cursor. A child can also reuse a gap beyond
    /// another child, even when the cursor cannot reach it
    pub fn remaining(&self) -> usize {
        self.scopes.ceiling() - self.blocks.get().end
    }

    /// Returns bytes consumed by blocks, padding and holes in this scope and its
    /// descendants. Unused capacity reserved for a child does not count
    #[inline]
    pub fn used(&self) -> usize {
        self.blocks.get().end + self.nested.get()
    }

    /// Returns the highest [`used`](Self::used) since construction or reset
    #[inline]
    pub fn peak(&self) -> usize {
        self.settled.get().max(self.used())
    }

    /// Recovers the entire buffer and starts a new peak measurement
    ///
    /// All outstanding borrows must end first. Resetting a child preserves its
    /// reservation and the peak of every ancestor
    pub fn reset(&mut self) {
        self.return_from_ancestors(self.used());
        self.blocks.set(Blocks::default());
        self.nested.set(0);
        self.settled.set(0);
        self.scopes = Scopes::new(self.capacity);
    }

    /// Lends the largest free contiguous range until the returned scope drops
    ///
    /// Outer collections remain usable. Siblings may drop in any order. A
    /// forgotten child keeps its range and slot reserved until reset or scope
    /// exit. Returns [`ScratchFull`] if a nonempty range needs an unavailable slot
    pub fn scope(&self) -> Result<Scratch<'_, SLOTS>, ScratchFull> {
        self.child(None)
    }

    /// Reserves exactly `bytes` at the high end of a free range, including
    /// any padding the child will need. Returns [`ScratchFull`] if no range
    /// fits or all slots are occupied. Empty scopes need no slot
    pub fn scope_with_limit(&self, bytes: usize) -> Result<Scratch<'_, SLOTS>, ScratchFull> {
        self.child(Some(bytes))
    }

    fn child(&self, limit: Option<usize>) -> Result<Scratch<'_, SLOTS>, ScratchFull> {
        let span = self.scopes.reserve(self.blocks.get().end, limit)?;
        // SAFETY: the reservation lies within the borrowed buffer, including
        // its one-past end for an empty child. No slice covers live blocks
        let base = unsafe { self.base.add(span.start) };
        Ok(Scratch::empty(base, span.len(), Some(self)))
    }

    // the steps of a box or a push are short, but at `opt-level` s and z they stay calls
    // unless inlining is forced

    /// Moves the cursor up to the end of `blocks`, `bytes` behind the present one
    #[inline(always)]
    fn advance(&self, blocks: Blocks, bytes: usize) {
        self.blocks.set(blocks);
        // disjoint reservations keep each total within its buffer length
        let mut level = self.parent;
        while let Some(scope) = level {
            scope.nested.set(scope.nested.get() + bytes);
            level = scope.parent;
        }
    }

    /// Moves the cursor back to the end of `blocks`, `bytes` before the present one
    #[inline(always)]
    fn retreat(&self, blocks: Blocks, bytes: usize) {
        self.settled.set(self.peak());
        self.blocks.set(blocks);
        self.return_from_ancestors(bytes);
    }

    #[inline(always)]
    fn return_from_ancestors(&self, bytes: usize) {
        let mut level = self.parent;
        while let Some(scope) = level {
            scope.settled.set(scope.peak());
            scope.nested.set(scope.nested.get() - bytes);
            level = scope.parent;
        }
    }
}

impl<const SLOTS: usize> Drop for Scratch<'_, SLOTS> {
    fn drop(&mut self) {
        if let Some(parent) = self.parent
            && self.capacity != 0
        {
            self.return_from_ancestors(self.used());
            parent
                .scopes
                .release(self.base.addr().get() - parent.base.addr().get());
        }
    }
}

/// Bytes from `address` to the next multiple of `align`
///
/// The mask also serves as the test for alignment. `is_multiple_of` would divide, because
/// the compiler does not use that an alignment is a power of two
#[inline(always)]
fn padding(address: usize, align: usize) -> usize {
    address.wrapping_neg() & (align - 1)
}

impl<const SLOTS: usize> Scratch<'_, SLOTS> {
    #[inline(always)]
    fn allocate_block(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        if layout.size() == 0 {
            return Ok(NonNull::slice_from_raw_parts(layout.dangling_ptr(), 0));
        }
        self.place(layout, self.blocks.get().live + 1)
    }

    /// Puts a nonempty block at the cursor, after which `live` blocks are in use
    #[inline(always)]
    fn place(&self, layout: Layout, live: usize) -> Result<NonNull<[u8]>, AllocError> {
        let end = self.blocks.get().end;
        let padding = padding(self.base.addr().get() + end, layout.align());
        // cannot overflow, a layout is at most isize::MAX when rounded up to its alignment
        let bytes = padding + layout.size();
        if bytes > self.scopes.ceiling() - end {
            return Err(AllocError);
        }
        let blocks = Blocks {
            end: end + bytes,
            live,
            padding,
        };
        self.advance(blocks, bytes);
        // SAFETY: the cursor and padding place this aligned block after all live
        // blocks, and the ceiling check keeps its end inside unreserved storage
        let ptr = unsafe { self.base.add(end + padding) };
        Ok(NonNull::slice_from_raw_parts(ptr, layout.size()))
    }

    // only a nonempty live block at the cursor can rewind it
    #[inline(always)]
    fn release_block(&self, ptr: NonNull<u8>, layout: Layout) {
        if layout.size() == 0 {
            return;
        }
        let Blocks { end, live, padding } = self.blocks.get();
        if live == 1 {
            self.retreat(Blocks::default(), end);
            return;
        }
        let start = ptr.addr().get() - self.base.addr().get();
        let mut blocks = Blocks {
            end,
            live: live - 1,
            padding,
        };
        if start + layout.size() == end {
            blocks.end = start - padding;
            blocks.padding = 0;
            self.retreat(blocks, end - blocks.end);
        } else {
            self.blocks.set(blocks);
        }
    }

    /// Adds `bytes` to the live nonempty block between two positions in the buffer
    ///
    /// Returns false without any change when it is not the last block, or when
    /// the bytes do not fit. Both `end` and `bytes` are at most `isize::MAX`
    #[inline(always)]
    fn extend_last(&self, end: usize, bytes: usize) -> bool {
        let blocks = self.blocks.get();
        if end != blocks.end || end + bytes > self.scopes.ceiling() {
            return false;
        }
        let blocks = Blocks {
            end: end + bytes,
            ..blocks
        };
        self.advance(blocks, bytes);
        true
    }

    /// Moves a block to the cursor and gives up its old place, which stays behind as a hole
    ///
    /// # Safety
    ///
    /// The old block is nonempty and live, and both blocks have at least `kept` bytes. The new
    /// layout is nonempty
    #[inline(always)]
    unsafe fn relocate(
        &self,
        ptr: NonNull<u8>,
        kept: usize,
        new: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        // one block goes and one comes. The old one cannot rewind the cursor, because the new
        // one is behind it
        let block = self.place(new, self.blocks.get().live)?;
        // SAFETY: the caller supplies a live old block. Its bytes are untouched, and the new
        // block is disjoint from it. Both cover the bytes to keep
        unsafe {
            ptr.as_ptr()
                .copy_to_nonoverlapping(block.cast().as_ptr(), kept);
        }
        Ok(block)
    }

    /// Requires a live block from this allocator with its exact old layout, and no smaller new one
    unsafe fn enlarge(
        &self,
        ptr: NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        if old.size() == 0 {
            return self.allocate_block(new);
        }
        let address = ptr.addr().get();
        let start = address - self.base.addr().get();
        if padding(address, new.align()) == 0 {
            let end = start + old.size();
            let newest = end == self.blocks.get().end;
            if newest && !self.extend_last(end, new.size() - old.size()) {
                return Err(AllocError);
            }
            if newest || new.size() == old.size() {
                // SAFETY: the block now has its new size at the same place. Derive from the
                // buffer for the full range
                let block = unsafe { self.base.add(start) };
                return Ok(NonNull::slice_from_raw_parts(block, new.size()));
            }
        }
        // SAFETY: guaranteed by the caller, and no block that is larger is empty
        unsafe { self.relocate(ptr, old.size(), new) }
    }

    /// Requires a live block from this allocator with its exact old layout, and no larger new one
    unsafe fn reduce(
        &self,
        ptr: NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        if new.size() == 0 {
            self.release_block(ptr, old);
            return Ok(NonNull::slice_from_raw_parts(new.dangling_ptr(), 0));
        }
        let address = ptr.addr().get();
        if padding(address, new.align()) != 0 {
            // SAFETY: guaranteed by the caller, and no block that is larger is empty
            return unsafe { self.relocate(ptr, new.size(), new) };
        }
        let (blocks, start) = (self.blocks.get(), address - self.base.addr().get());
        let freed = old.size() - new.size();
        if start + old.size() == blocks.end && freed != 0 {
            let end = blocks.end - freed;
            self.retreat(Blocks { end, ..blocks }, freed);
        }
        // SAFETY: the old block covers the new one, which starts at the same place
        let block = unsafe { self.base.add(start) };
        Ok(NonNull::slice_from_raw_parts(block, new.size()))
    }
}

// SAFETY: equivalent references share the same cursor, scope reservations and
// exclusive buffer loan. Moving or copying a reference cannot move the bytes.
// Reset and scope drop require all such borrows to end. Children get disjoint
// reservations until drop, including when a sibling is moved or forgotten.
// Blocks have exactly the requested layout, so every fitting layout is exact.
// The cursor and live count are bounded by the slice length (only nonempty
// blocks count). Checked requests fail before mutation and no path calls user code
unsafe impl<const SLOTS: usize> Allocator for &Scratch<'_, SLOTS> {
    #[inline(always)]
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        self.allocate_block(layout)
    }

    #[inline(always)]
    unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
        self.release_block(ptr, layout);
    }

    unsafe fn grow(
        &self,
        ptr: NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        // SAFETY: the caller supplies a live block and its fitting layout
        unsafe { self.enlarge(ptr, old, new) }
    }

    unsafe fn grow_zeroed(
        &self,
        ptr: NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        // SAFETY: the caller supplies a live block and its fitting layout
        let block = unsafe { self.enlarge(ptr, old, new)? };
        if new.size() > old.size() {
            // SAFETY: the call returned exactly the new size and preserved the
            // prefix. The remaining suffix is writable and has not been exposed
            unsafe {
                block
                    .cast::<u8>()
                    .add(old.size())
                    .write_bytes(0, new.size() - old.size());
            }
        }
        Ok(block)
    }

    unsafe fn shrink(
        &self,
        ptr: NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        // SAFETY: the caller supplies a live block and its fitting layout
        unsafe { self.reduce(ptr, old, new) }
    }
}
