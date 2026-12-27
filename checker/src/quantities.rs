//! Static results for normal returns and for arbitrary execution prefixes

use serde::{Deserialize, Serialize};

use crate::graph::{SourceLocation, UnknownReason};

/// A transfer or operation in a compiler body
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    /// Name of the function instance
    pub function: String,
    /// Position of the operation, absent in some compiler-generated code
    pub site: Option<SourceLocation>,
}

/// Why the checker cannot supply a number, or the number it proved
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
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

/// Upper bounds for a single class of executions
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    /// Heap requests, including requests for growth
    pub allocations: Count,
}

/// Results from compiler control flow, separate from the service graph
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Quantities {
    /// Only the service graph was analyzed
    Unchecked {},
    /// Both sets of paths were analyzed
    Checked {
        /// Any prefix, including unwinding and divergence
        prefixes: Counts,
        /// Normal returns, absent when the function never returns
        #[serde(deserialize_with = "Option::deserialize")]
        returns: Option<Counts>,
    },
}
