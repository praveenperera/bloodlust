//! Checked service declarations, allocation budgets and scoped resource consumption
//!
//! - [`contract`] declares which host services a function may use and what it may allocate
//! - [`check`] measures the global allocation requests of one call on the current thread
//! - [`linear`] requires a scoped resource to be finished or aborted before a normal return, and
//!   notices when a stored one is dropped instead
//! - [`Scratch`] lends fixed storage to standard vectors and boxes
//! - [`Steps`] limits work in units chosen by the caller
//!
//! Stable Rust checks contract syntax, runtime budgets and the scoped resource types. Service
//! declarations are only checked by the separate `cargo bloodlust` command
//!
//! # Features
//!
//! Everything is on by default
//!
//! | Feature | Gives you | Also builds |
//! |---|---|---|
//! | `contract` | The [`contract`] attribute with `effects(...)` and `no_alloc(static)` | `bloodlust-macros` and its dependencies, such as `syn` |
//! | `budget` | [`Counting`], [`prepare_thread`], [`check`], [`Limits`], and run-time guards | nothing |
//! | `linear` | The [`linear`] module | nothing |
//! | `scratch` | [`Scratch`] and [`ScratchVecExt`] | nothing |
//! | `steps` | [`Steps`] and [`StepsExhausted`] | nothing |
//!
//! To pick single features, turn the default off
//!
//! ```toml
//! [dependencies]
//! bloodlust = { version = "0.2", default-features = false, features = ["contract", "budget"] }
//! ```
//!
//! No feature turns another one on. `no_alloc` and heap limits in a contract need both `contract`
//! and `budget`. Without `budget` they are a compile error that names the missing feature.
//! Use `no_alloc(static)` for the same heap check in `cargo bloodlust check` with no run-time
//! guard. It only needs `contract`, with no allocator or thread setup
//!
//! A feature only adds to the library. When several crates of a build use different features, Cargo
//! can build the library once with all of them, and every crate still works

// the pinned compilers of Miri and Kani predate stabilization of the scratch allocator API
#![cfg_attr(all(any(miri, kani), feature = "scratch"), feature(allocator_api))]
// docs.rs builds with nightly and shows which feature each item needs
#![cfg_attr(docsrs, feature(doc_cfg))]
// the links above have no target when their feature is off
#![cfg_attr(
    not(all(
        feature = "contract",
        feature = "budget",
        feature = "linear",
        feature = "scratch",
        feature = "steps"
    )),
    allow(rustdoc::broken_intra_doc_links)
)]

#[cfg(feature = "linear")]
pub mod linear;
#[cfg(feature = "budget")]
mod meter;
#[cfg(feature = "scratch")]
mod scratch;
#[cfg(feature = "steps")]
mod steps;

#[cfg(feature = "scratch")]
pub use crate::scratch::{CollectResult, Rejected, Scratch, ScratchFull, ScratchVecExt};
#[cfg(feature = "steps")]
pub use crate::steps::{Steps, StepsExhausted};

#[cfg(feature = "contract")]
pub use bloodlust_macros::contract;

#[cfg(feature = "budget")]
pub use crate::meter::{
    Counting, Excess, IncompleteReason, Limits, Run, SetupError, Usage, check, prepare_thread,
};

/// Entry points for the expansion of [`contract`], exempt from any stability promise
#[cfg(any(feature = "contract", feature = "budget"))]
#[doc(hidden)]
pub mod __private {
    #[cfg(feature = "budget")]
    pub use crate::meter::{BudgetGuard, enter_budget};

    /// Opens the budget window of a contract
    ///
    /// The macro crate calls this for every run-time limit. Only the library that
    /// has to supply the guard decides, so the two cannot disagree in any build
    #[cfg(feature = "budget")]
    #[doc(hidden)]
    #[macro_export]
    macro_rules! __bloodlust_guard {
        ($constructor:ident $(($($limit:literal),+))?, $name:expr) => {
            $crate::__private::enter_budget($crate::Limits::$constructor $(($($limit),+))?, $name)
        };
    }

    /// Rejects the limit of a contract, because this build of the library has no guard for it
    #[cfg(not(feature = "budget"))]
    #[doc(hidden)]
    #[macro_export]
    macro_rules! __bloodlust_guard {
        ($($guard:tt)*) => {
            ::core::compile_error!(
                "`no_alloc` and `budget(...)` need the `budget` feature of `bloodlust`. Add \"budget\" to its `features` in Cargo.toml. For zero heap requests, `no_alloc(static)` uses only the checker and gives up the run-time guard."
            )
        };
    }

    pub use __bloodlust_guard as guard;
}
