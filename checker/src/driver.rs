//! Compiler integration, the only module tree that may name compiler types
//!
//! The binary loads this file through `#[path]`, so a child module needs an explicit path such as
//! `#[path = "driver/mir.rs"] mod mir;`

use std::process::ExitCode;

use bloodlust_checker::command::CheckStatus;

/// Runs the driver
///
/// # M0 placeholder
///
/// Always fails without starting the compiler, so no build can look analyzed
pub fn main() -> ExitCode {
    eprintln!("error: bloodlust-driver is not implemented in the M0 baseline");

    ExitCode::from(CheckStatus::ToolFailure.code())
}
