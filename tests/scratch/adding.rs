//! Adds several values while iterators and clones panic or use the same buffer

use std::{
    cell::Cell,
    iter,
    mem::MaybeUninit,
    panic::{AssertUnwindSafe, catch_unwind},
};

use bloodlust::{Rejected, Scratch, ScratchFull, ScratchVecExt};

/// Counts its live copies, and stops the program at one of its clones
#[derive(Debug)]
struct Tracked<'a> {
    id: u8,
    live: &'a Cell<usize>,
    clones_left: &'a Cell<usize>,
}

impl<'a> Tracked<'a> {
    fn new(id: u8, live: &'a Cell<usize>, clones_left: &'a Cell<usize>) -> Self {
        live.set(live.get() + 1);
        Self {
            id,
            live,
            clones_left,
        }
    }
}

impl Clone for Tracked<'_> {
    fn clone(&self) -> Self {
        let left = self.clones_left.get();
        assert_ne!(left, 0, "stop the clone");
        self.clones_left.set(left - 1);
        Self::new(self.id, self.live, self.clones_left)
    }
}

impl Drop for Tracked<'_> {
    fn drop(&mut self) {
        self.live.set(self.live.get() - 1);
    }
}

fn ids(list: &[Tracked<'_>]) -> Vec<u8> {
    list.iter().map(|value| value.id).collect()
}

#[test]
fn a_panic_in_the_iterator_keeps_the_values_before_it() {
    let (live, clones) = (Cell::new(0), Cell::new(0));
    let mut storage = [MaybeUninit::uninit(); 512];
    let root = Scratch::new(&mut storage);
    let scope = root.scope().unwrap();
    // with room for all values at once, for none of them, and with a wrong count
    for hint in [4, 0, 1000] {
        let mut list = Vec::new_in(&scope);
        list.try_push(Tracked::new(0, &live, &clones)).unwrap();
        let mut next = 0;
        let source = iter::from_fn(|| {
            next += 1;
            assert_ne!(next, 4, "stop the iterator");
            Some(Tracked::new(next, &live, &clones))
        });
        let source = Hinted(source, hint);
        let panic = catch_unwind(AssertUnwindSafe(|| list.try_extend(source).is_ok()));
        assert_eq!(
            panic.unwrap_err().downcast_ref::<String>().unwrap(),
            "assertion `left != right` failed: stop the iterator\n  left: 4\n right: 4"
        );
        assert_eq!((ids(&list), live.get()), (vec![0, 1, 2, 3], 4));
        list.try_push(Tracked::new(9, &live, &clones)).unwrap();
        assert_eq!(ids(&list), [0, 1, 2, 3, 9]);
        drop(list);
        assert_eq!((live.get(), scope.used(), root.used()), (0, 0, 0));
    }
}

/// An iterator with a lower bound that can be wrong
struct Hinted<I>(I, usize);

impl<I: Iterator> Iterator for Hinted<I> {
    type Item = I::Item;

    fn next(&mut self) -> Option<I::Item> {
        self.0.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.1, None)
    }
}

#[test]
fn an_iterator_can_use_the_same_buffer_between_two_values() {
    let mut storage = [MaybeUninit::uninit(); 64];
    let scratch = Scratch::new(&mut storage);
    for hint in [0, 3, 5] {
        let mut boxes = Vec::new();
        let mut list = scratch.try_collect([100_u8]).unwrap();
        let source = (1..=5_u8).inspect(|value| {
            boxes.push(scratch.try_box([*value; 3]).unwrap());
        });
        assert!(list.try_extend(Hinted(source, hint)).is_ok());
        assert_eq!(list, [100, 1, 2, 3, 4, 5]);
        assert!(
            boxes
                .iter()
                .map(|block| **block)
                .eq((1..=5).map(|v| [v; 3]))
        );
    }
    assert_eq!(scratch.used(), 0);
}

#[test]
fn an_iterator_is_not_asked_again_after_its_end() {
    let mut storage = [MaybeUninit::uninit(); 8];
    let scratch = Scratch::new(&mut storage);
    // the second end would be followed by more values
    for (hint, values) in [(0, 2), (2, 2), (6, 2)] {
        let mut calls = 0;
        let source = iter::from_fn(|| {
            calls += 1;
            (calls != values + 1).then_some(calls)
        });
        let list = scratch
            .try_collect(Hinted(source, hint))
            .unwrap_or_else(|_| panic!("two bytes must fit"));
        assert_eq!(list, [1_u8, 2]);
        assert_eq!(calls, values + 1);
    }
}

#[test]
fn a_list_grows_up_to_a_nested_scope_and_continues_after_it() {
    let mut storage = [MaybeUninit::uninit(); 12];
    let root = Scratch::new(&mut storage);
    let mut outer = root.try_collect([1_u8, 2]).unwrap();
    let child = root.scope_with_limit(7).unwrap();
    let mut inner = child.try_collect([10_u8]).unwrap();
    inner.try_extend_from_slice(&[11, 12, 13]).unwrap();
    assert_eq!((child.used(), child.peak(), root.used()), (4, 4, 6));

    let Rejected {
        value, mut rest, ..
    } = outer.try_extend(3..=9).unwrap_err();
    assert_eq!((value, rest.next()), (6, Some(7)));
    assert_eq!(outer, [1, 2, 3, 4, 5]);
    assert_eq!(outer.try_extend_from_slice(&[6]), Err(ScratchFull));
    assert_eq!((root.remaining(), root.used(), root.peak()), (0, 9, 9));
    // the full outer list does not stop the inner one
    inner.try_extend(14..=16).unwrap();
    assert_eq!(inner.try_push(17).unwrap_err().value, 17);
    assert_eq!(inner, [10, 11, 12, 13, 14, 15, 16]);
    assert_eq!((child.remaining(), root.used(), root.peak()), (0, 12, 12));

    drop(inner);
    drop(child);
    outer
        .try_extend_from_slice(&[6, 7, 8, 9, 10, 11, 12])
        .unwrap();
    assert!(outer.iter().copied().eq(1..=12));
    assert_eq!((root.used(), root.peak()), (12, 12));
}

#[test]
fn a_slice_goes_in_completely_or_not_at_all() {
    let mut storage = [MaybeUninit::uninit(); 6];
    let scratch = Scratch::new(&mut storage);
    let mut list = Vec::new_in(&scratch);
    list.try_extend_from_slice(&[]).unwrap();
    assert_eq!((list.capacity(), scratch.used()), (0, 0));
    assert_eq!(list.try_extend_from_slice(&[0_u8; 7]), Err(ScratchFull));
    list.try_extend_from_slice(&[1, 2]).unwrap();
    let address = list.as_ptr();
    assert_eq!(list.try_extend_from_slice(&[0; 5]), Err(ScratchFull));
    assert_eq!((&*list, list.capacity()), (&[1, 2][..], 2));
    assert_eq!((scratch.used(), scratch.peak()), (2, 2));
    list.try_extend_from_slice(&[3, 4, 5, 6]).unwrap();
    assert_eq!((&*list, list.capacity()), (&[1, 2, 3, 4, 5, 6][..], 6));
    assert_eq!((list.as_ptr(), scratch.peak()), (address, 6));

    let mut units = Vec::new_in(&scratch);
    units.try_extend_from_slice(&[(); 3]).unwrap();
    // SAFETY: a zero-sized value needs no storage, and the capacity is usize::MAX
    unsafe { units.set_len(usize::MAX - 1) };
    assert_eq!(units.try_extend_from_slice(&[(); 2]), Err(ScratchFull));
    assert_eq!(units.len(), usize::MAX - 1);
}

#[test]
fn a_panic_in_a_clone_keeps_only_the_old_values() {
    let (live, clones) = (Cell::new(0), Cell::new(0));
    let mut storage = [MaybeUninit::uninit(); 512];
    let root = Scratch::new(&mut storage);
    let scope = root.scope().unwrap();
    let values: Vec<_> = (1..=3).map(|id| Tracked::new(id, &live, &clones)).collect();
    // the list is the last block, and then another one is behind it
    for neighbor in [false, true] {
        let mut list = Vec::new_in(&scope);
        list.try_push(Tracked::new(0, &live, &clones)).unwrap();
        let other = neighbor.then(|| scope.try_box(7_u8).unwrap());
        clones.set(2);
        let panic = catch_unwind(AssertUnwindSafe(|| list.try_extend_from_slice(&values)));
        assert!(panic.is_err());
        assert_eq!((clones.get(), live.get()), (0, 4));
        assert_eq!((ids(&list), list.capacity()), (vec![0], 4));

        // the space that was reserved is used now
        let used = scope.used();
        clones.set(3);
        list.try_extend_from_slice(&values).unwrap();
        assert_eq!((ids(&list), scope.used()), (vec![0, 1, 2, 3], used));
        drop((list, other));
        assert_eq!((live.get(), root.used()), (3, 0));
    }
}

#[test]
fn a_list_from_a_box_can_grow_where_it_is() {
    let mut storage = [MaybeUninit::uninit(); 8];
    let scratch = Scratch::new(&mut storage);
    let boxed = scratch
        .try_collect([1_u8, 2, 3])
        .unwrap()
        .into_boxed_slice();
    let address = boxed.as_ptr();
    let mut list = boxed.into_vec();
    list.try_push(4).unwrap();
    list.try_extend_from_slice(&[5, 6]).unwrap();
    list.try_extend(7..=8).unwrap();
    assert!(list.iter().copied().eq(1..=8));
    assert_eq!(list.as_ptr(), address);
    assert_eq!(list.try_push(9).unwrap_err().value, 9);
}

#[test]
fn a_list_with_free_slots_moves_with_its_values_only() {
    let (live, clones) = (Cell::new(0), Cell::new(3));
    let mut storage = [MaybeUninit::uninit(); 1024];
    let scratch = Scratch::new(&mut storage);
    let size = size_of::<Tracked<'_>>();
    let mut list = Vec::with_capacity_in(4, &scratch);
    for id in 1..=3 {
        list.try_push(Tracked::new(id, &live, &clones)).unwrap();
    }
    let behind = scratch.try_box(7_u64).unwrap();
    let before = scratch.used();

    let more = [4, 5, 6].map(|id| Tracked::new(id, &live, &clones));
    list.try_extend_from_slice(&more).unwrap();
    // doubled at the cursor, and the old place stays behind as a hole
    assert_eq!((ids(&list), list.capacity()), (vec![1, 2, 3, 4, 5, 6], 8));
    assert_eq!(
        (scratch.used(), scratch.peak()),
        (before + 8 * size, before + 8 * size)
    );
    assert_eq!((*behind, live.get()), (7, 9));
    drop((list, more));
    assert_eq!(live.get(), 0);
}
