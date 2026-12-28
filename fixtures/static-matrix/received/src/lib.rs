//! A crate that never names a value that must be finished
//!
//! Its dependency creates them and hands them to the code of this crate. The module says what has to
//! be found, see `checker/tests/e2e_matrix/duties.rs`
// the mistakes are the point, and most of them would not survive a lint
#![allow(unused, clippy::all)]

pub mod dropped;
pub mod kept;

use matrix_helper::{Takes, TakesAny};
