//! Every way to lose a thread or a buffered writer, and programs that finish them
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
pub mod kept;
pub mod unsure;

use bl::linear::finish_writer;
use std::{
    any::Any,
    fs::File,
    io::{self, BufWriter, IntoInnerError, LineWriter, Write},
    mem,
    rc::Rc,
    sync::Mutex,
    thread::{self, JoinHandle},
};

pub struct Pool {
    threads: Vec<JoinHandle<()>>,
}

trait Takes<T> {
    fn take(&self, value: T);
}

/// Starts the thread itself, and only the caller knows who receives it
fn start_for<S: Takes<JoinHandle<()>>>(sink: &S) {
    sink.take(thread::spawn(|| {}))
}
