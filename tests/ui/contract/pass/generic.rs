//! Contracts keep receiver types, bounds, associated types and const evaluation

use std::alloc::System;

use bloodlust::{Counting, contract, prepare_counting};

#[global_allocator]
static ALLOCATOR: Counting<System> = Counting::new(System);

trait Read {
    type Value;
    fn read(&self) -> Self::Value;
}

struct Source<T>(T);

impl<T: Copy> Read for Source<T> {
    type Value = T;

    #[contract(effects(), no_alloc(runtime))]
    fn read(&self) -> Self::Value {
        self.0
    }
}

impl<T> Source<T> {
    #[contract(effects(), no_alloc)]
    const fn new(value: T) -> Self {
        Self(value)
    }

    #[contract(effects(), budget(bytes = 16, runtime))]
    fn repeat<const N: usize>(&self) -> [T; N]
    where
        T: Copy,
    {
        [self.0; N]
    }
}

#[contract(effects(), no_alloc(runtime))]
fn apply<T>(source: &impl Read<Value = T>, f: impl FnOnce(T) -> T) -> T {
    f(source.read())
}

fn main() {
    const SOURCE: Source<u8> = Source::new(3);
    prepare_counting().unwrap();
    assert_eq!(SOURCE.repeat::<2>(), [3, 3]);
    assert_eq!(apply(&SOURCE, |x| x + 1), 4);
}
