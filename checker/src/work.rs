//! Evidence for contracts on successful consumption of a caller's step budget

#[cfg(verus_only)]
use vstd::prelude::*;

use serde::{Deserialize, Serialize};

use crate::{
    graph::UnknownReason,
    quantities::Position,
    report::{DiagnosticCode, Evidence},
};

/// Reviewed library loop and the input that bounds it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct LibraryLoop {
    /// Name of the operation
    pub operation: String,
    /// What limits the loop
    pub assumption: String,
    /// Location of the call
    pub at: Position,
}

/// How the reachable cycles spend steps
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Coverage {
    /// No loop or recursion beyond the listed library operations
    Acyclic {},
    /// All cycles consume a positive amount on a success edge
    Metered {},
    /// One or more cycles can skip every charge
    Unticked {
        /// Every local loop, recursive call or call into an external cycle
        places: Evidence,
        /// A closed path for each reachable region
        cycles: Vec<Vec<Position>>,
    },
    /// A missing body or operation could hide another cycle
    Unknown {
        /// The information that was missing
        reason: UnknownReason,
        /// Site of the missing call or operation
        at: Position,
        /// Cycles found even without the missing information
        cycles: Vec<Vec<Position>>,
    },
}

impl Coverage {
    /// One loop per region where control can circulate without a successful charge
    pub fn cycles(&self) -> &[Vec<Position>] {
        match self {
            Self::Acyclic {} | Self::Metered {} => &[],
            Self::Unticked { cycles, .. } | Self::Unknown { cycles, .. } => cycles,
        }
    }
}

/// Results of the step check, including assumptions and independent budget creation
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Work {
    /// Status of the step proof
    pub coverage: Coverage,
    /// Paths to budget constructors, including those in helpers
    pub created: Vec<Vec<Position>>,
    /// Library loops that the proof treats as bounded
    pub library: Vec<LibraryLoop>,
}

#[cfg_attr(verus_only, verus_verify)]
impl Work {
    #[cfg_attr(verus_only, verus_spec(found => ensures found == self.required_charge()))]
    pub(crate) const fn violation(&self) -> Option<DiagnosticCode> {
        match self.coverage {
            Coverage::Unknown { reason, .. } => Some(reason.code()),
            Coverage::Unticked { .. } => Some(DiagnosticCode::UnmeteredCycle),
            Coverage::Acyclic {} | Coverage::Metered {} => None,
        }
    }
}
