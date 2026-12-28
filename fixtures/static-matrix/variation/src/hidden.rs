//! Sources that only show behind helpers, callbacks, trait objects and destructors

use std::{fmt, iter, panic::catch_unwind, thread};

use bl::contract;
use matrix_engine::{Counter, Numbered, Source, bytes_of, is_same, voice_id};

use crate::memory::Padded;

/// Mixes with a dependency, whose float arithmetic shows
#[contract(effects(), deterministic)]
pub fn mix(out: &mut [f32], voice: &[f32]) {
    matrix_engine::mix(out, voice, 0.5);
}

/// Counts in a dependency
#[contract(effects(), deterministic)]
pub fn helper() -> u32 {
    voice_id()
}

/// Counts in a dependency without the clause
#[contract(effects())]
pub fn helper_without_promise() -> u32 {
    voice_id()
}

/// Compares addresses in a generic function of a dependency
#[contract(effects(), deterministic)]
pub fn helper_address(left: &[u32], right: &[u32]) -> bool {
    is_same(left, right)
}

/// Looks at bytes in a generic function of a dependency
#[contract(effects(), deterministic)]
pub fn helper_bytes(value: &u32) -> usize {
    // SAFETY: every byte of an integer has a value
    unsafe { bytes_of(value) }.len()
}

/// Looks at bytes without a value in a generic function of a dependency
#[contract(effects(), deterministic)]
pub fn helper_padding(value: &Padded) -> usize {
    // SAFETY: nobody reads the bytes
    unsafe { bytes_of(value) }.len()
}

/// Counts in a closure
#[contract(effects(), deterministic)]
pub fn closure(values: &[u32]) -> Vec<u32> {
    values.iter().map(|value| value ^ voice_id()).collect()
}

/// Repeats a pure closure
#[contract(effects(), deterministic)]
pub fn pure_closure(values: &[u32]) -> Vec<u32> {
    values.iter().map(|value| value ^ 1).collect()
}

/// Counts in the comparison of a sort
#[contract(effects(), deterministic)]
pub fn sort(values: &mut [u32]) {
    values.sort_by_key(|_| voice_id());
}

/// Counts in an endless iterator
#[contract(effects(), deterministic)]
pub fn iterator() -> Vec<u32> {
    iter::from_fn(|| Some(voice_id())).take(3).collect()
}

/// Counts in a destructor
#[contract(effects(), deterministic)]
pub fn destructor(values: Vec<Numbered>) {
    drop(values);
}

struct Title;

impl fmt::Display for Title {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "voice {}", voice_id())
    }
}

/// Counts in a callback of the formatter
#[contract(effects(), deterministic)]
pub fn display() -> String {
    Title.to_string()
}

/// Counts inside a function that catches panics
#[contract(effects(), deterministic)]
pub fn caught() -> thread::Result<u32> {
    catch_unwind(voice_id)
}

/// Calls a method of an unknown type
#[contract(effects(), deterministic)]
pub fn dynamic(source: &dyn Source) -> u32 {
    source.read()
}

/// Leaves the method of its parameter to the caller
#[contract(effects(), deterministic)]
pub fn generic<S: Source>(source: &S) -> u32 {
    source.read()
}

/// Supplies a source that counts
#[contract(effects(), deterministic)]
pub fn generic_with_counter() -> u32 {
    generic(&Counter)
}

struct Fixed(u32);

impl Source for Fixed {
    fn read(&self) -> u32 {
        self.0
    }
}

/// Supplies a source that always returns the same
#[contract(effects(), deterministic)]
pub fn generic_with_value(value: u32) -> u32 {
    generic(&Fixed(value))
}
