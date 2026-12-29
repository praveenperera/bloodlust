//! Source contracts justified by one build
//!
//! The zero-allocation check uses `no_alloc(static)` so it covers exactly the
//! static scope, including in a generic function. Positive request budgets add
//! a runtime guard. A passing verdict alone cannot confirm their numeric bound.
//! The report contains no byte, step, stack, panic or predicate evidence.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{
    BodyFacts, FactsBuild, FactsReport,
    compare::{JudgeAgain, same_build},
};
use crate::{
    graph::{SourceLocation, Unknown, UnknownDimension, UnknownReason},
    policy::{AllocationLimits, AllocationPolicy, Conditions, Contract, RootPath, RunId},
    quantities::{Count, Quantities},
    report::{CheckScope, DriverReport, RULES_VERSION, Verdict},
};

/// Driver evidence for proposals made from the accompanying facts
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Judgments {
    /// Functions already annotated in the source
    pub declared: BTreeSet<RootPath>,
    /// Functions written by a macro, where the source has no place for an attribute
    pub generated: BTreeSet<RootPath>,
    /// Proposed guards that the function form does not allow
    pub unsupported: BTreeMap<RootPath, String>,
    /// Ordinary source judgments, including every failing proposal
    pub checked: DriverReport,
}

/// Whether a path matches a complete function name or module prefix
pub fn matches_filter(path: &RootPath, filter: &RootPath) -> bool {
    path.as_str()
        .strip_prefix(filter.as_str())
        .is_some_and(|tail| tail.is_empty() || tail.starts_with("::") || tail.starts_with('<'))
}

/// A source restriction that the report can support
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Clause {
    /// Required list of services
    Effects,
    /// Static zero or a request budget
    Allocation,
    /// Logical copies
    Copies,
    /// Absence of waiting
    NoBlock,
    /// Absence of listed sources of variation
    Deterministic,
}

/// Why a clause was left out
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Omission {
    /// The checker lacks a fact in this dimension
    Unknown(Unknown),
    /// The operation that would be forbidden is possible
    Possible,
    /// Missing control-flow evidence
    MissingCount(UnknownReason),
    /// A cycle can add more events
    Repeated,
    /// The count exceeds the largest supported limit
    Overflow,
}

/// No source clause can stand without the mandatory list of services
#[derive(Debug, PartialEq, Eq)]
pub struct Unavailable<'a> {
    /// Function as written
    pub path: &'a RootPath,
    /// Missing service evidence
    pub reason: Unknown,
}

/// A candidate that has yet to pass the source checks
#[derive(Debug)]
pub struct Proposal<'a> {
    build: &'a FactsBuild,
    body: &'a BodyFacts,
    contract: Contract,
    omitted: BTreeMap<Clause, Omission>,
    conditional: BTreeSet<Clause>,
}

/// A candidate accompanied by a successful check of this exact contract
#[derive(Debug)]
pub struct Confirmed<'a> {
    proposal: Proposal<'a>,
    run: RunId,
}

impl<'a> Confirmed<'a> {
    /// Contract and its original evidence
    pub fn proposal(&self) -> &Proposal<'a> {
        &self.proposal
    }

    /// Check that confirmed the contract
    pub fn run(&self) -> &RunId {
        &self.run
    }
}

/// Why a checker report does not confirm this proposal
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfirmationError {
    /// Different build identity
    #[error(transparent)]
    Build(#[from] JudgeAgain),
    /// The checker did not judge this function
    #[error("missing function")]
    Missing,
    /// The checker judged a different contract or caller boundary
    #[error("different contract or caller boundary")]
    Mismatch,
    /// The contract failed a check
    #[error("contract did not pass")]
    Failed,
    /// A runtime-only budget also needs evidence for the proposed count
    #[error("allocation count was not established within the proposed limit")]
    Budget,
}

impl<'a> Proposal<'a> {
    /// Function as written
    pub fn path(&self) -> &RootPath {
        &self.body.key.path
    }

    /// Definition position
    pub fn source(&self) -> Option<&SourceLocation> {
        self.body.source.as_ref()
    }

    /// Clauses for the checker's ordinary contract check
    pub fn contract(&self) -> &Contract {
        &self.contract
    }

    /// Attribute to paste on the function
    pub fn attribute(&self) -> String {
        format!("#[bloodlust::contract({})]", self.contract)
    }

    /// Clauses without enough evidence or contradicted by a reachable operation
    pub fn omitted(&self) -> &BTreeMap<Clause, Omission> {
        &self.omitted
    }

    /// Present clauses whose guarantees exclude operations selected by the caller
    pub fn conditional(&self) -> &BTreeSet<Clause> {
        &self.conditional
    }

    /// Attach the result of checking the proposed attribute
    ///
    /// `checked` must come from the source that the facts describe, with at most the attribute
    /// added. A report does not identify its source, so an older one can confirm an outdated
    /// proposal. For facts and a check from one run, compare their run IDs first
    ///
    /// # Errors
    ///
    /// Requires the same build, path, contract, caller scope and a passing check,
    /// including a finite prefix count within any positive allocation budget
    pub fn confirm(self, checked: &DriverReport) -> Result<Confirmed<'a>, ConfirmationError> {
        let build = checked.build();
        same_build(
            self.build,
            &FactsBuild {
                package: build.package.clone(),
                target: build.target.clone(),
                compiler_commit: build.compiler_commit.clone(),
                host: build.host.clone(),
                features: build.features.clone(),
                profile: build.profile,
                rules_version: RULES_VERSION,
            },
        )?;
        let root = checked
            .roots()
            .iter()
            .find(|r| r.path() == self.path())
            .ok_or(ConfirmationError::Missing)?;
        if root.declared() != self.contract() || root.scope() != &self.body.scope {
            return Err(ConfirmationError::Mismatch);
        }
        if root.verdict() != Verdict::Pass {
            return Err(ConfirmationError::Failed);
        }
        if let AllocationPolicy::Limited(limits) = self.contract.allocation {
            let Quantities::Checked { prefixes, .. } = root.bounds() else {
                return Err(ConfirmationError::Budget);
            };
            if !matches!(prefixes.allocations, Count::Finite { maximum } if Some(maximum) <= limits.allocations())
            {
                return Err(ConfirmationError::Budget);
            }
        }
        Ok(Confirmed {
            proposal: self,
            run: build.run_id.clone(),
        })
    }
}

/// One unconfirmed suggestion or reason per function with facts, excluding closures and instances
pub fn suggest(
    report: &FactsReport,
) -> impl Iterator<Item = Result<Proposal<'_>, Unavailable<'_>>> {
    proposals(report, |_| true)
}

/// Proposals for definitions selected by path
pub fn proposals(
    report: &FactsReport,
    selected: impl Fn(&RootPath) -> bool,
) -> impl Iterator<Item = Result<Proposal<'_>, Unavailable<'_>>> {
    report
        .bodies()
        .iter()
        .filter(move |b| b.key.is_definition() && selected(&b.key.path))
        .map(|body| propose(report.build(), body))
}

fn limit(count: &Count) -> Result<u64, Omission> {
    match count {
        Count::Finite { maximum } => Ok(*maximum),
        Count::Repeated { .. } => Err(Omission::Repeated),
        Count::Overflow {} => Err(Omission::Overflow),
        Count::Unknown { reason, .. } => Err(Omission::MissingCount(*reason)),
    }
}

fn propose<'a>(
    build: &'a FactsBuild,
    body: &'a BodyFacts,
) -> Result<Proposal<'a>, Unavailable<'a>> {
    let summary = &body.inferred;
    let known = |dimension| match summary
        .unknowns
        .iter()
        .find(|u| u.dimension == dimension || u.dimension == UnknownDimension::All)
    {
        Some(&unknown) => Err(unknown),
        None => Ok(()),
    };
    known(UnknownDimension::Effects).map_err(|reason| Unavailable {
        path: &body.key.path,
        reason,
    })?;
    let mut omitted = BTreeMap::new();
    let allocation = known(UnknownDimension::Allocation)
        .map_err(Omission::Unknown)
        .and_then(|()| {
            if !summary.may_allocate {
                return Ok(AllocationPolicy::StaticOnly);
            }
            // even a numeric zero would trigger a static check that this body fails
            let maximum = limit(&body.counts.allocations)?;
            if maximum == 0 {
                return Err(Omission::Possible);
            }
            Ok(AllocationPolicy::Limited(
                AllocationLimits::new(Some(maximum), None).expect("request limit present"),
            ))
        })
        .unwrap_or_else(|why| {
            omitted.insert(Clause::Allocation, why);
            AllocationPolicy::Unlimited
        });
    let copies = match limit(&body.counts.copies) {
        Ok(maximum) => Some(maximum),
        Err(why) => {
            omitted.insert(Clause::Copies, why);
            None
        }
    };
    let mut absent = |clause, dimension, possible| {
        if let Err(unknown) = known(dimension) {
            omitted.insert(clause, Omission::Unknown(unknown));
        } else if possible {
            omitted.insert(clause, Omission::Possible);
        } else {
            return true;
        }
        false
    };
    let contract = Contract {
        conditions: Conditions::None,
        effects: summary.effects,
        allocation,
        copies,
        no_block: absent(Clause::NoBlock, UnknownDimension::Waiting, summary.may_wait),
        deterministic: absent(
            Clause::Deterministic,
            UnknownDimension::Variation,
            summary.may_vary,
        ),
        steps: false,
        stack: None,
        no_panic: None,
    };
    let mut conditional = BTreeSet::new();
    if let CheckScope::Generic { through_caller } = &body.scope
        && !through_caller.is_empty()
    {
        conditional.insert(Clause::Effects);
        conditional
            .extend((allocation == AllocationPolicy::StaticOnly).then_some(Clause::Allocation));
        conditional.extend(contract.no_block.then_some(Clause::NoBlock));
        conditional.extend(contract.deterministic.then_some(Clause::Deterministic));
    }
    Ok(Proposal {
        build,
        body,
        contract,
        omitted,
        conditional,
    })
}
