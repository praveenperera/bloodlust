//! Checked service declarations, allocation budgets and scoped resource consumption
//!
//! - [`contract`] declares which host services a function may use and what it may allocate
//! - [`check`] measures the global allocation requests of one call on the current thread
//! - [`linear`] requires a scoped resource to be finished or aborted before a normal return
//! - [`Scratch`] lends fixed storage to standard vectors and boxes
//!
//! Stable Rust checks contract syntax, runtime budgets and the scoped resource types. Service
//! declarations are only checked by the separate `cargo bloodlust` command

// the pinned compilers of Miri and Kani predate stabilization of the scratch allocator API
#![cfg_attr(any(miri, kani), feature(allocator_api))]

pub mod linear;
mod meter;
mod scratch;

pub use crate::scratch::{CollectResult, Rejected, Scratch, ScratchFull, ScratchVecExt};

pub use bloodlust_macros::contract;

pub use crate::meter::{
    Counting, Excess, IncompleteReason, Limits, Run, SetupError, Usage, check, prepare_thread,
};

/// Entry points for the expansion of [`contract`], exempt from any stability promise
#[doc(hidden)]
pub mod __private {
    pub use crate::meter::{BudgetGuard, enter_budget};
}
