//! Space use when several collections share one cursor

use std::mem::MaybeUninit;

use bloodlust::{Scratch, ScratchVecExt};

#[repr(align(8))]
struct Buffer<const N: usize>([MaybeUninit<u8>; N]);

#[test]
fn alternating_vectors_fit_4096_pairs_in_64_kib() {
    let mut buffer = Buffer([MaybeUninit::uninit(); 65_536]);
    let scratch = Scratch::new(&mut buffer.0);
    let mut left = Vec::new_in(&scratch);
    let mut right = Vec::new_in(&scratch);
    for i in 0..4096_u32 {
        left.try_push(i).unwrap();
        right.try_extend([i + 1]).unwrap();
    }
    assert!(left.into_iter().eq(0..4096));
    assert!(right.into_iter().eq(1..=4096));
}

#[test]
fn a_known_box_count_reserves_the_vector_before_the_first_box() {
    let mut buffer = Buffer([MaybeUninit::uninit(); 4096]);
    let scratch = Scratch::new(&mut buffer.0);
    let boxes = (0..170_u64).map(|i| scratch.try_box(i).unwrap());
    let result = scratch
        .try_collect(boxes)
        .unwrap_or_else(|_| panic!("170 boxes must fit"));
    assert_eq!(result.len(), 170);
    assert!(result.iter().map(|item| **item).eq(0..170));
}

#[test]
fn boxes_with_no_lower_bound_still_grow_in_batches() {
    let mut buffer = Buffer([MaybeUninit::uninit(); 4096]);
    let scratch = Scratch::new(&mut buffer.0);
    let boxes = (0..65_u64).map_while(|i| scratch.try_box(i).ok());
    assert_eq!(boxes.size_hint().0, 0);
    let result = scratch
        .try_collect(boxes)
        .unwrap_or_else(|_| panic!("65 boxes must fit"));
    assert!(result.iter().map(|item| **item).eq(0..65));
}

#[test]
fn failed_doubling_retries_exactly_and_preserves_the_rejected_input() {
    let mut buffer = [MaybeUninit::uninit(); 8];
    let scratch = Scratch::new(&mut buffer);
    let mut values = scratch.try_collect([1_u8, 2, 3]).unwrap();
    let neighbor = scratch.try_box(42_u8).unwrap();
    let mut error = values.try_extend([4, 5, 6]).unwrap_err();
    assert_eq!(values, [1, 2, 3, 4]);
    assert_eq!(error.value, 5);
    assert_eq!(error.rest.next(), Some(6));
    assert_eq!(*neighbor, 42);
    assert_eq!(scratch.remaining(), 0);
}

#[test]
fn growing_in_place_never_reserves_extra_elements() {
    let mut bytes = [MaybeUninit::uninit(); 17];
    let scratch = Scratch::new(&mut bytes);
    let mut values = Vec::new_in(&scratch);
    for i in 0..17_u8 {
        values.try_push(i).unwrap();
        assert_eq!(scratch.used(), usize::from(i) + 1);
    }
    assert_eq!(values.try_push(17).unwrap_err().value, 17);
    assert!(values.into_iter().eq(0..17));
}
