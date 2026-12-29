//! Checked service declarations, allocation budgets and scoped resource consumption
//!
//! - [`contract`] declares which host services a function may use and what it may allocate
//! - [`check`] measures the global allocation requests of one call on the current thread
//! - [`linear`] requires a scoped resource to be finished or aborted before a normal return, and
//!   notices when a stored one is dropped instead
//! - [`Scratch`] lends fixed storage to standard vectors and boxes
//! - [`Steps`] limits work in units chosen by the caller
//!
//! `cargo bloodlust check` judges services, allocations and most other clauses before the program
//! runs, and they add no code to it. Run it in CI, because a normal build only checks their syntax.
//! Stable Rust checks the scoped resource types, `requires` and `ensures`, and any limit with
//! `runtime`
//!
//! # Features
//!
//! Everything is on by default
//!
//! | Feature | Gives you | Also builds |
//! |---|---|---|
//! | `contract` | The [`contract`] attribute, for the checker and for conditions | `bloodlust-macros` and its dependencies, such as `syn` |
//! | `budget` | [`Counting`], [`prepare_counting`], [`check`], [`Limits`], and `runtime` limits in a contract | nothing |
//! | `linear` | The [`linear`] module | nothing |
//! | `scratch` | [`Scratch`] and [`ScratchVecExt`] | nothing |
//! | `steps` | [`Steps`] and [`StepsExhausted`] | nothing |
//!
//! To pick single features, turn the default off
//!
//! ```toml
//! [dependencies]
//! bloodlust = { version = "0.6", default-features = false, features = ["contract", "budget"] }
//! ```
//!
//! No feature turns another one on. `no_alloc` and `budget(allocations = ...)` only need `contract`,
//! with no allocator or thread setup. `no_alloc(runtime)` and `budget(..., runtime)` also need
//! `budget`. Without it they are a compile error that names the missing feature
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
    Counting, Excess, IncompleteReason, Limits, Run, SetupError, Usage, check, prepare_counting,
};

#[cfg(feature = "budget")]
#[expect(deprecated, reason = "the old name stays for one release")]
pub use crate::meter::prepare_thread;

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
                "a `runtime` limit needs the `budget` feature of `bloodlust`. Add \"budget\" to its `features` in Cargo.toml, or remove `runtime` to use only the checker."
            )
        };
    }

    pub use __bloodlust_guard as guard;
}
