//! Exercises isolation between nested and simultaneous scopes

use std::{
    cell::Cell,
    mem::{self, MaybeUninit},
    panic::{AssertUnwindSafe, catch_unwind},
};

use bloodlust::{Scratch, ScratchFull, ScratchVecExt};

#[test]
fn nested_limits_and_peaks_track_actual_use() {
    let mut bytes = [MaybeUninit::uninit(); 16];
    let root = Scratch::new(&mut bytes);
    let mut outer = root.try_collect([1_u8; 4]).unwrap();
    assert!(root.scope_with_limit(13).is_err());
    assert!(root.scope_with_limit(usize::MAX).is_err());
    let mut child = root.scope_with_limit(8).unwrap();
    assert_eq!((root.used(), root.peak(), root.remaining()), (4, 4, 4));
    assert_eq!(child.capacity(), 8);
    outer.try_push(2).unwrap();
    let inner = child.try_box([outer[4]; 3]).unwrap();
    let leaf = child.scope().unwrap();
    assert_eq!(leaf.capacity(), 5);
    let mut work = leaf.try_collect([3_u8; 5]).unwrap();
    assert_eq!(work.try_push(4).unwrap_err().value, 4);
    assert_eq!(child.try_box(4_u8).unwrap_err().value, 4);
    assert_eq!((leaf.peak(), child.peak(), root.peak()), (5, 8, 13));
    assert_eq!(*inner, [2; 3]);
    assert_eq!(outer, [1, 1, 1, 1, 2]);
    drop(work);
    drop(leaf);
    assert_eq!((child.remaining(), root.used()), (5, 8));
    mem::forget(inner);
    child.reset();
    assert_eq!((child.remaining(), child.peak(), root.peak()), (8, 0, 13));
    assert_eq!((root.used(), root.remaining()), (5, 3));
    drop(child);
    assert_eq!((root.used(), root.remaining()), (5, 11));
}

#[test]
fn out_of_order_drop_releases_only_that_siblings_range() {
    let mut storage = [MaybeUninit::uninit(); 12];
    let root = Scratch::<2>::with_slots(&mut storage);
    let first = root.scope_with_limit(5).unwrap();
    let second = root.scope_with_limit(4).unwrap();
    assert!(root.scope_with_limit(1).is_err());
    let empty = root.scope_with_limit(0).unwrap();
    assert!(empty.try_box(5_u8).is_err());
    let kept = second.try_box([8_u8; 4]).unwrap();
    let old = first.try_box([9_u8; 5]).unwrap();
    let address = old.as_ptr().addr();
    mem::forget(old);
    drop(first);
    assert_eq!((root.used(), root.remaining()), (4, 3));
    let reused = root.scope().unwrap();
    assert_eq!(reused.capacity(), 5);
    let replacement = reused.try_box([3_u8; 5]).unwrap();
    assert_eq!(replacement.as_ptr().addr(), address);
    assert_eq!(*kept, [8; 4]);
    drop(kept);
    drop(second);
    let next = root.try_box([7_u8; 7]).unwrap();
    assert_eq!(*replacement, [3; 5]);
    assert_eq!((root.used(), root.peak()), (12, 12));
    drop(next);
    drop(replacement);
    drop(reused);
    assert_eq!((root.used(), root.remaining()), (0, 12));
}

#[test]
fn a_forgotten_child_cannot_be_overwritten_by_a_sibling() {
    let mut bytes = [MaybeUninit::uninit(); 8];
    let mut root = Scratch::new(&mut bytes);
    let lost = root.scope_with_limit(3).unwrap();
    mem::forget(lost.try_box([1_u8; 2]).unwrap());
    mem::forget(lost);
    let next = root.scope().unwrap();
    assert_eq!(next.capacity(), 5);
    assert_eq!(*next.try_box([2_u8; 5]).unwrap(), [2; 5]);
    drop(next);
    assert_eq!((root.used(), root.peak(), root.remaining()), (2, 7, 5));
    assert!(root.try_box([1_u8; 6]).is_err());
    root.reset();
    assert_eq!((root.used(), root.peak(), root.remaining()), (0, 0, 8));
}

#[derive(Debug)]
struct CountDrop<'a>(&'a Cell<usize>);

impl Drop for CountDrop<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

enum Exit {
    Normal,
    Early,
    Panic,
}

fn exercise(root: &Scratch<'_>, drops: &Cell<usize>, exit: Exit) -> Result<(), ScratchFull> {
    let child = root.scope()?;
    let mut list = Vec::new_in(&child);
    list.try_push(CountDrop(drops))?;
    list.try_push(CountDrop(drops))?;
    let leaf = child.scope()?;
    let _item = leaf.try_box(CountDrop(drops))?;
    match exit {
        Exit::Normal => Ok(()),
        Exit::Early => {
            leaf.try_box([0_u8; 128])?;
            Ok(())
        }
        Exit::Panic => panic!("stop the scope"),
    }
}

#[test]
fn owners_drop_and_scopes_return_on_all_exits() {
    let mut bytes = [MaybeUninit::uninit(); 128];
    let root = Scratch::new(&mut bytes);
    let outer = root.try_box(7_u8).unwrap();
    let drops = Cell::new(0);
    assert_eq!(exercise(&root, &drops, Exit::Normal), Ok(()));
    assert_eq!((drops.get(), root.remaining()), (3, 127));
    assert_eq!(exercise(&root, &drops, Exit::Early), Err(ScratchFull));
    assert_eq!((drops.get(), root.remaining()), (6, 127));
    let panic = catch_unwind(AssertUnwindSafe(|| exercise(&root, &drops, Exit::Panic)));
    assert_eq!(
        panic.unwrap_err().downcast_ref::<&str>(),
        Some(&"stop the scope")
    );
    assert_eq!((drops.get(), root.remaining(), *outer), (9, 127, 7));
}

#[test]
fn a_middle_gap_can_be_split_and_rejoined_while_both_neighbors_live() {
    let mut storage = [MaybeUninit::uninit(); 12];
    let root = Scratch::new(&mut storage);
    let high = root.scope_with_limit(2).unwrap();
    let middle = root.scope_with_limit(7).unwrap();
    let low = root.scope_with_limit(3).unwrap();
    let high_bytes = high.try_box([11_u8; 2]).unwrap();
    let low_bytes = low.try_box([22_u8; 3]).unwrap();
    drop(middle);

    let first = root.scope_with_limit(4).unwrap();
    let second = root.scope_with_limit(3).unwrap();
    let left = first.try_box([33_u8; 4]).unwrap();
    let right = second.try_box([44_u8; 3]).unwrap();
    assert_eq!((*left, *right), ([33; 4], [44; 3]));
    assert_eq!((root.used(), root.remaining()), (12, 0));
    drop(left);
    drop(first);
    assert!(root.scope_with_limit(5).is_err());
    drop(right);
    drop(second);

    let joined = root.scope().unwrap();
    assert_eq!(joined.capacity(), 7);
    let entire = joined.try_box([55_u8; 7]).unwrap();
    assert_eq!(
        (*high_bytes, *low_bytes, *entire),
        ([11; 2], [22; 3], [55; 7])
    );
}

#[test]
fn debug_shows_only_capacity_usage_and_peak() {
    #[derive(Debug)]
    struct Context<'a>(&'a Scratch<'a>);

    let mut bytes = [MaybeUninit::new(0xab); 8];
    let root = Scratch::new(&mut bytes);
    drop(root.try_box([42_u8; 3]).unwrap());
    let _live = root.try_box(17_u8).unwrap();
    let context = Context(&root);
    assert_eq!(context.0.used(), 1);
    assert_eq!(
        format!("{context:?}"),
        "Context(Scratch { capacity: 8, used: 1, peak: 3 })"
    );
    let _siblings = std::array::from_fn::<_, 4, _>(|_| root.scope_with_limit(1).unwrap());
    assert_eq!(root.scope().unwrap_err(), ScratchFull);
}
