//! Stored form of a judged root, which repeats derived results so that a script can rely on them
//!
//! Reading compares each derived field with the facts it follows from

use std::{collections::BTreeMap, num::NonZeroU64};

use serde::{Deserialize, Serialize};

use super::{
    Check, CheckScope, DiagnosticCode, Evidence, EvidenceWire, Finding, Inferred, LimitPlaces,
    ReportError, RootReport, RootReportWire, Verdict, Violation, Witness,
};
use crate::{
    graph::UnknownReason,
    policy::{Contract, RootPath, RuleId},
    quantities::{BoundFindings, Count, Position, Quantities},
    work::Coverage,
};

#[cfg(not(verus_only))]
impl super::DriverReport {
    /// Orders the complete evidence before the command selects places for the terminal
    pub(crate) fn order_places<P: Ord>(&mut self, proximity: impl Fn(&str) -> P) {
        fn key<'a, P: Ord + 'a>(
            site: Option<&'a super::SourceLocation>,
            proximity: &impl Fn(&str) -> P,
        ) -> impl Ord + 'a {
            (
                site.is_none(),
                site.map(|s| (proximity(&s.file), &s.file, s.line, s.column)),
            )
        }
        for root in &mut self.roots {
            let findings = root.findings.iter_mut().map(|f| &mut f.evidence);
            let cycles = match &mut root.bounds {
                Quantities::Checked { steps, .. } => {
                    steps.as_mut().and_then(|work| match &mut work.coverage {
                        Coverage::Unticked { places, .. } => Some(places),
                        _ => None,
                    })
                }
                Quantities::Unchecked {} => None,
            };
            for evidence in findings
                .chain(cycles)
                .chain(&mut root.exhaustion)
                .chain(&mut root.limits.requests)
                .chain(&mut root.limits.copies)
                .chain(&mut root.limits.budgets)
            {
                evidence.witnesses.sort_by(|a, b| {
                    // keep distinct calls at the same span in compiler order
                    key(a.at_place().1, &proximity).cmp(&key(b.at_place().1, &proximity))
                });
            }
            if let Quantities::Checked { operations, .. } = &mut root.bounds {
                operations.sort_by(|a, b| {
                    let left = a.path.last().and_then(|p| p.site.as_ref());
                    let right = b.path.last().and_then(|p| p.site.as_ref());
                    key(left, &proximity)
                        .cmp(&key(right, &proximity))
                        .then_with(|| a.name.cmp(&b.name))
                });
            }
        }
    }
}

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

/// Any reason that a root fails
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum StoredFinding {
    Graph(PlacedFinding<Violation>),
    Placed(PlacedFinding<PlacedLimit>),
    Limit(LimitFinding),
}

/// Operation that a root can reach, with every place in the checked crate counted
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlacedFinding<V> {
    code: DiagnosticCode,
    violation: V,
    sources: NonZeroU64,
    omitted: u64,
    witnesses: Vec<Witness>,
}

/// A gap in the analysis, with examples rather than a count of places
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitFinding {
    code: DiagnosticCode,
    violation: LimitViolation,
    paths: Vec<Vec<Position>>,
}

// the variants are braced because serde ignores unknown fields on tagged unit variants
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum PlacedLimit {
    /// More heap requests are possible than the limit allows
    RequestLimit {},
    /// More copies are possible than the limit allows
    CopyLimit {},
    /// A cycle can skip every charge
    UnmeteredCycle {},
    /// The contract creates a budget of its own
    FreshBudget {},
}

impl PlacedLimit {
    const fn code(self) -> DiagnosticCode {
        match self {
            Self::RequestLimit {} => DiagnosticCode::RequestLimit,
            Self::CopyLimit {} => DiagnosticCode::CopyLimit,
            Self::UnmeteredCycle {} => DiagnosticCode::UnmeteredCycle,
            Self::FreshBudget {} => DiagnosticCode::FreshBudget,
        }
    }
}

// braced for the same reason
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum LimitViolation {
    /// A gap hides heap requests
    UnknownRequests { reason: UnknownReason },
    /// A gap hides copies
    UnknownCopies { reason: UnknownReason },
    /// A gap hides cycles
    UnknownSteps { reason: UnknownReason },
}

impl LimitViolation {
    const fn code(self) -> DiagnosticCode {
        match self {
            Self::UnknownRequests { reason }
            | Self::UnknownCopies { reason }
            | Self::UnknownSteps { reason } => reason.code(),
        }
    }
}

impl<V> PlacedFinding<V> {
    fn new(code: DiagnosticCode, violation: V, evidence: Evidence) -> Self {
        let EvidenceWire {
            omitted,
            sources,
            witnesses,
        } = evidence.into();

        Self {
            code,
            violation,
            sources,
            omitted,
            witnesses,
        }
    }

    /// Checks the code, the number of places and that there is at least one
    fn read(self, expected: DiagnosticCode) -> Result<Evidence, ReportError> {
        if self.code != expected {
            return Err(ReportError::WrongCode(self.code.as_str()));
        }

        EvidenceWire {
            omitted: self.omitted,
            sources: self.sources,
            witnesses: self.witnesses,
        }
        .try_into()
    }
}

/// Reads what the counts leave open. The positions repeat those in `bounds`, so that a reader of
/// the findings needs no other field
fn limit_findings(path: &RootPath, declared: &Contract, bounds: &Quantities) -> Vec<LimitFinding> {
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

        LimitFinding {
            code: violation.code(),
            violation,
            paths,
        }
    };
    let mut findings = Vec::new();
    let (counts, work) = match bounds {
        Quantities::Unchecked {} => (None, None),
        Quantities::Checked {
            prefixes, steps, ..
        } => (Some(prefixes.as_ref()), steps.as_ref()),
    };
    let mut unknown = |count: Option<&Count>, violation: fn(UnknownReason) -> LimitViolation| {
        match count {
            None => findings.push(finding(violation(UnknownReason::OpaqueDependency), vec![])),
            Some(Count::Unknown { reason, at }) => {
                findings.push(finding(violation(*reason), vec![vec![at.clone()]]));
            }
            // the graph has every place of a known request or copy, see `placed_limits`
            Some(Count::Repeated { .. } | Count::Finite { .. } | Count::Overflow {}) => {}
        }
    };
    if required.requests.is_some() {
        unknown(counts.map(|counts| &counts.allocations), |reason| {
            LimitViolation::UnknownRequests { reason }
        });
    }
    if required.copies.is_some() {
        unknown(counts.map(|counts| &counts.copies), |reason| {
            LimitViolation::UnknownCopies { reason }
        });
    }
    if required.steps.is_some() {
        findings.push(match work.map(|work| &work.coverage) {
            Some(Coverage::Unknown { reason, at, .. }) => finding(
                LimitViolation::UnknownSteps { reason: *reason },
                vec![vec![at.clone()]],
            ),
            Some(_) => return findings,
            None => finding(
                LimitViolation::UnknownSteps {
                    reason: UnknownReason::OpaqueDependency,
                },
                vec![],
            ),
        });
    }

    findings
}

/// The step analysis owns the places because budget arguments can change cycle coverage
fn cycle_places(bounds: &Quantities) -> Option<&Evidence> {
    if let Quantities::Checked {
        steps: Some(work), ..
    } = bounds
        && let Coverage::Unticked { places, .. } = &work.coverage
    {
        return Some(places);
    }
    None
}

fn placed_limits(
    places: LimitPlaces,
    cycles: Option<Evidence>,
) -> impl Iterator<Item = PlacedFinding<PlacedLimit>> {
    [
        (PlacedLimit::RequestLimit {}, places.requests),
        (PlacedLimit::CopyLimit {}, places.copies),
        (PlacedLimit::UnmeteredCycle {}, cycles),
        (PlacedLimit::FreshBudget {}, places.budgets),
    ]
    .into_iter()
    .filter_map(|(limit, evidence)| Some(PlacedFinding::new(limit.code(), limit, evidence?)))
}

impl From<RootReport> for Root {
    fn from(report: RootReport) -> Self {
        let limits = limit_findings(&report.path, &report.declared, &report.bounds);
        // without counts the places are only candidates, and no finding may claim them
        let required = report.bounds.findings(&report.declared);
        let cycles = required
            .steps
            .and_then(|_| cycle_places(&report.bounds))
            .cloned();
        let places = report
            .limits
            .clone()
            .keep(required)
            .expect("attached counts have the places they need");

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
                .map(
                    |Finding {
                         violation,
                         evidence,
                     }| {
                        StoredFinding::Graph(PlacedFinding::new(
                            violation.code(),
                            violation,
                            evidence,
                        ))
                    },
                )
                .chain(placed_limits(places, cycles).map(StoredFinding::Placed))
                .chain(limits.into_iter().map(StoredFinding::Limit))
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
        let mut claimed = BoundFindings::default();
        let mut claim = |slot: fn(&mut BoundFindings) -> &mut Option<_>, code| {
            // a second claim about the same limit has no meaning
            match slot(&mut claimed).replace(code) {
                None => Ok(()),
                Some(_) => Err(ReportError::DerivedFieldMismatch),
            }
        };
        let mut places = LimitPlaces::default();
        let mut limits = Vec::new();
        for stored in root.findings {
            match stored {
                StoredFinding::Graph(finding) => {
                    let violation = finding.violation;
                    findings.push(Finding::new(violation, finding.read(violation.code())?));
                }
                StoredFinding::Placed(finding) => {
                    let code = finding.violation.code();
                    match finding.violation {
                        PlacedLimit::RequestLimit {} => {
                            claim(|claimed| &mut claimed.requests, code)?;
                            places.requests = Some(finding.read(code)?);
                        }
                        PlacedLimit::CopyLimit {} => {
                            claim(|claimed| &mut claimed.copies, code)?;
                            places.copies = Some(finding.read(code)?);
                        }
                        PlacedLimit::FreshBudget {} => {
                            claim(|claimed| &mut claimed.creation, code)?;
                            places.budgets = Some(finding.read(code)?);
                        }
                        PlacedLimit::UnmeteredCycle {} => {
                            claim(|claimed| &mut claimed.steps, code)?;
                            if Some(&finding.read(code)?) != cycle_places(&root.bounds) {
                                return Err(ReportError::DerivedFieldMismatch);
                            }
                        }
                    }
                }
                StoredFinding::Limit(finding) => {
                    let code = finding.violation.code();
                    if finding.code != code {
                        return Err(ReportError::WrongCode(finding.code.as_str()));
                    }
                    match finding.violation {
                        LimitViolation::UnknownRequests { .. } => {
                            claim(|claimed| &mut claimed.requests, code)?;
                        }
                        LimitViolation::UnknownCopies { .. } => {
                            claim(|claimed| &mut claimed.copies, code)?;
                        }
                        LimitViolation::UnknownSteps { .. } => {
                            claim(|claimed| &mut claimed.steps, code)?;
                        }
                    }
                    limits.push(finding);
                }
            }
        }

        let report = Self::try_from(RootReportWire {
            bound_findings: claimed,
            bounds: root.bounds,
            path: root.path,
            scope: root.scope,
            declared: root.declared,
            inferred: root.inferred,
            rule_hits: root.rule_hits,
            findings,
            exhaustion: root.exhaustion,
            limits: places,
            verdict: root.verdict,
        })?;
        if root.checks != report.checks()
            || limits != limit_findings(&report.path, &report.declared, &report.bounds)
        {
            return Err(ReportError::DerivedFieldMismatch);
        }

        Ok(report)
    }
}

#[cfg(not(verus_only))]
impl RootReport {
    /// Allows display to choose another path for a fact without changing the list of places
    pub(crate) fn revise_paths(
        &mut self,
        mut revise: impl FnMut(crate::graph::Fact, &mut [Witness]),
    ) {
        use crate::graph::Fact;
        for finding in &mut self.findings {
            let fact = match finding.violation {
                Violation::ForbiddenService { service } => Fact::Service(service),
                Violation::PotentialAllocation {} => Fact::MayAllocate,
                Violation::PotentialWait {} => Fact::MayWait,
                Violation::PotentialVariation {} => Fact::MayVary,
                Violation::Unknown { unknown } => Fact::Unknown(unknown),
            };
            revise(fact, &mut finding.evidence.witnesses);
        }
        for (fact, places) in [
            (Fact::MayExhaust, &mut self.exhaustion),
            (Fact::MayAllocate, &mut self.limits.requests),
            (Fact::MayCopy, &mut self.limits.copies),
            (Fact::NewBudget, &mut self.limits.budgets),
        ] {
            if let Some(places) = places {
                revise(fact, &mut places.witnesses);
            }
        }
    }
}
