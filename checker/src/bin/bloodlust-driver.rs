//! Entry point of the compiler driver that Cargo runs as `RUSTC_WRAPPER`
//!
//! It keeps the allocator supplied by the compiler and never installs its own

#![feature(rustc_private)]

use std::process::ExitCode;

// the library must not declare this module, or it would need the compiler crates too
#[path = "../driver.rs"]
mod driver;

fn main() -> ExitCode {
    driver::main()
}
