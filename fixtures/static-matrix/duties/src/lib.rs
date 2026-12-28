//! Every way to lose a value that must be finished, and programs that finish it
//!
//! The module says what has to be found in each of its functions, see
//! `checker/tests/e2e_matrix/duties.rs`
// the mistakes are the point, and most of them would not survive a lint
#![allow(
    unused,
    improper_ctypes,
    improper_ctypes_definitions,
    private_interfaces,
    static_mut_refs,
    clippy::all
)]

/// Defines a sink that loses every value
macro_rules! discard {
    ($name:ident) => {
        #[derive(Clone, Copy, Default)]
        struct $name;
        impl<T> matrix_helper::Takes<T> for $name {
            fn take(&self, value: T) {}
        }
    };
}

/// Defines a sink that ends the values of this crate and of the helper
macro_rules! finish {
    ($name:ident) => {
        #[derive(Clone, Copy, Default)]
        struct $name;
        impl Takes<Up> for $name {
            fn take(&self, value: Up) {
                value.abort()
            }
        }
        impl Takes<matrix_helper::Token> for $name {
            fn take(&self, value: matrix_helper::Token) {
                value.end()
            }
        }
    };
}

pub mod dropped;
pub mod escaped;
pub mod everyday;
pub mod kept;
pub mod open;
pub mod refused;
pub mod unsure;

use bl::linear::{Duty, Queue, Unfinished, drain, try_drain};
use matrix_helper::{Run, Takes};
use std::{
    any::Any,
    cell::{Cell, OnceCell, RefCell},
    collections::*,
    marker::PhantomData,
    mem::{self, ManuallyDrop, MaybeUninit},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    ptr,
    rc::Rc,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
};

pub struct Up {
    rows: Vec<u8>,
    duty: Duty,
}

impl Up {
    pub fn abort(self) {
        self.duty.fulfil()
    }
    fn send(&mut self) -> Result<(), u8> {
        if self.rows.is_empty() { Err(1) } else { Ok(()) }
    }
    fn finish(self) -> Result<u8, u8> {
        self.duty.fulfil();
        Ok(1)
    }
}

pub fn up() -> Up {
    Up {
        rows: Vec::new(),
        duty: Duty::new(),
    }
}

fn cond() -> bool {
    std::env::args().count() > 3
}

trait Sink {
    fn take(&self, u: Up);
}

struct Good;

impl Sink for Good {
    fn take(&self, u: Up) {
        u.abort()
    }
}

finish!(End);

/// Hides in its name what it takes
trait Takes2: Takes<Up> {}

/// Creates the value itself, and only the caller knows who receives it
fn make_for<S: Takes<Up>>(sink: &S) {
    sink.take(up())
}

fn make_for_own<S: Takes<Up>>(sink: S) {
    make_for(&sink)
}

struct Job<S>(S);

impl<S: Takes<Up>> Run for Job<S> {
    fn run(&self) {
        make_for(&self.0)
    }
}

/// Creates its value at the very end
struct Last<S: Takes<Up>>(S);

impl<S: Takes<Up>> Drop for Last<S> {
    fn drop(&mut self) {
        make_for(&self.0)
    }
}

const fn made() -> Up {
    Up {
        rows: Vec::new(),
        duty: Duty::new(),
    }
}
