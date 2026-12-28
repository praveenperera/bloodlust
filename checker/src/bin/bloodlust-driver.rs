//! Entry point of the compiler driver that Cargo runs as `RUSTC_WRAPPER`
//!
//! It keeps the allocator supplied by the compiler and never installs its own

#![feature(rustc_private)]

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_attr_ir;
extern crate rustc_codegen_ssa;
extern crate rustc_driver;
extern crate rustc_feature;
extern crate rustc_hir;
extern crate rustc_hir_id;
extern crate rustc_interface;
extern crate rustc_metadata;
extern crate rustc_middle;
extern crate rustc_mir_transform;
extern crate rustc_parse;
extern crate rustc_session;
extern crate rustc_span;
extern crate rustc_structures;
extern crate rustc_trait_selection;

use std::process::ExitCode;

// the library must not declare this module, or it would need the compiler crates too
#[path = "../driver.rs"]
mod driver;

fn main() -> ExitCode {
    driver::main()
}
