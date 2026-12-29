//! Static results for normal returns and for arbitrary execution prefixes

#[cfg(verus_only)]
use vstd::prelude::*;
#[cfg(verus_only)]
pub mod proof;

use serde::{Deserialize, Serialize};

use crate::{
    graph::{SourceLocation, UnknownReason},
    policy::Contract,
    report::DiagnosticCode,
};

/// A transfer or operation in a compiler body
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Position {
    /// Name of the function instance
    pub function: String,
    /// Position of the operation, absent in some compiler-generated code
    pub site: Option<SourceLocation>,
}

/// Why the checker cannot supply a number, or the number it proved
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Count {
    /// No input can exceed this number
    Finite {
        /// Upper bound including the endpoint
        maximum: u64,
    },
    /// A cycle can add more events
    Repeated {
        /// Whether this path enters another frame
        recursive: bool,
        /// Closed walk through the repeating blocks
        cycle: Vec<Position>,
    },
    /// The bound exceeds the format's range
    Overflow {},
    /// A call or compiler operation can hide events
    Unknown {
        /// Missing evidence
        reason: UnknownReason,
        /// Site where the evidence is missing
        at: Position,
    },
}

#[cfg_attr(verus_only, verus_verify)]
impl Count {
    /// Returns why this bound does not establish `limit`, with `broken` for a bound above it
    #[cfg_attr(verus_only, verus_spec(found => ensures
        found == self.required_excess(limit, broken),
        broken != DiagnosticCode::UnresolvedCall && broken != DiagnosticCode::UnsupportedForm
            ==> (found is None <==> self.within(limit)),
    ))]
    const fn excess(&self, limit: u64, broken: DiagnosticCode) -> Option<DiagnosticCode> {
        match self {
            Self::Finite { maximum } if *maximum <= limit => None,
            Self::Unknown { reason, .. } => Some(reason.code()),
            _ => Some(broken),
        }
    }
}

/// Upper bounds for a single class of executions
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Counts {
    /// Heap requests, including requests for growth
    pub allocations: Count,
    /// Buffer duplications, independent of byte length
    pub copies: Count,
    /// Buffer moves during growth and shifts
    pub relocations: Count,
}

/// Source operation, independent of generated memory traffic
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Movement {
    /// Duplicate the buffer and keep the original usable
    Copy {
        /// Kind of buffer
        buffer: String,
    },
    /// Shift or move contents
    Relocation,
}

/// An operation reachable through a chain of helpers
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Operation {
    /// Buffer and reason for counting it
    pub movement: Movement,
    /// Definition of the operation
    pub name: String,
    /// One call path from the contract, including the operation
    pub path: Vec<Position>,
}

/// Findings derived from the contract and the all-prefix counts
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify, derive(StructuralEq))]
pub struct BoundFindings {
    /// The request limit without a guard failed or could not be established
    pub requests: Option<DiagnosticCode>,
    /// The copy clause failed or could not be established
    pub copies: Option<DiagnosticCode>,
    /// An unchecked cycle or missing evidence
    pub steps: Option<DiagnosticCode>,
    /// A new budget was created within the contract
    pub creation: Option<DiagnosticCode>,
}

#[cfg_attr(verus_only, verus_verify)]
impl BoundFindings {
    /// Whether every requested check passed
    #[cfg_attr(verus_only, verus_spec(pass => ensures pass == self.clear()))]
    pub const fn is_empty(&self) -> bool {
        self.requests.is_none()
            && self.copies.is_none()
            && self.steps.is_none()
            && self.creation.is_none()
    }
}

/// Results from compiler control flow, separate from the service graph
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Quantities {
    /// Only the service graph was analyzed
    Unchecked {},
    /// Both sets of paths were analyzed
    Checked {
        /// Any prefix, including unwinding and divergence
        prefixes: Box<Counts>,
        /// Normal returns, absent when the function never returns
        #[serde(deserialize_with = "Option::deserialize")]
        returns: Option<Box<Counts>>,
        /// Copy and shift sites, including hidden clones
        operations: Vec<Operation>,
        /// Cycle coverage when the contract requests it
        #[serde(deserialize_with = "Option::deserialize")]
        steps: Option<Box<crate::work::Work>>,
    },
}

#[cfg_attr(verus_only, verus_verify)]
impl Quantities {
    /// Judge only the requested clauses. A proven bound above a runtime limit is advisory
    #[cfg_attr(verus_only, verus_spec(found => ensures
        found == self.required_findings(*contract),
        found.clear() <==> self.satisfies(*contract),
    ))]
    pub const fn findings(&self, contract: &Contract) -> BoundFindings {
        let requests = match (contract.allocation.judged_requests(), self) {
            (None, _) => None,
            (Some(limit), Self::Checked { prefixes, .. }) => prefixes
                .allocations
                .excess(limit, DiagnosticCode::RequestLimit),
            (Some(_), Self::Unchecked {}) => Some(DiagnosticCode::UnresolvedCall),
        };
        let copies = match (contract.copies, self) {
            (None, _) => None,
            (Some(limit), Self::Checked { prefixes, .. }) => {
                prefixes.copies.excess(limit, DiagnosticCode::CopyLimit)
            }
            (Some(_), Self::Unchecked {}) => Some(DiagnosticCode::UnresolvedCall),
        };
        let (steps, creation) = match (contract.steps, self) {
            (false, _) => (None, None),
            (
                true,
                Self::Checked {
                    steps: Some(work), ..
                },
            ) => (
                work.violation(),
                if work.created.is_empty() {
                    None
                } else {
                    Some(DiagnosticCode::FreshBudget)
                },
            ),
            (true, _) => (Some(DiagnosticCode::UnresolvedCall), None),
        };
        BoundFindings {
            requests,
            copies,
            steps,
            creation,
        }
    }
}
