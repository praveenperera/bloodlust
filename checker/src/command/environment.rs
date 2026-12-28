//! Variables that the command reads, and those that would change what it analyzes

use std::{env, ffi::OsString};

use thiserror::Error;

use crate::{
    machine::MACHINE_REQUEST_ENV,
    report::{EMIT_MARKERS_ENV, REQUEST_ENV},
};

/// Start every build with these unset. Only the command can select a request
pub(super) const RESERVED: [&str; 6] = [
    REQUEST_ENV,
    MACHINE_REQUEST_ENV,
    EMIT_MARKERS_ENV,
    "BLOODLUST_MARKER_TOOL",
    "RUSTC_BOOTSTRAP",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
];

/// Pinned compiler to use instead of searching for one
pub(super) const PIN_RUSTC: &str = "BLOODLUST_PIN_RUSTC";

/// Cargo to use together with [`PIN_RUSTC`]
pub(super) const PIN_CARGO: &str = "BLOODLUST_PIN_CARGO";

/// Rustup home that holds the pinned toolchain
pub(super) const PIN_HOME: &str = "BLOODLUST_PIN_HOME";

/// Compiler driver to use instead of the one next to the command
pub(super) const DRIVER: &str = "BLOODLUST_DRIVER";

/// Wrappers that would run instead of the driver or around it
const WRAPPERS: [&str; 4] = [
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
];

/// Flags that could undo the MIR settings of the driver
const COMPILER_FLAGS: [&str; 3] = [
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
];

/// Environment variable that the command cannot work with
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum EnvironmentError {
    /// Another compiler wrapper is requested
    #[error(
        "wrapper conflict: `{0}` is set, but the compiler must run under bloodlust-driver. Unset it for this command"
    )]
    WrapperConflict(&'static str),
    /// Compiler flags are set
    #[error(
        "flag conflict: `{0}` is set and could undo the analysis settings. Unset it for this command"
    )]
    FlagConflict(String),
}

/// Reads a variable, treating an empty one as absent like Cargo does
pub(super) fn var(name: &str) -> Option<OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

/// Only the project wrapper can check inherited flags against the outer compilation
pub(super) fn reject_wrappers() -> Result<(), EnvironmentError> {
    if let Some(name) = WRAPPERS.into_iter().find(|name| var(name).is_some()) {
        return Err(EnvironmentError::WrapperConflict(name));
    }
    Ok(())
}

pub(super) fn reject_flags() -> Result<(), EnvironmentError> {
    if let Some(name) = COMPILER_FLAGS.into_iter().find(|name| var(name).is_some()) {
        return Err(EnvironmentError::FlagConflict(name.to_owned()));
    }

    // Cargo also reads `CARGO_TARGET_<TRIPLE>_RUSTFLAGS`
    let target_flags = env::vars_os()
        .filter(|(_, value)| !value.is_empty())
        .filter_map(|(name, _)| name.into_string().ok())
        .find(|name| name.starts_with("CARGO_TARGET_") && name.ends_with("_RUSTFLAGS"));

    match target_flags {
        Some(name) => Err(EnvironmentError::FlagConflict(name)),
        None => Ok(()),
    }
}
