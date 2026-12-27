//! Records how the code copies and fills memory, instead of doing it
//!
//! A copy of symbolic length is hard for a solver, and what it does is known from the standard
//! library. So the proofs for buffers of any size require the exact ranges of every call. The
//! proofs `tiny_` run the real operations

// only the attribute that replaces a function names its replacement
#![allow(dead_code)]

use std::{
    num::NonZero,
    ptr::NonNull,
    sync::atomic::{AtomicU8, AtomicUsize, Ordering::Relaxed},
};

/// One kind of call: how often it happened, and the bytes of the last one
pub(super) struct Calls {
    count: AtomicUsize,
    from: AtomicUsize,
    to: AtomicUsize,
    len: AtomicUsize,
    value: AtomicU8,
}

pub(super) static COPIES: Calls = Calls::new();
pub(super) static FILLS: Calls = Calls::new();

impl Calls {
    const fn new() -> Self {
        Self {
            count: AtomicUsize::new(0),
            from: AtomicUsize::new(0),
            to: AtomicUsize::new(0),
            len: AtomicUsize::new(0),
            value: AtomicU8::new(0),
        }
    }

    fn record(&self, from: usize, to: usize, len: usize, value: u8) {
        self.count.store(self.count() + 1, Relaxed);
        self.from.store(from, Relaxed);
        self.to.store(to, Relaxed);
        self.len.store(len, Relaxed);
        self.value.store(value, Relaxed);
    }

    pub(super) fn count(&self) -> usize {
        self.count.load(Relaxed)
    }

    pub(super) fn from(&self) -> usize {
        self.from.load(Relaxed)
    }

    pub(super) fn to(&self) -> usize {
        self.to.load(Relaxed)
    }

    pub(super) fn len(&self) -> usize {
        self.len.load(Relaxed)
    }

    pub(super) fn value(&self) -> u8 {
        self.value.load(Relaxed)
    }
}

pub(super) unsafe fn record_copy<T>(from: *const T, to: *mut T, count: usize) {
    COPIES.record(from.addr(), to.addr(), count * size_of::<T>(), 0);
}

pub(super) unsafe fn record_fill<T>(to: *mut T, value: u8, count: usize) {
    FILLS.record(0, to.addr(), count * size_of::<T>(), value);
}

/// Moves a pointer that has only an address, and fails when that leaves the address space
pub(super) unsafe fn add_address<T>(start: NonNull<T>, count: usize) -> NonNull<T> {
    let address = start.addr().get() + count * size_of::<T>();
    NonNull::without_provenance(NonZero::new(address).unwrap())
}
