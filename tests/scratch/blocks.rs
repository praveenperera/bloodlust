//! Checks the exact layouts and contents returned through the allocator trait

use std::{
    alloc::{AllocError, Allocator, Layout},
    mem::MaybeUninit,
};

use bloodlust::Scratch;

#[repr(align(64))]
struct Aligned([MaybeUninit<u8>; 128]);

fn layout(bytes: usize, alignment: usize) -> Layout {
    Layout::from_size_align(bytes, alignment).unwrap()
}

#[test]
fn exact_fit_from_a_misaligned_start_includes_padding() {
    let mut storage = Aligned([MaybeUninit::uninit(); 128]);
    let base = storage.0.as_ptr().addr();
    for align in [1, 2, 4, 8, 16, 32, 64] {
        let request = layout(5, align);
        let size = align - 1 + 5;
        let scratch = Scratch::new(&mut storage.0[1..=size]);
        let block = (&scratch).allocate(request).unwrap();
        assert_eq!(block.cast::<u8>().addr().get(), base + align);
        assert_eq!(block.len(), 5);
        assert_eq!((scratch.used(), scratch.remaining()), (size, 0));
        // SAFETY: the block is live with the original request
        unsafe { (&scratch).deallocate(block.cast(), request) };
        assert_eq!(scratch.remaining(), size);
        drop(scratch);

        let short = Scratch::new(&mut storage.0[1..size]);
        assert_eq!((&short).allocate(request), Err(AllocError));
        assert_eq!(short.peak(), 0);
    }
}

#[test]
fn newest_grows_shrinks_and_reuses_the_same_address() {
    let mut storage = Aligned([MaybeUninit::new(0xff); 128]);
    let scratch = Scratch::new(&mut storage.0[..16]);
    let anchor = scratch.try_box(17_u8).unwrap();
    let a = &scratch;
    let small = layout(3, 8);
    let large = layout(8, 8);
    let block = a.allocate_zeroed(small).unwrap().cast::<[u8; 3]>();
    // SAFETY: each success replaces the previous allocation with the stated
    // exact layout. Each typed read covers only written or zeroed bytes
    unsafe {
        assert_eq!(block.read(), [0; 3]);
        block.write([1, 2, 3]);
        let grown = a
            .grow_zeroed(block.cast(), small, large)
            .unwrap()
            .cast::<[u8; 8]>();
        assert_eq!(grown.addr(), block.addr());
        assert_eq!(grown.read(), [1, 2, 3, 0, 0, 0, 0, 0]);
        assert_eq!(scratch.remaining(), 0);
        assert_eq!(a.grow(grown.cast(), large, layout(9, 8)), Err(AllocError));
        assert_eq!(grown.read(), [1, 2, 3, 0, 0, 0, 0, 0]);
        let short = a
            .shrink(grown.cast(), large, small)
            .unwrap()
            .cast::<[u8; 3]>();
        assert_eq!(short.addr(), block.addr());
        assert_eq!(short.read(), [1, 2, 3]);
        assert_eq!(scratch.remaining(), 5);
        a.deallocate(short.cast(), small);
        assert_eq!(scratch.remaining(), 15);
        let reused = a.allocate(large).unwrap();
        assert_eq!(reused.cast::<u8>().addr(), block.addr());
        a.deallocate(reused.cast(), large);
    }
    assert_eq!((*anchor, scratch.used(), scratch.peak()), (17, 1, 16));
}

#[test]
fn moving_preserves_the_prefix_and_never_overwrites_a_neighbor() {
    let mut storage = Aligned([MaybeUninit::new(0xab); 128]);
    let scratch = Scratch::new(&mut storage.0[1..]);
    let a = &scratch;
    let old = layout(4, 1);
    let grown = layout(8, 1);
    let aligned = layout(3, 64);
    let first = a.allocate(old).unwrap().cast::<[u8; 4]>();
    let neighbor = Box::new_in([42_u8; 2], a);
    // SAFETY: the allocation starts with four initialized bytes. Growth
    // zeroes the suffix. Shrink preserves three bytes and changes alignment
    unsafe {
        first.write([5, 6, 7, 8]);
        let second = a
            .grow_zeroed(first.cast(), old, grown)
            .unwrap()
            .cast::<[u8; 8]>();
        assert_ne!(first.addr(), second.addr());
        assert_eq!(second.read(), [5, 6, 7, 8, 0, 0, 0, 0]);
        let third = a
            .shrink(second.cast(), grown, aligned)
            .unwrap()
            .cast::<[u8; 3]>();
        assert_ne!(second.addr(), third.addr());
        assert_eq!(third.addr().get() % 64, 0);
        assert_eq!(third.read(), [5, 6, 7]);
        a.deallocate(third.cast(), aligned);
    }
    assert_eq!(*neighbor, [42; 2]);
    drop(neighbor);
    assert_eq!(scratch.used(), 0);
}

#[test]
fn zero_layouts_can_grow_and_shrink_back_to_zero() {
    let mut bytes = [MaybeUninit::new(1); 4];
    let scratch = Scratch::new(&mut bytes);
    let a = &scratch;
    let zero = layout(0, 64);
    let four = layout(4, 1);
    let empty = a.allocate(zero).unwrap();
    assert_eq!(empty.cast::<u8>().addr().get() % 64, 0);
    assert_eq!(scratch.used(), 0);
    // SAFETY: both changes consume the live result of the previous call
    // and the only read is from a four-byte zeroed allocation
    unsafe {
        let block = a.grow_zeroed(empty.cast(), zero, four).unwrap();
        assert_eq!(block.cast::<[u8; 4]>().read(), [0; 4]);
        assert_eq!(scratch.used(), 4);
        let result = a.shrink(block.cast(), four, zero).unwrap();
        assert_eq!(result.len(), 0);
        assert_eq!(result.cast::<u8>().addr().get() % 64, 0);
        a.deallocate(result.cast(), zero);
    }
    assert_eq!((scratch.used(), scratch.peak()), (0, 4));
}

#[test]
fn failed_moves_preserve_both_blocks_and_shrinking_an_older_block_keeps_the_cursor() {
    let mut storage = Aligned([MaybeUninit::uninit(); 128]);
    let scratch = Scratch::new(&mut storage.0[1..9]);
    let a = &scratch;
    let old = layout(4, 1);
    let ptr = a.allocate(old).unwrap().cast::<[u8; 4]>();
    let neighbor = a.try_box([9_u8; 4]).unwrap();
    // SAFETY: failed moves leave the four initialized bytes live. The final
    // shrink consumes them and returns a block covering the first two bytes
    unsafe {
        ptr.write([1, 2, 3, 4]);
        assert_eq!(a.grow(ptr.cast(), old, layout(5, 1)), Err(AllocError));
        assert_eq!(a.shrink(ptr.cast(), old, layout(2, 64)), Err(AllocError));
        assert_eq!(ptr.read(), [1, 2, 3, 4]);
        let small = layout(2, 1);
        let short = a.shrink(ptr.cast(), old, small).unwrap();
        assert_eq!(short.cast::<u8>().addr(), ptr.addr());
        assert_eq!(short.cast::<[u8; 2]>().read(), [1, 2]);
        assert_eq!(scratch.remaining(), 0);
        a.deallocate(short.cast(), small);
    }
    assert_eq!(*neighbor, [9; 4]);
    drop(neighbor);
    assert_eq!((scratch.used(), scratch.peak()), (0, 8));
}
