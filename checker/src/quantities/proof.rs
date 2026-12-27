//! Independent meaning of the copy and step clauses on supplied evidence

use vstd::prelude::*;

use super::{BoundFindings, Count, Quantities};
use crate::{
    graph::UnknownReason,
    policy::Contract,
    report::DiagnosticCode,
    work::{Coverage, Work},
};

verus! {

impl UnknownReason {
    pub open spec fn expected_code(self) -> DiagnosticCode {
        match self {
            Self::InlineAssembly | Self::UnsupportedShim | Self::Coroutine
            | Self::TaskSpawn | Self::TlsInit | Self::UnsupportedOperation
            | Self::UnsupportedRoot => DiagnosticCode::UnsupportedForm,
            _ => DiagnosticCode::UnresolvedCall,
        }
    }
}

impl BoundFindings {
    pub open spec fn clear(self) -> bool {
        self.copies is None && self.steps is None && self.creation is None
    }
}

impl Work {
    pub open spec fn required_charge(self) -> Option<DiagnosticCode> {
        match self.coverage {
            Coverage::Unknown { reason, .. } => Some(reason.expected_code()),
            Coverage::Unticked { .. } => Some(DiagnosticCode::UnmeteredCycle),
            _ => None,
        }
    }
}

impl Quantities {
    /// A copy proof covers every prefix. A charge proof excludes creation as well as bypasses
    pub open spec fn satisfies(self, contract: Contract) -> bool {
        &&& match contract.copies {
            None => true,
            Some(limit) => match self {
                Self::Checked { prefixes, .. } =>
                    prefixes.copies matches Count::Finite { maximum } && maximum <= limit,
                _ => false,
            },
        }
        &&& !contract.steps || match self {
            Self::Checked { steps: Some(work), .. } =>
                work.created@.len() == 0 && (work.coverage is Acyclic || work.coverage is Metered),
            _ => false,
        }
    }

    /// Exact fields required in a stored report, even when a graph finding already fails it
    pub open spec fn required_findings(self, contract: Contract) -> BoundFindings {
        let copies = match contract.copies {
            None => None,
            Some(limit) => match self {
                Self::Unchecked {} => Some(DiagnosticCode::UnresolvedCall),
                Self::Checked { prefixes, .. } => match prefixes.copies {
                    Count::Unknown { reason, .. } => Some(reason.expected_code()),
                    Count::Finite { maximum } if maximum <= limit => None,
                    _ => Some(DiagnosticCode::CopyLimit),
                },
            },
        };
        let (steps, creation) = if contract.steps {
            match self {
                Self::Checked { steps: Some(work), .. } => (
                    work.required_charge(),
                    if work.created@.len() > 0 { Some(DiagnosticCode::FreshBudget) } else { None },
                ),
                _ => (Some(DiagnosticCode::UnresolvedCall), None),
            }
        } else {
            (None, None)
        };
        BoundFindings { copies, steps, creation }
    }
}

} // verus!
