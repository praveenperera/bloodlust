//! Independent meaning of the request, copy and step clauses on supplied evidence

use vstd::prelude::*;

use super::{BoundFindings, Count, Quantities};
use crate::{
    graph::UnknownReason,
    policy::{Contract, proof::judged_requests},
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
        self.requests is None && self.copies is None && self.steps is None && self.creation is None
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

impl Count {
    /// Whether no execution can exceed the limit
    pub open spec fn within(self, limit: u64) -> bool {
        self matches Self::Finite { maximum } && maximum <= limit
    }

    pub open spec fn required_excess(self, limit: u64, broken: DiagnosticCode) -> Option<DiagnosticCode> {
        match self {
            Self::Unknown { reason, .. } => Some(reason.expected_code()),
            Self::Finite { maximum } if maximum <= limit => None,
            _ => Some(broken),
        }
    }
}

impl Quantities {
    /// A request or copy proof covers every prefix. A charge proof excludes creation as well as bypasses
    pub open spec fn satisfies(self, contract: Contract) -> bool {
        &&& match judged_requests(contract.allocation) {
            None => true,
            Some(limit) => self matches Self::Checked { prefixes, .. } && prefixes.allocations.within(limit),
        }
        &&& match contract.copies {
            None => true,
            Some(limit) => self matches Self::Checked { prefixes, .. } && prefixes.copies.within(limit),
        }
        &&& !contract.steps || match self {
            Self::Checked { steps: Some(work), .. } =>
                work.created@.len() == 0 && (work.coverage is Acyclic || work.coverage is Metered),
            _ => false,
        }
    }

    /// Exact fields required in a stored report, even when a graph finding already fails it
    pub open spec fn required_findings(self, contract: Contract) -> BoundFindings {
        let requests = match judged_requests(contract.allocation) {
            None => None,
            Some(limit) => match self {
                Self::Unchecked {} => Some(DiagnosticCode::UnresolvedCall),
                Self::Checked { prefixes, .. } =>
                    prefixes.allocations.required_excess(limit, DiagnosticCode::RequestLimit),
            },
        };
        let copies = match contract.copies {
            None => None,
            Some(limit) => match self {
                Self::Unchecked {} => Some(DiagnosticCode::UnresolvedCall),
                Self::Checked { prefixes, .. } =>
                    prefixes.copies.required_excess(limit, DiagnosticCode::CopyLimit),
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
        BoundFindings { requests, copies, steps, creation }
    }
}

} // verus!
