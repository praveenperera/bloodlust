//! Meaning of a report, for the proofs only

use vstd::{prelude::*, std_specs::convert::TryFromSpecImpl};

use super::{
    CheckScope, DiagnosticCode, DriverReport, DriverReportWire, Evidence, Finding, Inferred,
    LimitPlaces, Obligations, ReportError, RootReport, RootReportWire, Verdict, Violation, Witness,
};
use crate::{
    graph::proof::{fact_of, holds, is_forbidden},
    policy::Contract,
    quantities::BoundFindings,
};

verus! {

impl Evidence {
    /// Number of places including those left out
    pub open(super) spec fn total(self) -> int {
        self.sources@ as int
    }

    /// Example paths of the evidence
    pub open(super) spec fn paths(self) -> Seq<Witness> {
        self.witnesses@
    }
}

impl Finding {
    /// What is wrong
    pub open(super) spec fn about(self) -> Violation {
        self.violation
    }

    /// Where it happens
    pub open(super) spec fn proof(self) -> Evidence {
        self.evidence
    }
}

impl LimitPlaces {
    /// Whether each broken limit has at least one place
    pub open spec fn explains(self, findings: BoundFindings) -> bool {
        &&& findings.requests == Some(DiagnosticCode::RequestLimit) ==> self.requests is Some
        &&& findings.copies == Some(DiagnosticCode::CopyLimit) ==> self.copies is Some
        &&& findings.creation is Some ==> self.budgets is Some
    }

    /// The same places without those that no finding asks for
    pub open spec fn needed(self, findings: BoundFindings) -> Self {
        LimitPlaces {
            requests: if findings.requests == Some(DiagnosticCode::RequestLimit) { self.requests } else { None },
            copies: if findings.copies == Some(DiagnosticCode::CopyLimit) { self.copies } else { None },
            budgets: if findings.creation is Some { self.budgets } else { None },
        }
    }
}

impl RootReport {
    pub open(super) spec fn with_boundary(self, scope: CheckScope) -> Self {
        RootReport { scope, ..self }
    }

    pub open(super) spec fn boundary(self) -> CheckScope {
        self.scope
    }

    pub open(super) spec fn contract(self) -> Contract {
        self.declared
    }

    pub open(super) spec fn facts(self) -> Inferred {
        self.inferred
    }

    pub open(super) spec fn all_findings(self) -> Seq<Finding> {
        self.findings@
    }

    pub open(super) spec fn exhausts(self) -> Option<Evidence> {
        self.exhaustion
    }

    /// Places behind the limits that control flow judges
    pub open(super) spec fn behind_limits(self) -> LimitPlaces {
        self.limits
    }

    /// Graph judgment before including the evidence from control flow
    pub open spec fn graph_passes(self) -> bool {
        self.all_findings().len() == 0
    }

    pub open(super) spec fn quantities(self) -> crate::quantities::Quantities {
        self.bounds
    }

    /// The only verdict a consumer receives
    pub open spec fn passes(self) -> bool {
        !(self.contract().conditions is Only) && self.graph_passes() && self.quantities().satisfies(self.contract())
    }

    /// Whether the findings are exactly the violations of the contract
    pub open spec fn is_consistent(self) -> bool {
        is_explained(self.contract(), self.facts(), self.all_findings())
    }
}

impl DriverReport {
    pub open(super) spec fn all_roots(self) -> Seq<RootReport> {
        self.roots@
    }

    pub open(super) spec fn crate_wide(self) -> Option<Obligations> {
        self.obligations
    }

    /// Whether anything in the source was judged, so that the verdict is more than run-time only
    pub open spec fn judges_source(self) -> bool {
        ||| has_source(self.all_roots())
        ||| self.crate_wide() matches Some(obligations) && obligations.judged()
    }

    /// Whether the verdict on the whole target is a pass
    pub open spec fn passes(self) -> bool {
        &&& self.judges_source()
        &&& all_pass(self.all_roots(), self.all_roots().len() as int)
        &&& self.crate_wide() matches Some(obligations) ==> obligations.keeps_all()
    }
}

/// An empty inventory keeps its separate command-level check
pub open spec fn has_source(roots: Seq<RootReport>) -> bool {
    roots.len() == 0 || exists|i:int| 0 <= i < roots.len() && !((#[trigger] roots[i]).contract().conditions is Only)
}

/// Whether the first roots pass
pub open spec fn all_pass(roots: Seq<RootReport>, end: int) -> bool {
    forall|i: int| 0 <= i < end ==> (#[trigger] roots[i]).passes() || roots[i].contract().conditions is Only
}

impl RootReportWire {
    pub open(super) spec fn boundary(self) -> CheckScope {
        self.scope
    }

    /// The control-flow findings must follow from the wire's own counts and contract
    pub open(super) spec fn matches_bounds(self, report: RootReport) -> bool {
        &&& report.quantities() == self.bounds
        &&& report.contract() == self.declared
        &&& self.bound_findings == self.bounds.required_findings(self.declared)
    }

    /// Whether the stored verdict is a pass
    pub open(super) spec fn claims_pass(self) -> bool {
        self.verdict == Verdict::Pass
    }
}

impl DriverReportWire {
    pub open(super) spec fn all_roots(self) -> Seq<RootReport> {
        self.roots@
    }

    /// Whether the stored verdict is a pass
    pub open(super) spec fn claims_pass(self) -> bool {
        self.verdict == Verdict::Pass
    }
}

/// Reading a record can fail, so its meaning is a promise about the result instead of a function
impl TryFromSpecImpl<RootReportWire> for RootReport {
    open spec fn obeys_try_from_spec() -> bool {
        false
    }

    open spec fn try_from_spec(wire: RootReportWire) -> Result<Self, ReportError> {
        arbitrary()
    }
}

impl TryFromSpecImpl<DriverReportWire> for DriverReport {
    open spec fn obeys_try_from_spec() -> bool {
        false
    }

    open spec fn try_from_spec(wire: DriverReportWire) -> Result<Self, ReportError> {
        arbitrary()
    }
}

/// Whether a violation follows from the facts of a root
pub open spec fn is_violation(declared: Contract, inferred: Inferred, violation: Violation) -> bool {
    is_forbidden(declared, fact_of(violation)) && holds(inferred, fact_of(violation))
}

/// Whether there is exactly one finding for each violation, and no other finding
pub open spec fn is_explained(
    declared: Contract,
    inferred: Inferred,
    findings: Seq<Finding>,
) -> bool {
    &&& forall|i: int|
        0 <= i < findings.len() ==> is_violation(
            declared,
            inferred,
            (#[trigger] findings[i]).about(),
        )
    &&& forall|i: int, j: int|
        0 <= i < j < findings.len() ==> (#[trigger] findings[i]).about() != (
        #[trigger] findings[j]).about()
    &&& forall|violation: Violation| #[trigger]
        is_violation(declared, inferred, violation) ==> is_found(findings, violation)
}

/// Whether a finding is about a violation
pub open spec fn is_found(findings: Seq<Finding>, violation: Violation) -> bool {
    exists|i: int| 0 <= i < findings.len() && (#[trigger] findings[i]).about() == violation
}

/// One more finding explains one more violation
pub proof fn lemma_found_longer(before: Seq<Finding>, after: Seq<Finding>)
    requires
        before.len() < after.len(),
        forall|i: int| 0 <= i < before.len() ==> #[trigger] after[i] == before[i],
    ensures
        forall|violation: Violation|
            is_found(before, violation) ==> #[trigger] is_found(after, violation),
        is_found(after, after.last().about()),
{
    assert forall|violation: Violation| is_found(before, violation) implies #[trigger] is_found(
        after,
        violation,
    ) by {
        let i = choose|i: int| 0 <= i < before.len() && (#[trigger] before[i]).about() == violation;
        assert(after[i].about() == violation);
    }
    assert(after[after.len() - 1].about() == after.last().about());
}

pub proof fn lemma_found_next(findings: Seq<Finding>, i: int)
    requires
        0 <= i < findings.len(),
    ensures
        forall|violation: Violation| #[trigger]
            is_found(findings.take(i + 1), violation) <==> is_found(findings.take(i), violation)
                || violation == findings[i].about(),
        forall|k: int| 0 <= k < i ==> is_found(findings.take(i), (#[trigger] findings[k]).about()),
{
    let (before, after) = (findings.take(i), findings.take(i + 1));
    assert(after[i] == findings[i]);
    assert forall|violation: Violation| is_found(before, violation) implies #[trigger] is_found(
        after,
        violation,
    ) by {
        let k = choose|k: int| 0 <= k < before.len() && (#[trigger] before[k]).about() == violation;
        assert(after[k].about() == violation);
    }
    assert forall|violation: Violation| #[trigger] is_found(after, violation) implies is_found(
        before,
        violation,
    ) || violation == findings[i].about() by {
        let k = choose|k: int| 0 <= k < after.len() && (#[trigger] after[k]).about() == violation;
        if k < i {
            assert(before[k].about() == violation);
        }
    }
    assert forall|k: int| 0 <= k < i implies is_found(before, (#[trigger] findings[k]).about()) by {
        assert(before[k] == findings[k]);
    }
}

} // verus!
