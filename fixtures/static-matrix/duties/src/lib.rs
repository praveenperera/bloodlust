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

pub mod dropped;
pub mod escaped;
pub mod everyday;
pub mod kept;
pub mod open;
pub mod refused;
pub mod unsure;

use bl::linear::{Duty, Queue, Unfinished, drain, try_drain};
use std::{
    any::Any,
    cell::{Cell, OnceCell, RefCell},
    collections::*,
    mem::{self, ManuallyDrop, MaybeUninit},
    panic::{AssertUnwindSafe, catch_unwind},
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

const fn made() -> Up {
    Up {
        rows: Vec::new(),
        duty: Duty::new(),
    }
}
