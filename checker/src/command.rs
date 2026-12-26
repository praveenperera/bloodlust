//! The `cargo bloodlust` command
//!
//! ```text
//! cargo bloodlust check --manifest-path <path> -p <package> (--lib | --bin <name>)
//!     [--release] [--features <list>] [--no-default-features] [--all-features]
//!     --expect <path> --json <path>
//! ```

use std::ffi::OsString;

use thiserror::Error;

use crate::report::{CheckReport, Verdict};

/// Exit status of the command, separate from the status of any compiler it runs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    /// Every expected root was judged and passed
    Pass,
    /// Every expected root was judged and at least one failed
    Findings,
    /// Setup, inventory, compilation or the protocol failed, so nothing was judged
    ToolFailure,
}

impl CheckStatus {
    /// Returns the process exit code
    pub const fn code(self) -> u8 {
        match self {
            Self::Pass => 0,
            Self::Findings => 1,
            Self::ToolFailure => 2,
        }
    }
}

impl From<&CheckReport> for CheckStatus {
    fn from(report: &CheckReport) -> Self {
        match report {
            CheckReport::Complete { report, .. } => match report.verdict() {
                Verdict::Pass => Self::Pass,
                Verdict::Fail => Self::Findings,
            },
            CheckReport::InventoryMismatch { .. } | CheckReport::ToolFailure { .. } => {
                Self::ToolFailure
            }
        }
    }
}

/// Failure that ends the command with [`CheckStatus::ToolFailure`]
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CommandError {
    /// The command does not exist yet
    #[error("cargo bloodlust is not implemented in the M0 baseline")]
    NotImplemented,
}

/// Runs the command with the process arguments after the program name
///
/// Cargo passes the subcommand name `bloodlust` as the first argument
///
/// # Errors
///
/// Fails when no judgment could be made
///
/// # M0 placeholder
///
/// Always returns [`CommandError::NotImplemented`]
pub fn run(_args: impl IntoIterator<Item = OsString>) -> Result<CheckStatus, CommandError> {
    Err(CommandError::NotImplemented)
}
