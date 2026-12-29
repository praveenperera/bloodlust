//! Direct calls to the adapter with real layouts, independent of what the optimizer removes

use std::{
    alloc::{GlobalAlloc, Layout, System},
    ptr,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

use bloodlust::{Counting, Excess, IncompleteReason, Limits, Run, check, prepare_counting};

/// Counts how often each inner method is called
#[derive(Default)]
struct Recorder {
    alloc: AtomicUsize,
    alloc_zeroed: AtomicUsize,
    realloc: AtomicUsize,
    dealloc: AtomicUsize,
}

impl Recorder {
    fn calls(&self) -> [usize; 4] {
        [
            &self.alloc,
            &self.alloc_zeroed,
            &self.realloc,
            &self.dealloc,
        ]
        .map(|calls| calls.load(Relaxed))
    }
}

// SAFETY: every method forwards its arguments and result unchanged to the system allocator
unsafe impl GlobalAlloc for &'static Recorder {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.alloc.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds the contract
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        self.alloc_zeroed.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds the contract
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        self.realloc.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds the contract
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.dealloc.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds the contract
        unsafe { System.dealloc(ptr, layout) }
    }
}

/// Leaves zeroed allocation and reallocation to the trait defaults, which call `alloc`
struct Minimal;

// SAFETY: both methods forward unchanged to the system allocator
unsafe impl GlobalAlloc for Minimal {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds the contract
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds the contract
        unsafe { System.dealloc(ptr, layout) }
    }
}

/// Fails every request
struct Refusing;

// SAFETY: null is always a valid answer, so no block exists that could be freed
unsafe impl GlobalAlloc for Refusing {
    unsafe fn alloc(&self, _layout: Layout) -> *mut u8 {
        ptr::null_mut()
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

/// Serves allocations but fails every reallocation
struct Fixed;

// SAFETY: forwards to the system allocator, and a refused reallocation leaves the block alone
unsafe impl GlobalAlloc for Fixed {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds the contract
        unsafe { System.alloc(layout) }
    }

    unsafe fn realloc(&self, _ptr: *mut u8, _layout: Layout, _new_size: usize) -> *mut u8 {
        ptr::null_mut()
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds the contract
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size, align).unwrap()
}

fn assert_aligned(block: *mut u8, align: usize) {
    assert!(!block.is_null());
    assert_eq!(block.addr() % align, 0);
}

/// Checks the bytes of a block and overwrites them
///
/// # Safety
///
/// `block` must be valid for reads and writes of `expected.len()` initialized bytes
unsafe fn assert_bytes(block: *mut u8, expected: &[u8]) {
    // SAFETY: guaranteed by the caller, and no other reference to the block exists
    let bytes = unsafe { std::slice::from_raw_parts_mut(block, expected.len()) };
    assert_eq!(bytes, expected);
    bytes.fill(0xAA);
}

/// Measures without a limit that could be reached and returns requests and bytes
fn measured(body: impl FnOnce()) -> (u64, u64) {
    prepare_counting().unwrap();

    match check(Limits::both(u64::MAX, u64::MAX), body).unwrap() {
        Run::Within { usage, .. } => (usage.requests(), usage.bytes()),
        other => panic!("expected complete totals, got {other:?}"),
    }
}

/// Requests 16 bytes and 8 zeroed bytes, then resizes the first block to 24 bytes
///
/// Checks contents and alignment on the way and frees both blocks
fn known_sequence<A: GlobalAlloc>(adapter: &Counting<A>) {
    let (first, resized, zeroed) = (layout(16, 8), layout(24, 8), layout(8, 8));

    // SAFETY: all sizes are nonzero, every block is used within its current layout and freed once
    unsafe {
        let block = adapter.alloc(first);
        assert_aligned(block, 8);
        block.write_bytes(0x5A, 16);

        let zeros = adapter.alloc_zeroed(zeroed);
        assert_aligned(zeros, 8);
        assert_bytes(zeros, &[0; 8]);

        let block = adapter.realloc(block, first, 24);
        assert_aligned(block, 8);
        assert_bytes(block, &[0x5A; 16]);

        adapter.dealloc(block, resized);
        adapter.dealloc(zeros, zeroed);
    }
}

#[test]
fn known_sequence_is_judged_against_each_limit() {
    static CALLS: Recorder = Recorder {
        alloc: AtomicUsize::new(0),
        alloc_zeroed: AtomicUsize::new(0),
        realloc: AtomicUsize::new(0),
        dealloc: AtomicUsize::new(0),
    };
    let adapter = Counting::new(&CALLS);
    prepare_counting().unwrap();

    for (requests, bytes, expected) in [
        (3, 48, None),
        (2, 48, Some(Excess::Requests)),
        (3, 47, Some(Excess::Bytes)),
        (2, 47, Some(Excess::Both)),
    ] {
        let run = check(Limits::both(requests, bytes), || known_sequence(&adapter)).unwrap();

        let (usage, excess) = match run {
            Run::Within { usage, .. } => (usage, None),
            Run::Exceeded { usage, excess, .. } => (usage, Some(excess)),
            Run::Incomplete { reason, .. } => panic!("lost the totals: {reason}"),
        };
        assert_eq!((usage.requests(), usage.bytes()), (3, 48));
        assert_eq!(excess, expected, "limits ({requests}, {bytes})");
    }

    // each request reached its own inner method exactly once per run
    assert_eq!(CALLS.calls(), [4, 4, 4, 8]);
}

#[test]
fn freeing_neither_charges_nor_refunds() {
    let adapter = Counting::new(System);
    let block_layout = layout(32, 8);
    prepare_counting().unwrap();

    // SAFETY: the size is nonzero
    let block = unsafe { adapter.alloc(block_layout) };
    assert_aligned(block, 8);
    let freed = measured(|| {
        // SAFETY: the block came from this adapter with this layout and is freed once
        unsafe { adapter.dealloc(block, block_layout) }
    });
    assert_eq!(freed, (0, 0));

    let paired = measured(|| {
        // SAFETY: the size is nonzero, and the block is freed once with its layout
        unsafe {
            let block = adapter.alloc(block_layout);
            assert_aligned(block, 8);
            adapter.dealloc(block, block_layout);
        }
    });
    assert_eq!(paired, (1, 32));
}

#[test]
fn shrinking_charges_the_whole_new_size_and_keeps_the_prefix() {
    let adapter = Counting::new(System);
    let large = layout(64, 8);

    let totals = measured(|| {
        // SAFETY: sizes are nonzero, writes and reads stay inside the block, one free
        unsafe {
            let block = adapter.alloc(large);
            assert_aligned(block, 8);
            block.write_bytes(0x33, 64);

            let block = adapter.realloc(block, large, 8);
            assert_aligned(block, 8);
            assert_bytes(block, &[0x33; 8]);
            adapter.dealloc(block, layout(8, 8));
        }
    });

    assert_eq!(totals, (2, 72));
}

#[test]
fn large_alignments_reach_the_inner_allocator() {
    let adapter = Counting::new(System);

    for align in [1, 16, 64, 4096] {
        let block_layout = layout(24, align);
        let grown = layout(48, align);
        let totals = measured(|| {
            // SAFETY: sizes are nonzero, reads stay inside initialized bytes, each block freed once
            unsafe {
                let block = adapter.alloc(block_layout);
                assert_aligned(block, align);
                block.write_bytes(7, 24);
                let block = adapter.realloc(block, block_layout, 48);
                assert_aligned(block, align);
                assert_bytes(block, &[7; 24]);
                adapter.dealloc(block, grown);

                let zeros = adapter.alloc_zeroed(block_layout);
                assert_aligned(zeros, align);
                assert_bytes(zeros, &[0; 24]);
                adapter.dealloc(zeros, block_layout);
            }
        });

        assert_eq!(totals, (3, 24 + 48 + 24), "alignment {align}");
    }
}

#[test]
fn default_inner_methods_are_not_counted_twice() {
    let adapter = Counting::new(Minimal);

    assert_eq!(measured(|| known_sequence(&adapter)), (3, 48));
}

#[test]
fn failed_requests_count_and_stay_failures() {
    let adapter = Counting::new(Refusing);

    let totals = measured(|| {
        // SAFETY: sizes are nonzero, and null answers leave nothing to free
        unsafe {
            assert!(adapter.alloc(layout(16, 8)).is_null());
            assert!(adapter.alloc_zeroed(layout(8, 8)).is_null());
        }
    });

    assert_eq!(totals, (2, 24));
}

#[test]
fn a_failed_reallocation_counts_and_keeps_the_block() {
    let adapter = Counting::new(Fixed);
    let block_layout = layout(16, 8);

    let totals = measured(|| {
        // SAFETY: a failed reallocation leaves the block valid with its old layout, freed once
        unsafe {
            let block = adapter.alloc(block_layout);
            assert_aligned(block, 8);
            block.write_bytes(9, 16);

            assert!(adapter.realloc(block, block_layout, 24).is_null());
            assert_bytes(block, &[9; 16]);
            adapter.dealloc(block, block_layout);
        }
    });

    assert_eq!(totals, (2, 40));
}

#[cfg(target_pointer_width = "64")]
#[test]
fn byte_totals_reach_the_maximum_and_then_become_incomplete() {
    // refused requests of the largest valid size reach the counter limit without any storage
    let adapter = Counting::new(Refusing);
    let largest = layout(isize::MAX as usize, 1);
    let request = |layout| {
        // SAFETY: the size is nonzero, and the answer is always null
        assert!(unsafe { adapter.alloc(layout) }.is_null());
    };
    let to_the_maximum = || {
        request(largest);
        request(largest);
        request(layout(1, 1));
    };
    prepare_counting().unwrap();

    let full = check(Limits::bytes(u64::MAX), to_the_maximum).unwrap();
    assert!(matches!(full, Run::Within { usage, .. } if usage.bytes() == u64::MAX));

    let over = check(Limits::bytes(u64::MAX), || {
        to_the_maximum();
        request(layout(1, 1));
        "kept"
    });
    assert_eq!(
        over,
        Ok(Run::Incomplete {
            value: "kept",
            reason: IncompleteReason::CounterOverflow,
        })
    );

    // the loss ends with its window
    assert_eq!(measured(|| request(layout(1, 1))), (1, 1));
}
