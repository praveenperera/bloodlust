//! Runs the same allocator, collections and scope tests on stable and under Miri

#![cfg(all(feature = "budget", feature = "scratch"))]
#![cfg_attr(miri, feature(allocator_api))]

use std::{
    alloc::System,
    hint::black_box,
    mem::{self, MaybeUninit},
};

use bloodlust::{Counting, Limits, Run, Scratch, ScratchVecExt, check, prepare_counting};

#[path = "scratch/adding.rs"]
mod adding;
#[path = "scratch/blocks.rs"]
mod blocks;
#[path = "scratch/growth.rs"]
mod growth;
#[path = "scratch/model.rs"]
mod model;
#[path = "scratch/scopes.rs"]
mod scopes;

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

#[test]
fn exact_capacity_and_one_byte_short() {
    let mut storage = Box::new_uninit_slice(4);
    for size in [4, 3] {
        let scratch = Scratch::new(&mut storage[..size]);
        assert_eq!(scratch.capacity(), size);
        let result = scratch.try_collect([1_u8, 2, 3, 4]);
        if size == 4 {
            assert_eq!(result.unwrap(), [1, 2, 3, 4]);
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.prefix, [1, 2, 3]);
            assert_eq!(error.value, 4);
            assert_eq!(error.rest.len(), 0);
        }
        assert_eq!((scratch.peak(), scratch.used()), (size, 0));
    }
}

#[test]
fn every_fallible_operation_returns_ownership() {
    let mut bytes = [MaybeUninit::uninit(); 3];
    let scratch = Scratch::new(&mut bytes);
    let mut values = scratch.try_collect([1_u8]).unwrap();
    let mut error = values.try_extend([2, 3, 4, 5]).unwrap_err();
    assert_eq!(error.value, 4);
    assert_eq!(error.rest.next(), Some(5));
    assert_eq!(values.try_push(6).unwrap_err().value, 6);
    assert_eq!(values, [1, 2, 3]);
    let name = String::from("sensor");
    let ptr = name.as_ptr();
    let returned = scratch.try_box(name).unwrap_err().value;
    assert_eq!(returned.as_ptr(), ptr);
    assert_eq!(returned, "sensor");
    drop(values);

    let mut error = scratch.try_collect(10_u8..16).unwrap_err();
    assert_eq!(error.prefix, [10, 11, 12]);
    assert_eq!(error.value, 13);
    assert_eq!(error.rest.next(), Some(14));
    assert_eq!(error.rest.next(), Some(15));
}

#[test]
fn zero_sized_elements_and_size_overflow() {
    #[derive(Debug)]
    #[repr(align(64))]
    struct Aligned;

    let scratch = Scratch::new(&mut []);
    let boxed = scratch.try_box(Aligned).unwrap();
    let mut list = scratch.try_collect([Aligned, Aligned]).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!((&*boxed as *const Aligned).addr() % 64, 0);
    assert_eq!(list.as_ptr().addr() % 64, 0);
    // SAFETY: every zero-sized slot is initialized by the empty byte string,
    // and a ZST vector has capacity usize::MAX
    unsafe { list.set_len(usize::MAX) };
    assert!(list.try_push(Aligned).is_err());
    assert_eq!(list.len(), usize::MAX);
    list.clear();

    let mut numbers = Vec::<u64, _>::new_in(&scratch);
    assert!(numbers.try_reserve_exact(usize::MAX).is_err());
    assert_eq!(numbers.capacity(), 0);
    assert_eq!(scratch.peak(), 0);
}

#[test]
fn scratch_paths_issue_no_global_requests() {
    prepare_counting().unwrap();
    let mut bytes = [MaybeUninit::uninit(); 32];
    let run = check(Limits::NONE, || {
        let mut scratch = Scratch::new(black_box(&mut bytes));
        {
            let mut values = scratch.try_collect([1_u8, 2]).unwrap();
            let child = scratch.scope_with_limit(5).unwrap();
            let boxed = child.try_box([3_u8, 4]).unwrap();
            values.try_extend(*boxed).unwrap();
            let mut standard = Vec::with_capacity_in(2, &child);
            standard.push(black_box(6_u8));
            assert_eq!(standard, [6]);
            drop(standard);
            let more = Box::new_in([9_u8; 3], &child);
            assert_eq!(child.try_box(5_u8).unwrap_err().value, 5);
            assert_eq!(black_box(*more), [9; 3]);
            assert_eq!(black_box(values.into_boxed_slice()).as_ref(), &[1, 2, 3, 4]);
        }
        let peak = scratch.peak();
        scratch.reset();
        (peak, scratch.remaining())
    })
    .unwrap();
    let Run::Within { value, usage } = run else {
        panic!("{run:?}")
    };
    assert_eq!(value, (9, 32));
    assert_eq!((usage.requests(), usage.bytes()), (0, 0));
}

#[test]
fn leaked_values_keep_their_region_until_reset() {
    let mut storage = [MaybeUninit::uninit(); 4];
    let mut scratch = Scratch::new(&mut storage);
    let leaked = Box::leak(scratch.try_box(7_u8).unwrap());
    let slice = scratch.try_collect([8_u8, 9]).unwrap().leak();
    mem::forget(scratch.try_box(10_u8).unwrap());
    assert_eq!(scratch.remaining(), 0);
    assert_eq!((*leaked, &*slice), (7, &[8, 9][..]));
    scratch.reset();
    assert_eq!(*scratch.try_box([1_u8; 4]).unwrap(), [1; 4]);
}
