//! Stored form of a judged root, which repeats derived results so that a script can rely on them
//!
//! Reading compares each derived field with the facts it follows from

use std::{collections::BTreeMap, num::NonZeroU64};

use serde::{Deserialize, Serialize};

use super::{
    Check, CheckScope, DiagnosticCode, Evidence, EvidenceWire, Finding, Inferred, MAX_WITNESSES,
    ReportError, RootReport, RootReportWire, Verdict, Violation, Witness,
};
use crate::{
    graph::UnknownReason,
    policy::{Contract, RootPath, RuleId},
    quantities::{BoundFindings, Count, Movement, Position, Quantities},
    work::Coverage,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Root {
    path: RootPath,
    scope: CheckScope,
    declared: Contract,
    checks: Vec<Check>,
    inferred: Inferred,
    rule_hits: BTreeMap<RuleId, NonZeroU64>,
    findings: Vec<StoredFinding>,
    bounds: Quantities,
    // without this attribute a missing field would read as a promise
    #[serde(deserialize_with = "Option::deserialize")]
    exhaustion: Option<Evidence>,
    verdict: Verdict,
}

/// Any reason that a root fails, with calls through the graph or positions in the control flow
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredFinding {
    code: DiagnosticCode,
    violation: StoredViolation,
    sources: NonZeroU64,
    omitted: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    witnesses: Option<Vec<Witness>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paths: Option<Vec<Vec<Position>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum StoredViolation {
    Graph(Violation),
    Limit(LimitViolation),
}

// the variants are braced because serde ignores unknown fields on tagged unit variants
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum LimitViolation {
    /// More copies are possible than the limit allows
    CopyLimit {},
    /// A gap hides copies
    UnknownCopies { reason: UnknownReason },
    /// A cycle can skip every charge
    UnmeteredCycle {},
    /// A gap hides cycles
    UnknownSteps { reason: UnknownReason },
    /// The contract creates a budget of its own
    FreshBudget {},
}

impl LimitViolation {
    const fn code(self) -> DiagnosticCode {
        match self {
            Self::CopyLimit {} => DiagnosticCode::CopyLimit,
            Self::UnmeteredCycle {} => DiagnosticCode::UnmeteredCycle,
            Self::FreshBudget {} => DiagnosticCode::FreshBudget,
            Self::UnknownCopies { reason } | Self::UnknownSteps { reason } => reason.code(),
        }
    }
}

impl From<Finding> for StoredFinding {
    fn from(finding: Finding) -> Self {
        let violation = finding.violation();
        let EvidenceWire {
            omitted,
            sources,
            witnesses,
        } = finding.evidence.into();

        Self {
            code: violation.code(),
            violation: StoredViolation::Graph(violation),
            sources,
            omitted,
            witnesses: Some(witnesses),
            paths: None,
        }
    }
}

/// Reads what the contract asks from the counts. The positions repeat those in `bounds`, so that
/// a reader of the findings needs no other field
fn limit_findings(path: &RootPath, declared: Contract, bounds: &Quantities) -> Vec<StoredFinding> {
    let required = bounds.findings(declared);
    // without any analysis the function itself is the place where it is missing
    let whole = || {
        vec![vec![Position {
            function: path.to_string(),
            site: None,
        }]]
    };
    let finding = |violation: LimitViolation, mut paths: Vec<Vec<Position>>| {
        if paths.is_empty() {
            paths = whole();
        }
        let sources = NonZeroU64::new(paths.len() as u64).unwrap_or(NonZeroU64::MIN);
        paths.truncate(MAX_WITNESSES);

        StoredFinding {
            code: violation.code(),
            violation: StoredViolation::Limit(violation),
            sources,
            omitted: sources.get() - paths.len() as u64,
            witnesses: None,
            paths: Some(paths),
        }
    };
    let mut findings = Vec::new();
    let (copies, operations, work) = match bounds {
        Quantities::Unchecked {} => (None, &[][..], None),
        Quantities::Checked {
            prefixes,
            operations,
            steps,
            ..
        } => (Some(&prefixes.copies), &operations[..], steps.as_ref()),
    };
    if required.copies.is_some() {
        findings.push(match copies {
            None => finding(
                LimitViolation::UnknownCopies {
                    reason: UnknownReason::OpaqueDependency,
                },
                vec![],
            ),
            Some(Count::Unknown { reason, at }) => finding(
                LimitViolation::UnknownCopies { reason: *reason },
                vec![vec![at.clone()]],
            ),
            Some(Count::Repeated { cycle, .. }) => {
                finding(LimitViolation::CopyLimit {}, vec![cycle.clone()])
            }
            Some(Count::Finite { .. } | Count::Overflow {}) => finding(
                LimitViolation::CopyLimit {},
                operations
                    .iter()
                    .filter(|operation| matches!(operation.movement, Movement::Copy { .. }))
                    .map(|operation| operation.path.clone())
                    .collect(),
            ),
        });
    }
    if required.steps.is_some() {
        findings.push(match work.map(|work| &work.coverage) {
            Some(Coverage::Unknown { reason, at, .. }) => finding(
                LimitViolation::UnknownSteps { reason: *reason },
                vec![vec![at.clone()]],
            ),
            Some(coverage) => finding(
                LimitViolation::UnmeteredCycle {},
                coverage.cycles().to_vec(),
            ),
            None => finding(
                LimitViolation::UnknownSteps {
                    reason: UnknownReason::OpaqueDependency,
                },
                vec![],
            ),
        });
    }
    if required.creation.is_some() {
        let created = work.map_or_else(Vec::new, |work| work.created.clone());
        findings.push(finding(LimitViolation::FreshBudget {}, created));
    }

    findings
}

impl From<RootReport> for Root {
    fn from(report: RootReport) -> Self {
        let limits = limit_findings(&report.path, report.declared, &report.bounds);

        Self {
            checks: report.checks(),
            verdict: report.verdict(),
            path: report.path,
            scope: report.scope,
            declared: report.declared,
            inferred: report.inferred,
            rule_hits: report.rule_hits,
            findings: report
                .findings
                .into_iter()
                .map(StoredFinding::from)
                .chain(limits)
                .collect(),
            bounds: report.bounds,
            exhaustion: report.exhaustion,
        }
    }
}

impl TryFrom<Root> for RootReport {
    type Error = ReportError;

    fn try_from(root: Root) -> Result<Self, Self::Error> {
        let mut findings = Vec::new();
        let mut limits = Vec::new();
        for stored in root.findings {
            match stored.violation {
                StoredViolation::Graph(violation) => findings.push(stored.into_graph(violation)?),
                StoredViolation::Limit(_) => limits.push(stored),
            }
        }

        let bound_findings = claimed(&limits)?;
        let report = Self::try_from(RootReportWire {
            bound_findings,
            bounds: root.bounds,
            path: root.path,
            scope: root.scope,
            declared: root.declared,
            inferred: root.inferred,
            rule_hits: root.rule_hits,
            findings,
            exhaustion: root.exhaustion,
            verdict: root.verdict,
        })?;
        if root.checks != report.checks()
            || limits != limit_findings(&report.path, report.declared, &report.bounds)
        {
            return Err(ReportError::DerivedFieldMismatch);
        }

        Ok(report)
    }
}

impl StoredFinding {
    fn into_graph(self, violation: Violation) -> Result<Finding, ReportError> {
        if self.code != violation.code() {
            return Err(ReportError::WrongCode(self.code.as_str()));
        }
        let (Some(witnesses), None) = (self.witnesses, self.paths) else {
            return Err(ReportError::WrongEvidence);
        };
        let evidence = EvidenceWire {
            omitted: self.omitted,
            sources: self.sources,
            witnesses,
        };

        Ok(Finding::new(violation, evidence.try_into()?))
    }
}

/// Collects the codes that the stored findings claim for each limit
fn claimed(limits: &[StoredFinding]) -> Result<BoundFindings, ReportError> {
    let mut claimed = BoundFindings::default();
    for finding in limits {
        let StoredViolation::Limit(violation) = finding.violation else {
            continue;
        };
        if finding.code != violation.code() {
            return Err(ReportError::WrongCode(finding.code.as_str()));
        }
        let slot = match violation {
            LimitViolation::CopyLimit {} | LimitViolation::UnknownCopies { .. } => {
                &mut claimed.copies
            }
            LimitViolation::UnmeteredCycle {} | LimitViolation::UnknownSteps { .. } => {
                &mut claimed.steps
            }
            LimitViolation::FreshBudget {} => &mut claimed.creation,
        };
        if slot.replace(finding.code).is_some() {
            return Err(ReportError::DerivedFieldMismatch);
        }
    }

    Ok(claimed)
}
