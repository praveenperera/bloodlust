//! The bytes of the buffer, for any position in it

use super::*;

/// The block moves, stays and is not zeroed, or grows with zeros where it is
const MOVE: u8 = 0;
const KEEP: u8 = 1;
const ZERO: u8 = 2;
const MOVE_ZERO: u8 = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Every interesting case can happen
    Reached,
    /// Every byte outside the returned block stays, and after a failure every byte
    Outside,
    /// The common prefix has the old bytes
    Prefix,
    /// The rest is zero
    Zeros,
    /// A move copies exactly the common prefix, and nothing else is ever copied
    Copied,
    /// Zeroed growth fills exactly the rest, and nothing else is ever filled
    Filled,
    /// Copying and filling is all that changes the buffer
    Silent,
}

prove! {
    bytes_new = zeroed::<1>, 2 => Reached Outside Zeros;
    tiny_move = tiny::<MOVE>, 2 => Outside Prefix;
    tiny_keep = tiny::<KEEP>, 2 => Outside Prefix;
    tiny_zero = tiny::<ZERO>, 2 => Outside Prefix Zeros;
    tiny_move_zero = tiny::<MOVE_ZERO>, 2 => Outside Prefix Zeros;
}

prove! {
    record:
    bytes_move = resize::<1, MOVE>, 2 => Reached Copied Filled Silent;
    bytes_keep = resize::<1, KEEP>, 2 => Reached Copied Filled Silent;
    bytes_zero = resize::<1, ZERO>, 2 => Reached Copied Filled Silent;
    bytes_move_zero = resize::<1, MOVE_ZERO>, 2 => Reached Copied Filled Silent;
}

/// The bytes after the real operations, for buffers of up to 16 bytes
fn tiny<const CASE: u8>(claim: Claim, _: Storage) {
    resize::<1, CASE>(claim, tiny_storage());
}

/// A new block, or one that grows from nothing, is zero
///
/// Writes nothing outside the returned block, so all other blocks and children keep their bytes
fn zeroed<const N: usize>(claim: Claim, storage: Storage) {
    let base = NonNull::from(&mut *storage).cast::<u8>();
    let position: usize = kani::any_where(|&position| position < storage.len());
    let (scratch, _) = any_scratch::<N>(storage, None);
    // SAFETY: the position is inside the buffer, and Kani gives every byte a value
    let read = || unsafe { base.add(position).read() };
    let old = if claim == Claim::Zeros { 0 } else { read() };
    let (empty, layout) = (any_layout(), any_layout());
    let result = if kani::any() {
        (&*scratch).allocate_zeroed(layout)
    } else {
        kani::assume(empty.size() == 0);
        // SAFETY: an empty block has no bytes, and any aligned address stands for it
        unsafe { (&*scratch).grow_zeroed(empty.dangling_ptr(), empty, layout) }
    };
    let Ok(block) = result else {
        assert!(claim != Claim::Outside || read() == old);
        return;
    };
    let start = block
        .cast::<u8>()
        .addr()
        .get()
        .wrapping_sub(base.addr().get());
    let inside = block.len() > 0 && position >= start && position - start < block.len();
    match claim {
        Claim::Outside => assert!(inside || read() == old),
        Claim::Zeros => assert!(!inside || read() == 0),
        _ => {
            kani::cover!(inside && old != 0);
            kani::cover!(!inside && block.len() > 0);
        }
    }
}

fn resize<const N: usize, const CASE: u8>(claim: Claim, storage: Storage) {
    let base = NonNull::from(&mut *storage).cast::<u8>();
    let address = base.addr().get();
    let capacity = storage.len();
    let position: usize = kani::any_where(|&position| position < capacity);
    let index: usize = kani::any();
    let (scratch, before) = any_scratch::<N>(storage, None);
    let (old, layout) = (any_layout(), any_layout());
    let start: usize = kani::any();
    kani::assume(old.size() > 0 && old.size() <= before.end && layout.size() > 0);
    kani::assume(start <= before.end - old.size() && before.padding <= start);
    kani::assume(before.live > 0);
    kani::assume((address + start) & (old.align() - 1) == 0);
    let stays = (address + start) & (layout.align() - 1) == 0
        && (start + old.size() == before.end || layout.size() <= old.size());
    let zero = matches!(CASE, ZERO | MOVE_ZERO);
    kani::assume(stays == matches!(CASE, KEEP | ZERO));
    kani::assume(!zero || layout.size() >= old.size());
    kani::assume(index < layout.size().max(old.size()));

    // SAFETY: the position is inside the buffer, and Kani gives every byte a value
    let read = |position| unsafe { base.add(position).read() };
    // memory with fewer reads is much easier to prove
    let watch = matches!(claim, Claim::Outside | Claim::Silent);
    let foreign = if watch { read(position) } else { 0 };
    let common = index < old.size();
    let kept = if claim == Claim::Prefix && common {
        read(start + index)
    } else {
        0
    };
    // SAFETY: the block is live and has the old layout, and the new size is on the right side of it
    let result = unsafe {
        let ptr = base.add(start);
        if zero {
            (&*scratch).grow_zeroed(ptr, old, layout)
        } else if layout.size() >= old.size() {
            (&*scratch).grow(ptr, old, layout)
        } else {
            (&*scratch).shrink(ptr, old, layout)
        }
    };
    let moves = matches!(CASE, MOVE | MOVE_ZERO);
    let Ok(block) = result else {
        match claim {
            Claim::Outside | Claim::Silent => assert!(read(position) == foreign),
            Claim::Copied => assert!(COPIES.count() == 0),
            Claim::Filled => assert!(FILLS.count() == 0),
            Claim::Reached => kani::cover!(true),
            _ => {}
        }
        return;
    };
    let new = block.cast::<u8>().addr().get() - address;
    let inside = position >= new && position - new < layout.size();
    if matches!(claim, Claim::Prefix | Claim::Zeros) {
        // any byte of the new block
        kani::assume(index < layout.size() && position == new + index);
    }
    match claim {
        Claim::Outside => assert!(inside || read(position) == foreign),
        Claim::Prefix if common => assert!(read(position) == kept),
        Claim::Zeros if !common => assert!(read(position) == 0),
        Claim::Copied if moves => {
            let len = old.size().min(layout.size());
            assert!(COPIES.count() == 1 && COPIES.len() == len);
            assert!(COPIES.from() == address + start && COPIES.to() == address + new);
            // the contract of the copy
            assert!(start + old.size() <= new && new + len <= capacity);
        }
        Claim::Copied => assert!(COPIES.count() == 0 && new == start),
        Claim::Filled if zero && layout.size() > old.size() => {
            assert!(FILLS.count() == 1 && FILLS.value() == 0);
            assert!(FILLS.to() == address + new + old.size());
            assert!(FILLS.len() == layout.size() - old.size());
            assert!(new + layout.size() <= capacity);
        }
        Claim::Filled => assert!(FILLS.count() == 0),
        Claim::Silent => assert!(read(position) == foreign),
        Claim::Reached => {
            kani::cover!(!inside && position < before.end);
            kani::cover!(!common || !zero);
        }
        _ => {}
    }
}
