//! Policies, graphs and reports of the bloodlust checker
//!
//! Nothing in this library names a compiler type. The `bloodlust-driver` binary converts compiler
//! values into [`graph`] input, and the `cargo-bloodlust` binary enters through [`command`]

// invariants of loops are attributes on statements
#![cfg_attr(verus_only, feature(proc_macro_hygiene))]

#[cfg(verus_only)]
#[allow(unused_imports)]
use vstd::prelude::*;

pub mod bounds;
// tested instead of proven, and the package with the proofs has no crates for these two
#[cfg(not(verus_only))]
pub mod command;
// built from facts that the proofs cover, and tested itself
#[cfg(not(verus_only))]
pub mod facts;
pub mod graph;
#[cfg(not(verus_only))]
pub mod machine;
pub mod policy;
pub mod quantities;
pub mod report;
pub mod work;
