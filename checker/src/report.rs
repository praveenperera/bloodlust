//! Findings, verdicts and the records exchanged between the command and the driver

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
#[cfg(verus_only)]
use vstd::{prelude::*, std_specs::iter::IteratorSpec};

#[cfg(verus_only)]
use crate::{
    graph::proof::{
        comes_before, is_sound, is_sound_set, iterates, lemma_comes_next, lemma_visits_set,
        stored_sets_are_sound, violation_order, visits_set,
    },
    policy,
};
use crate::{
    graph::{EdgeKind, EdgePath, Owner, SourceLocation, Unknown, UnknownDimension},
    policy::{
        CompilerCommit, Contract, FeatureSet, HostTriple, MustFinish, PackageName, Profile,
        RootPath, RuleId, RunId, Service, ServiceSet, Target, Watch, present,
    },
};

mod checks;
mod duties;
#[cfg(verus_only)]
pub mod proof;
mod stored;

pub use checks::{Basis, Check, Clause, Outcome};
pub use duties::{LostValue, ObligationOutcome, Obligations, OpenObligation};

#[cfg(verus_only)]
verus! {
    broadcast use {
        vstd::std_specs::btree::group_btree_axioms,
        vstd::set::group_set_lemmas,
    };
}

/// Version of [`DriverRequest`], [`DriverReport`] and [`CheckReport`]
#[cfg_attr(verus_only, verus_verify)]
pub const REPORT_SCHEMA: u32 = 5;

/// Version of the classification rules, raised whenever a rule changes meaning
#[cfg_attr(verus_only, verus_verify)]
pub const RULES_VERSION: u32 = 11;

/// Environment variable with the path of the [`DriverRequest`] file
pub const REQUEST_ENV: &str = "BLOODLUST_DRIVER_REQUEST";

/// Environment variable that makes `#[contract]` emit markers when its value is `1`
pub const EMIT_MARKERS_ENV: &str = "BLOODLUST_EMIT_MARKERS";

/// Stable identity of a diagnostic
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
#[cfg_attr(verus_only, derive(StructuralEq))]
pub enum DiagnosticCode {
    /// A root can reach a service it does not declare
    #[serde(rename = "BL101")]
    ForbiddenService,
    /// A root with a zero limit can reach an allocation
    #[serde(rename = "BL102")]
    PotentialAllocation,
    /// A value that must be finished can be dropped or given away for good
    #[serde(rename = "BL103")]
    LostObligation,
    /// A copy limit can be exceeded
    #[serde(rename = "BL104")]
    CopyLimit,
    /// A cycle can run without a successful charge
    #[serde(rename = "BL105")]
    UnmeteredCycle,
    /// A new step budget can be created
    #[serde(rename = "BL106")]
    FreshBudget,
    /// A root that must not block can wait
    #[serde(rename = "BL107")]
    PotentialWait,
    /// A deterministic root can reach a listed source of variation
    #[serde(rename = "BL108")]
    PotentialVariation,
    /// The bound of a function in the executable is larger than its stack limit
    #[serde(rename = "BL109")]
    StackLimit,
    /// A function in the executable can start a panic
    #[serde(rename = "BL110")]
    PotentialPanic,
    /// A request limit without a guard can be exceeded
    #[serde(rename = "BL111")]
    RequestLimit,
    /// A relevant call or fact could not be resolved
    #[serde(rename = "BL201")]
    UnresolvedCall,
    /// A relevant form is outside the supported set
    #[serde(rename = "BL202")]
    UnsupportedForm,
    /// An expected root was not found
    #[serde(rename = "BL301")]
    MissingCoverage,
    /// A root was found that nobody reviewed
    #[serde(rename = "BL302")]
    UnexpectedRoot,
    /// A root carries another policy than the reviewed one
    #[serde(rename = "BL303")]
    ChangedPolicy,
    /// The crate-wide check follows other values than the reviewed ones
    #[serde(rename = "BL304")]
    ChangedWatch,
}

impl DiagnosticCode {
    /// Returns the code as shown to users
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ForbiddenService => "BL101",
            Self::PotentialAllocation => "BL102",
            Self::LostObligation => "BL103",
            Self::CopyLimit => "BL104",
            Self::UnmeteredCycle => "BL105",
            Self::FreshBudget => "BL106",
            Self::PotentialWait => "BL107",
            Self::PotentialVariation => "BL108",
            Self::StackLimit => "BL109",
            Self::PotentialPanic => "BL110",
            Self::RequestLimit => "BL111",
            Self::UnresolvedCall => "BL201",
            Self::UnsupportedForm => "BL202",
            Self::MissingCoverage => "BL301",
            Self::UnexpectedRoot => "BL302",
            Self::ChangedPolicy => "BL303",
            Self::ChangedWatch => "BL304",
        }
    }
}

/// Everything a root can do, as far as the analysis established
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Inferred {
    /// Services the root can use
    pub effects: ServiceSet,
    /// Whether the root can request heap storage
    pub may_allocate: bool,
    /// Whether the root can wait for a lock, another thread, a timer or I/O
    pub may_wait: bool,
    /// Whether the root can reach a listed source of variation
    pub may_vary: bool,
    /// Facts that are missing, whether or not the contract depends on them
    pub unknowns: BTreeSet<Unknown>,
}

// the variant without data is braced because serde ignores unknown fields on tagged unit variants

/// Reason a root does not pass
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Violation {
    /// The root can use an undeclared service
    ForbiddenService {
        /// The undeclared service
        service: Service,
    },
    /// The root has a zero limit and can allocate
    PotentialAllocation {},
    /// The root must not block and can wait
    PotentialWait {},
    /// The root is declared deterministic and can reach a listed source of variation
    PotentialVariation {},
    /// A fact that the contract depends on is missing
    Unknown {
        /// The missing fact
        unknown: Unknown,
    },
}

#[cfg_attr(verus_only, verus_verify)]
impl Violation {
    /// Returns the diagnostic code
    pub const fn code(self) -> DiagnosticCode {
        match self {
            Self::ForbiddenService { .. } => DiagnosticCode::ForbiddenService,
            Self::PotentialAllocation {} => DiagnosticCode::PotentialAllocation,
            Self::PotentialWait {} => DiagnosticCode::PotentialWait,
            Self::PotentialVariation {} => DiagnosticCode::PotentialVariation,
            Self::Unknown { unknown } => unknown.reason.code(),
        }
    }

    /// Returns every reason `inferred` does not satisfy `declared`
    ///
    /// A missing service fact counts whenever source checks are requested. A
    /// missing allocation fact only counts when the checker enforces the limit, one about
    /// waiting only for `no_block`, and one about variation only for `deterministic`
    #[cfg_attr(verus_only, verus_spec(violations =>
        requires is_sound(*inferred),
        ensures
            is_sound_set(violations),
            forall|v: Self| #[trigger] violations@.contains(v)
                <==> proof::is_violation(*declared, *inferred, v),))]
    pub fn all(declared: &Contract, inferred: &Inferred) -> BTreeSet<Self> {
        let mode = declared.allocation.check_mode();
        let forbids_allocation = mode.checks_zero();
        let needs_facts = mode.needs_facts();

        let mut violations = BTreeSet::new();
        #[cfg(verus_only)]
        proof! {
            violation_order();
            policy::proof::lemma_all_services();
        }
        if !declared.checks_source() {
            return violations;
        }
        let undeclared = inferred.effects.difference(declared.effects);
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            is_sound_set(violations),
            iter.seq() == Service::ALL@,
            forall|v: Self| #[trigger] violations@.contains(v) <==> match v {
                Self::ForbiddenService { service } => policy::proof::lists(undeclared, service)
                    && policy::proof::position(service) < iter.index(),
                _ => false,
            },
        ))]
        for service in Service::ALL {
            #[cfg(verus_only)]
            proof! { policy::proof::lemma_position(iter.index() as int); }
            if undeclared.contains(service) {
                violations.insert(Self::ForbiddenService { service });
            }
        }
        if forbids_allocation && inferred.may_allocate {
            violations.insert(Self::PotentialAllocation {});
        }
        if declared.no_block && inferred.may_wait {
            violations.insert(Self::PotentialWait {});
        }
        if declared.deterministic && inferred.may_vary {
            violations.insert(Self::PotentialVariation {});
        }

        let unknowns = inferred.unknowns.iter();
        #[cfg(verus_only)]
        proof! { lemma_visits_set(unknowns.remaining(), inferred.unknowns@); }
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            is_sound_set(violations),
            forbids_allocation == policy::proof::is_zero(declared.allocation),
            needs_facts == policy::proof::needs_facts(declared.allocation),
            visits_set(iter.seq(), inferred.unknowns@),
            forall|v: Self| #[trigger] violations@.contains(v) <==> match v {
                Self::ForbiddenService { service } => policy::proof::lists(undeclared, service),
                Self::PotentialAllocation {} => forbids_allocation && inferred.may_allocate,
                Self::PotentialWait {} => declared.no_block && inferred.may_wait,
                Self::PotentialVariation {} => declared.deterministic && inferred.may_vary,
                Self::Unknown { unknown } => (match unknown.dimension {
                    UnknownDimension::Effects | UnknownDimension::All => true,
                    UnknownDimension::Allocation => needs_facts,
                    UnknownDimension::Waiting => declared.no_block,
                    UnknownDimension::Variation => declared.deterministic,
                }) && comes_before(iter.seq(), iter.index() as int, unknown),
            },
        ))]
        for unknown in unknowns {
            #[cfg(verus_only)]
            proof! { lemma_comes_next(iter.seq(), iter.index() as int); }
            let is_relevant = match unknown.dimension {
                UnknownDimension::Effects | UnknownDimension::All => true,
                UnknownDimension::Allocation => needs_facts,
                UnknownDimension::Waiting => declared.no_block,
                UnknownDimension::Variation => declared.deterministic,
            };
            if is_relevant {
                violations.insert(Self::Unknown { unknown: *unknown });
            }
        }

        violations
    }
}

/// One call on the path from a root to a fact
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct WitnessStep {
    /// Called function as shown to a user
    pub callee: String,
    /// Origin of the callee, independent of the names of its concrete type arguments
    pub owner: Owner,
    /// How control passes to it
    pub kind: EdgeKind,
    /// Ordinary or cleanup path
    pub path: EdgePath,
    /// Call site, or `null` in generated code without a source position
    pub site: Option<SourceLocation>,
}

/// A path through one place in the checked crate
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Witness {
    /// Index of the call to change in `steps`, or `steps.len()` for the final operation
    pub place: usize,
    /// Calls after the root, empty when the root body itself is the source
    pub steps: Vec<WitnessStep>,
    /// Operation at the end of the path, such as `std::time::Instant::now`
    pub operation: String,
    /// Rule that classified it, when one did
    pub rule: Option<RuleId>,
    /// Where it happens, or `null` without a source position
    pub site: Option<SourceLocation>,
}

impl Witness {
    /// Returns the call or operation to change, and its position when available
    pub fn at_place(&self) -> (&str, Option<&SourceLocation>) {
        match self.steps.get(self.place) {
            Some(step) => (&step.callee, step.site.as_ref()),
            None => (&self.operation, self.site.as_ref()),
        }
    }
}

/// Proof that a root can reach a fact
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "EvidenceWire", into = "EvidenceWire")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Evidence {
    sources: NonZeroU64,
    witnesses: Vec<Witness>,
}

#[cfg_attr(verus_only, verus_verify)]
impl Evidence {
    /// Combines the exact number of places with a path through each one
    ///
    /// # Errors
    ///
    /// Fails when the count or a place index disagrees with the paths
    #[cfg_attr(verus_only, verus_spec(built => ensures
        (0 < witnesses@.len() && witnesses@.len() == sources@
            && (forall|i: int| 0 <= i < witnesses@.len() ==> (#[trigger] witnesses@[i]).place <= witnesses@[i].steps@.len())) ==> built is Ok,
        built is Ok ==> built->Ok_0.paths() == witnesses@ && witnesses@.len() > 0 && built->Ok_0.total() == sources@))]
    pub fn new(sources: NonZeroU64, witnesses: Vec<Witness>) -> Result<Self, ReportError> {
        let count = witnesses.len();
        if count as u64 != sources.get() {
            return Err(ReportError::WitnessCount { count, sources });
        }

        for witness in &witnesses {
            if witness.place > witness.steps.len() {
                return Err(ReportError::InvalidPlace);
            }
        }
        Ok(Self { sources, witnesses })
    }

    /// Returns the exact number of places in the checked crate
    pub const fn sources(&self) -> NonZeroU64 {
        self.sources
    }

    /// Returns one path through each distinct place
    pub fn witnesses(&self) -> &[Witness] {
        &self.witnesses
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceWire {
    omitted: u64,
    sources: NonZeroU64,
    witnesses: Vec<Witness>,
}

impl From<Evidence> for EvidenceWire {
    fn from(evidence: Evidence) -> Self {
        Self {
            omitted: 0,
            sources: evidence.sources,
            witnesses: evidence.witnesses,
        }
    }
}

impl TryFrom<EvidenceWire> for Evidence {
    type Error = ReportError;

    fn try_from(wire: EvidenceWire) -> Result<Self, Self::Error> {
        let evidence = Self::new(wire.sources, wire.witnesses)?;
        if wire.omitted != 0 {
            return Err(ReportError::WrongOmissions);
        }
        Ok(evidence)
    }
}

/// Violation with its evidence
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Finding {
    violation: Violation,
    evidence: Evidence,
}

#[cfg_attr(verus_only, verus_verify)]
impl Finding {
    /// Combines what is wrong with where it happens
    #[cfg_attr(verus_only, verus_spec(finding => ensures finding.about() == violation, finding.proof() == evidence))]
    pub const fn new(violation: Violation, evidence: Evidence) -> Self {
        Self {
            violation,
            evidence,
        }
    }

    /// Returns what is wrong
    pub const fn violation(&self) -> Violation {
        self.violation
    }

    /// Returns where it happens
    pub const fn evidence(&self) -> &Evidence {
        &self.evidence
    }

    /// Returns the exact number of places in the checked crate
    pub const fn sources(&self) -> NonZeroU64 {
        self.evidence.sources()
    }

    /// Returns one path through each distinct place
    pub fn witnesses(&self) -> &[Witness] {
        self.evidence.witnesses()
    }
}

/// Whether a root or a whole target satisfies its contracts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Verdict {
    /// Only executable conditions were requested
    #[serde(rename = "run-time-only")]
    RunTimeOnly,
    /// No violation and no relevant missing fact
    Pass,
    /// At least one finding
    Fail,
}

/// Work selected by the caller of a generic function
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum CallerOperation {
    /// Method supplied by the root's bounds or the bounds of a caller's associated type
    Call(String),
    /// Destructor of a type parameter or a caller's associated type
    Drop(String),
}

/// Boundary of the service and static zero-allocation checks
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum CheckScope {
    /// Dispatch includes the implementations selected by concrete types
    Concrete {},
    /// The static check excludes the listed operations, the run-time budget includes them
    Generic {
        /// Distinct operations that still require a concrete caller
        through_caller: BTreeSet<CallerOperation>,
    },
}

/// Places behind the limits that control flow judges, looked up only for a contract that has them
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(verus_only, verus_verify, verifier::external_derive(Default))]
pub struct LimitPlaces {
    /// Where a heap request can happen
    pub requests: Option<Evidence>,
    /// Where a logical copy can happen
    pub copies: Option<Evidence>,
    /// Where a step budget is created
    pub budgets: Option<Evidence>,
}

#[cfg_attr(verus_only, verus_verify)]
impl LimitPlaces {
    /// Keeps what the findings need, or nothing when one of them would name no place
    #[cfg_attr(verus_only, verus_spec(kept => ensures
        kept is Some <==> self.explains(findings),
        kept matches Some(places) ==> places == self.needed(findings),
    ))]
    fn keep(self, findings: crate::quantities::BoundFindings) -> Option<Self> {
        let requests = if let Some(DiagnosticCode::RequestLimit) = findings.requests {
            Some(self.requests?)
        } else {
            None
        };
        let copies = if let Some(DiagnosticCode::CopyLimit) = findings.copies {
            Some(self.copies?)
        } else {
            None
        };
        let budgets = if findings.creation.is_some() {
            Some(self.budgets?)
        } else {
            None
        };

        Some(Self {
            requests,
            copies,
            budgets,
        })
    }
}

/// Judged root
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "stored::Root", into = "stored::Root")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct RootReport {
    bounds: crate::quantities::Quantities,
    path: RootPath,
    scope: CheckScope,
    declared: Contract,
    inferred: Inferred,
    rule_hits: BTreeMap<RuleId, NonZeroU64>,
    findings: Vec<Finding>,
    exhaustion: Option<Evidence>,
    limits: LimitPlaces,
}

#[cfg_attr(verus_only, verus_verify)]
impl RootReport {
    /// Attaches the control flow results for this instance
    ///
    /// # Errors
    ///
    /// Fails when the counts break a limit and no place in the checked crate leads there. The
    /// places explain a verdict and never decide it, so this is no result at all
    #[cfg_attr(verus_only, verus_spec(attached => ensures
        attached is Ok <==> self.behind_limits().explains(bounds.required_findings(self.contract())),
        attached matches Ok(result) ==> {
            &&& result.contract() == self.contract()
            &&& result.facts() == self.facts()
            &&& result.all_findings() == self.all_findings()
            &&& result.exhausts() == self.exhausts()
            &&& result.quantities() == bounds
            &&& result.boundary() == self.boundary()
            &&& result.behind_limits() == self.behind_limits().needed(
                bounds.required_findings(self.contract()))
        },
    ))]
    pub fn with_bounds(
        mut self,
        bounds: crate::quantities::Quantities,
    ) -> Result<Self, ReportError> {
        let Some(limits) = self.limits.keep(bounds.findings(&self.declared)) else {
            return Err(ReportError::MissingPlaces(self.path));
        };
        self.limits = limits;
        self.bounds = bounds;
        Ok(self)
    }

    /// Returns the static counts for this root
    #[cfg_attr(verus_only, verus_spec(result => ensures *result == self.quantities()))]
    pub fn bounds(&self) -> &crate::quantities::Quantities {
        &self.bounds
    }

    /// Builds a report whose findings explain exactly the violations of the contract
    ///
    /// # Errors
    ///
    /// Fails when `findings` misses, repeats or adds a violation
    #[cfg_attr(verus_only, verus_spec(built =>
        requires is_sound(inferred),
        ensures match built {
            Ok(report) => {
                &&& report.is_consistent()
                &&& report.boundary() is Concrete
                &&& report.contract() == declared
                &&& report.facts() == inferred
                &&& report.all_findings() == findings@
                &&& report.exhausts() == exhaustion
                &&& report.behind_limits() == limits
            },
            Err(_) => !proof::is_explained(declared, inferred, findings@),
        }))]
    pub fn new(
        path: RootPath,
        declared: Contract,
        inferred: Inferred,
        rule_hits: BTreeMap<RuleId, NonZeroU64>,
        findings: Vec<Finding>,
        exhaustion: Option<Evidence>,
        limits: LimitPlaces,
    ) -> Result<Self, ReportError> {
        let mut unexplained = Violation::all(&declared, &inferred);
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            is_sound_set(unexplained),
            iterates(iter.seq(), findings@),
            forall|v: Violation| #[trigger] unexplained@.contains(v)
                <==> proof::is_violation(declared, inferred, v)
                && !proof::is_found(findings@.take(iter.index() as int), v),
            forall|i: int| 0 <= i < iter.index() ==>
                proof::is_violation(declared, inferred, (#[trigger] findings@[i]).about()),
            forall|i: int, j: int| 0 <= i < j < iter.index() ==>
                (#[trigger] findings@[i]).about() != (#[trigger] findings@[j]).about(),
        ))]
        for finding in &findings {
            #[cfg(verus_only)]
            proof! { proof::lemma_found_next(findings@, iter.index() as int); }
            // a violation that is explained twice is already gone the second time
            if !unexplained.remove(&finding.violation) {
                return Err(ReportError::FindingsMismatch(path));
            }
        }
        #[cfg(verus_only)]
        proof! {
            assert(findings@.take(findings@.len() as int) == findings@);
            if !unexplained@.is_empty() {
                let v = choose|v: Violation| #[trigger] unexplained@.contains(v);
                assert(proof::is_violation(declared, inferred, v));
            }
        }
        if !unexplained.is_empty() {
            return Err(ReportError::FindingsMismatch(path));
        }
        #[cfg(verus_only)]
        proof! {
            assert forall|v: Violation| #[trigger] proof::is_violation(declared, inferred, v) implies
                proof::is_found(findings@, v) by {
                assert(!unexplained@.contains(v));
            }
        }

        Ok(Self {
            bounds: crate::quantities::Quantities::Unchecked {},
            path,
            scope: CheckScope::Concrete {},
            declared,
            inferred,
            rule_hits,
            findings,
            exhaustion,
            limits,
        })
    }

    /// Records the operations left to the caller during a generic walk
    #[cfg_attr(verus_only, verus_spec(updated => ensures
        updated == self.with_boundary(CheckScope::Generic { through_caller }),
        updated.is_consistent() == self.is_consistent(),
        updated.passes() == self.passes()))]
    pub fn with_caller(mut self, through_caller: BTreeSet<CallerOperation>) -> Self {
        self.scope = CheckScope::Generic { through_caller };
        self
    }

    /// Returns which work the static check includes
    #[cfg_attr(verus_only, verus_spec(scope => ensures *scope == self.boundary()))]
    pub const fn scope(&self) -> &CheckScope {
        &self.scope
    }

    /// Returns the path of the root
    pub const fn path(&self) -> &RootPath {
        &self.path
    }

    /// Returns the declaration found in the source
    pub const fn declared(&self) -> &Contract {
        &self.declared
    }

    /// Returns what the root can do
    pub const fn inferred(&self) -> &Inferred {
        &self.inferred
    }

    /// Returns how often each rule classified a reachable operation
    pub const fn rule_hits(&self) -> &BTreeMap<RuleId, NonZeroU64> {
        &self.rule_hits
    }

    /// Returns one finding per violation
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Returns where the root can end in the allocation error handler, which normally aborts
    ///
    /// It is no violation, and it holds for every allocator. Without an unknown in
    /// [`Self::inferred`], nothing means that a missing block always comes back as an error
    pub const fn exhaustion(&self) -> Option<&Evidence> {
        self.exhaustion.as_ref()
    }

    /// Returns the places behind the findings of [`Self::bounds`]
    ///
    /// Each finding about a request limit, a copy limit or a new budget has them once the bounds are attached.
    /// Before that they are only candidates, which a stored report leaves out
    pub const fn limit_places(&self) -> &LimitPlaces {
        &self.limits
    }

    /// Returns whether the root satisfies its contract
    #[cfg_attr(verus_only, verus_spec(verdict => ensures verdict == Verdict::Pass <==> self.passes(), verdict == Verdict::RunTimeOnly <==> self.contract().conditions is Only))]
    pub const fn verdict(&self) -> Verdict {
        if !self.declared.checks_source() {
            return Verdict::RunTimeOnly;
        }
        if self.findings.is_empty() && self.bounds.findings(&self.declared).is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        }
    }
}

/// Claims of a stored report that have to follow from its facts before anyone can use them
#[cfg_attr(verus_only, verus_verify)]
struct RootReportWire {
    bound_findings: crate::quantities::BoundFindings,
    bounds: crate::quantities::Quantities,
    path: RootPath,
    scope: CheckScope,
    declared: Contract,
    inferred: Inferred,
    rule_hits: BTreeMap<RuleId, NonZeroU64>,
    findings: Vec<Finding>,
    exhaustion: Option<Evidence>,
    limits: LimitPlaces,
    verdict: Verdict,
}

#[cfg_attr(verus_only, verus_verify)]
impl TryFrom<RootReportWire> for RootReport {
    type Error = ReportError;

    #[cfg_attr(verus_only, verus_spec(read =>
        ensures read matches Ok(report) ==> {
            &&& report.is_consistent()
            &&& report.boundary() == wire.boundary()
            &&& wire.matches_bounds(report)
            // a stored limit without any place to look at is refused
            &&& report.behind_limits().explains(report.quantities().required_findings(report.contract()))
            &&& wire.claims_pass() <==> report.passes()
        }))]
    fn try_from(wire: RootReportWire) -> Result<Self, Self::Error> {
        let verdict = wire.verdict;
        #[cfg(verus_only)]
        proof! { stored_sets_are_sound(wire.inferred); }
        let mut report = Self::new(
            wire.path,
            wire.declared,
            wire.inferred,
            wire.rule_hits,
            wire.findings,
            wire.exhaustion,
            wire.limits,
        )?
        .with_bounds(wire.bounds)?;
        if wire.bound_findings != report.bounds.findings(&report.declared)
            || verdict != report.verdict()
        {
            return Err(ReportError::DerivedFieldMismatch);
        }

        report.scope = wire.scope;
        Ok(report)
    }
}

/// Boundary that a passing result depends on
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Assumption {
    /// Panic machinery and hooks are outside the graph
    PanicMachinery,
    /// Process termination is outside the graph
    ProcessTermination,
    /// The global allocator uses no services, ends every request and copies only what it resizes
    AllocatorInternals,
    /// The bloodlust runtime itself was reviewed instead of analyzed
    MeterInstrumentation,
    /// The assembly honors its pure and memory options
    PureAssembly,
    /// `no_block` covers the waits that Rust code shows. It leaves out scheduling, page faults, the
    /// locks of the global allocator and of the C library, the panic hook and how long a loop runs
    UnseenWaits,
    /// `deterministic` covers the listed sources of variation, for the same build and the same input.
    /// It leaves out the end of the storage, the panic hook, unsafe code that breaks the rules of Rust
    /// and every other source
    UnlistedVariation,
}

/// Identity of one analyzed build
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct BuildIdentity {
    /// Run that the report belongs to
    pub run_id: RunId,
    /// Selected package
    pub package: PackageName,
    /// Selected target
    pub target: Target,
    /// Commit of the compiler that ran the analysis
    pub compiler_commit: CompilerCommit,
    /// Triple of the analyzed unit
    pub host: HostTriple,
    /// Features the compiler was given for the selected package
    pub features: FeatureSet,
    /// Cargo profile
    pub profile: Profile,
}

/// Size of the analyzed graph
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(verus_only, verus_verify)]
pub struct GraphSize {
    /// Number of nodes
    pub instances: u64,
    /// Number of edges
    pub edges: u64,
}

/// Complete result of the driver for the selected target
///
/// The target can have no contract at all. The command rejects that against the expectation file
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "DriverReportWire", into = "DriverReportWire")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct DriverReport {
    build: BuildIdentity,
    rules_version: u32,
    roots: Vec<RootReport>,
    assumptions: BTreeSet<Assumption>,
    size: GraphSize,
    obligations: Option<Obligations>,
}

#[cfg_attr(verus_only, verus_verify)]
impl DriverReport {
    /// Builds a report under the current [`RULES_VERSION`]
    ///
    /// # Errors
    ///
    /// Fails when two roots share a path
    #[cfg_attr(verus_only, verus_spec(built =>
        ensures built matches Ok(report) ==> {
            &&& report.all_roots() == roots@
            &&& report.crate_wide() == obligations
        }))]
    pub fn new(
        build: BuildIdentity,
        roots: Vec<RootReport>,
        assumptions: BTreeSet<Assumption>,
        size: GraphSize,
        obligations: Option<Obligations>,
    ) -> Result<Self, ReportError> {
        let mut paths = BTreeSet::new();
        for root in &roots {
            if !paths.insert(root.path()) {
                return Err(ReportError::DuplicateRoot(root.path().clone()));
            }
        }

        Ok(Self {
            build,
            rules_version: RULES_VERSION,
            roots,
            assumptions,
            size,
            obligations,
        })
    }

    /// Returns the analyzed build
    pub const fn build(&self) -> &BuildIdentity {
        &self.build
    }

    /// Returns the judged roots, without repeated paths
    pub fn roots(&self) -> &[RootReport] {
        &self.roots
    }

    /// Returns the boundaries that the result depends on
    pub const fn assumptions(&self) -> &BTreeSet<Assumption> {
        &self.assumptions
    }

    /// Returns the size of the graph
    pub const fn size(&self) -> GraphSize {
        self.size
    }

    /// Returns the result of the crate-wide check, or `None` when nothing asks for it
    pub const fn obligations(&self) -> Option<&Obligations> {
        self.obligations.as_ref()
    }

    /// Returns whether every source check passes and the crate loses no value that must be finished
    ///
    /// The result is run-time only when no contract requests a source check and the crate has no
    /// such value. An empty set of roots counts as a pass here
    #[cfg_attr(verus_only, verus_spec(verdict => ensures
        verdict == Verdict::Pass <==> self.passes(),
        verdict == Verdict::RunTimeOnly <==> !self.judges_source(),
    ))]
    pub fn verdict(&self) -> Verdict {
        let (is_kept, has_owner) = match &self.obligations {
            None => (true, false),
            Some(obligations) => (obligations.is_kept(), obligations.is_judged()),
        };
        if !is_kept || self.failed_roots() != 0 {
            Verdict::Fail
        } else if has_owner || self.has_source() {
            Verdict::Pass
        } else {
            Verdict::RunTimeOnly
        }
    }

    #[cfg_attr(verus_only, verus_spec(failed => ensures
        failed == 0 <==> proof::all_pass(self.all_roots(), self.all_roots().len() as int),))]
    fn failed_roots(&self) -> usize {
        let mut failed = 0;
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            iterates(iter.seq(), self.roots@),
            failed <= iter.index(),
            failed == 0 <==> proof::all_pass(self.roots@, iter.index() as int),
        ))]
        for root in &self.roots {
            if root.verdict() == Verdict::Fail {
                failed += 1;
            }
        }

        failed
    }

    #[cfg_attr(verus_only, verus_spec(any => ensures any == proof::has_source(self.roots@)))]
    fn has_source(&self) -> bool {
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            iterates(iter.seq(), self.roots@),
            forall|i:int| 0 <= i < iter.index() ==> (#[trigger] self.roots@[i]).contract().conditions is Only,
        ))]
        for root in &self.roots {
            if root.declared.checks_source() {
                return true;
            }
        }
        self.roots.is_empty()
    }

    fn stats(&self) -> StatsWire {
        StatsWire {
            instances: self.size.instances,
            edges: self.size.edges,
            roots: self.roots.len(),
            failed_roots: self.failed_roots(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
struct DriverReportWire {
    schema: u32,
    run_id: RunId,
    package: PackageName,
    target: Target,
    compiler_commit: CompilerCommit,
    host: HostTriple,
    features: FeatureSet,
    profile: Profile,
    rules_version: u32,
    roots: Vec<RootReport>,
    assumptions: BTreeSet<Assumption>,
    stats: StatsWire,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    obligations: Option<Obligations>,
    verdict: Verdict,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
struct StatsWire {
    instances: u64,
    edges: u64,
    roots: usize,
    failed_roots: usize,
}

impl From<DriverReport> for DriverReportWire {
    fn from(report: DriverReport) -> Self {
        let stats = report.stats();
        let verdict = report.verdict();
        let build = report.build;

        Self {
            schema: REPORT_SCHEMA,
            run_id: build.run_id,
            package: build.package,
            target: build.target,
            compiler_commit: build.compiler_commit,
            host: build.host,
            features: build.features,
            profile: build.profile,
            rules_version: report.rules_version,
            roots: report.roots,
            assumptions: report.assumptions,
            stats,
            obligations: report.obligations,
            verdict,
        }
    }
}

#[cfg_attr(verus_only, verus_verify)]
impl TryFrom<DriverReportWire> for DriverReport {
    type Error = ReportError;

    #[cfg_attr(verus_only, verus_spec(read =>
        ensures read matches Ok(report) ==> {
            &&& report.all_roots() == wire.all_roots()
            &&& wire.claims_pass() <==> report.passes()
        }))]
    fn try_from(wire: DriverReportWire) -> Result<Self, Self::Error> {
        if wire.schema != REPORT_SCHEMA {
            return Err(ReportError::Schema(wire.schema));
        }
        if wire.rules_version != RULES_VERSION {
            return Err(ReportError::RulesVersion(wire.rules_version));
        }

        let build = BuildIdentity {
            run_id: wire.run_id,
            package: wire.package,
            target: wire.target,
            compiler_commit: wire.compiler_commit,
            host: wire.host,
            features: wire.features,
            profile: wire.profile,
        };
        let size = GraphSize {
            instances: wire.stats.instances,
            edges: wire.stats.edges,
        };
        let report = Self::new(build, wire.roots, wire.assumptions, size, wire.obligations)?;
        if wire.stats != report.stats() || wire.verdict != report.verdict() {
            return Err(ReportError::DerivedFieldMismatch);
        }

        Ok(report)
    }
}

/// Record that contradicts itself or uses another version
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Display),
    verifier::external_derive(Error)
)]
pub enum ReportError {
    /// A witness points past its operation
    #[error("place index is outside the path")]
    InvalidPlace,
    /// The number of omitted places disagrees with the evidence
    #[error("wrong number of omitted places")]
    WrongOmissions,
    /// The record has another version
    #[error("report schema {0} is not supported, expected {REPORT_SCHEMA}")]
    Schema(u32),
    /// The driver used other rules
    #[error("rules version {0} does not match this command, expected {RULES_VERSION}")]
    RulesVersion(u32),
    /// A root is judged twice
    #[error("root `{0}` is reported more than once")]
    DuplicateRoot(RootPath),
    /// The findings do not follow from the declared and inferred facts
    #[error("the findings of root `{0}` do not match its facts")]
    FindingsMismatch(RootPath),
    /// A limit is broken without a place that leads to the cause
    #[error("no place explains the broken limit of root `{0}`")]
    MissingPlaces(RootPath),
    /// The evidence of a finding is missing or excessive
    #[error("invalid witness count {count} for a place count of {sources}")]
    WitnessCount {
        /// Number of witnesses
        count: usize,
        /// Exact number of places
        sources: NonZeroU64,
    },
    /// A diagnostic code belongs to another violation
    #[error("diagnostic code {0} does not match its violation")]
    WrongCode(&'static str),
    /// A stored verdict, check or count disagrees with the data it summarizes
    #[error("a derived field does not match the data it summarizes")]
    DerivedFieldMismatch,
}

/// Instructions from the command to every driver process of one run
///
/// The file is named by [`REQUEST_ENV`]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "DriverRequestWire", into = "DriverRequestWire")]
pub struct DriverRequest {
    /// Identity to copy into the report
    pub run_id: RunId,
    /// Absolute path that the driver creates, failing when it already exists
    pub report_path: PathBuf,
    /// Selected package
    pub package: PackageName,
    /// Selected target
    pub target: Target,
    /// Explicit triple passed to Cargo, which separates target units from host units
    pub host: HostTriple,
    /// Selected profile
    pub profile: Profile,
    /// What to compute for this unit
    pub task: DriverTask,
}

/// Analysis selected for a single compiler invocation
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverTask {
    /// Report every body without judging contracts
    Facts,
    /// Infer and judge proposed contracts in the same walk, for all paths if empty
    Suggest(BTreeSet<RootPath>),
    /// Judge the contracts and obligations selected for this unit
    Check {
        /// Types of the standard library that the manifest wants to have finished
        must_finish: BTreeSet<MustFinish>,
        /// A dependency can create a duty and hand it to code of this package
        can_receive_duty: bool,
        /// Sources to compare with a later build of the program
        program_part: Option<ProgramPart>,
    },
}

/// Crate whose check has to be compared with the later build of a program
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramPart {
    /// Directory of the manifest, which identifies a library that Cargo builds for the program only
    pub directory: PathBuf,
    /// Absolute path where the driver lists the [`SourceFiles`] of the crate
    pub sources_path: PathBuf,
}

/// Hashes of the files of one package that the compiler read for a crate, in sorted order
///
/// Files that a build script generated are left out, because they can name the directory of the build
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceFiles(pub Vec<String>);

/// Request that a driver cannot follow
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RequestError {
    /// The request has another version
    #[error("request schema {0} is not supported, expected {REPORT_SCHEMA}")]
    Schema(u32),
    /// Requests for facts cannot also select contract checks
    #[error("a facts request includes options for a contract check")]
    MixedTask,
    /// The report path depends on the working directory of the driver
    #[error("report path `{}` is not absolute", .0.display())]
    RelativeReportPath(PathBuf),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DriverRequestWire {
    schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suggest: Option<BTreeSet<RootPath>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    facts: bool,
    run_id: RunId,
    report_path: PathBuf,
    package: PackageName,
    target: Target,
    host: HostTriple,
    profile: Profile,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    must_finish: BTreeSet<MustFinish>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    can_receive_duty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    program_part: Option<ProgramPart>,
}

impl From<DriverRequest> for DriverRequestWire {
    fn from(request: DriverRequest) -> Self {
        let (facts, suggest, must_finish, can_receive_duty, program_part) = match request.task {
            DriverTask::Facts => (true, None, BTreeSet::new(), false, None),
            DriverTask::Suggest(paths) => (false, Some(paths), BTreeSet::new(), false, None),
            DriverTask::Check {
                must_finish,
                can_receive_duty,
                program_part,
            } => (false, None, must_finish, can_receive_duty, program_part),
        };
        Self {
            facts,
            suggest,
            schema: REPORT_SCHEMA,
            run_id: request.run_id,
            report_path: request.report_path,
            package: request.package,
            target: request.target,
            host: request.host,
            profile: request.profile,
            must_finish,
            can_receive_duty,
            program_part,
        }
    }
}

impl TryFrom<DriverRequestWire> for DriverRequest {
    type Error = RequestError;

    fn try_from(wire: DriverRequestWire) -> Result<Self, Self::Error> {
        if wire.schema != REPORT_SCHEMA {
            return Err(RequestError::Schema(wire.schema));
        }
        if !wire.report_path.is_absolute() {
            return Err(RequestError::RelativeReportPath(wire.report_path));
        }

        Ok(Self {
            run_id: wire.run_id,
            report_path: wire.report_path,
            package: wire.package,
            target: wire.target,
            host: wire.host,
            profile: wire.profile,
            task: if wire.facts || wire.suggest.is_some() {
                if !wire.must_finish.is_empty()
                    || wire.can_receive_duty
                    || wire.program_part.is_some()
                    || (wire.facts && wire.suggest.is_some())
                {
                    return Err(RequestError::MixedTask);
                }
                wire.suggest.map_or(DriverTask::Facts, DriverTask::Suggest)
            } else {
                DriverTask::Check {
                    must_finish: wire.must_finish,
                    can_receive_duty: wire.can_receive_duty,
                    program_part: wire.program_part,
                }
            },
        })
    }
}

/// Difference between the reviewed inventory and the discovered one
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", deny_unknown_fields)]
pub enum InventoryMismatch {
    /// A reviewed root was not found
    #[serde(rename = "BL301")]
    Missing {
        /// Path of the reviewed root
        path: RootPath,
    },
    /// A root was found that is not in the expectation file
    #[serde(rename = "BL302")]
    Unexpected {
        /// Path of the discovered root
        path: RootPath,
    },
    /// A root was found with another policy
    #[serde(rename = "BL303")]
    Changed {
        /// Path of the root
        path: RootPath,
        /// Reviewed policy
        expected: Contract,
        /// Policy in the source
        found: Contract,
    },
    /// The crate-wide check follows other values, or none at all
    #[serde(rename = "BL304")]
    Watch {
        /// Reviewed values, or `None` without the check
        expected: Option<Watch>,
        /// Values that this build follows, or `None` without the check
        found: Option<Watch>,
    },
}

impl InventoryMismatch {
    /// Returns the diagnostic code
    pub const fn code(&self) -> DiagnosticCode {
        match self {
            Self::Missing { .. } => DiagnosticCode::MissingCoverage,
            Self::Unexpected { .. } => DiagnosticCode::UnexpectedRoot,
            Self::Changed { .. } => DiagnosticCode::ChangedPolicy,
            Self::Watch { .. } => DiagnosticCode::ChangedWatch,
        }
    }
}

/// One or more differences between the reviewed inventory and the discovered one
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<InventoryMismatch>", into = "Vec<InventoryMismatch>")]
pub struct InventoryMismatches(Vec<InventoryMismatch>);

/// Mismatch list without a mismatch
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("an inventory mismatch needs at least one difference")]
pub struct NoMismatch;

impl InventoryMismatches {
    /// Returns the differences, never empty
    pub fn as_slice(&self) -> &[InventoryMismatch] {
        &self.0
    }
}

impl TryFrom<Vec<InventoryMismatch>> for InventoryMismatches {
    type Error = NoMismatch;

    fn try_from(mismatches: Vec<InventoryMismatch>) -> Result<Self, Self::Error> {
        if mismatches.is_empty() {
            Err(NoMismatch)
        } else {
            Ok(Self(mismatches))
        }
    }
}

impl From<InventoryMismatches> for Vec<InventoryMismatch> {
    fn from(mismatches: InventoryMismatches) -> Self {
        mismatches.0
    }
}

/// Rust compiler diagnostics from a failed build, in Cargo message order
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilerErrors {
    /// First errors, with at most five entries
    pub errors: Vec<CompilerError>,
    /// Additional errors omitted from the report
    pub remaining: usize,
}

/// One error reported by rustc
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilerError {
    /// Cargo package in which compilation failed
    pub package_id: String,
    /// Rust error code, when rustc supplies one
    pub code: Option<String>,
    /// Primary location, when the error refers to source text
    pub location: Option<SourceLocation>,
    /// Diagnostic text without terminal formatting
    pub message: String,
}

/// Content of the file written by `--json`
///
/// `result` separates a judged target from a run that never produced a judgment
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "kebab-case", deny_unknown_fields)]
pub enum CheckReport {
    /// The roots match the reviewed inventory and were judged
    Complete {
        /// Always [`REPORT_SCHEMA`]
        schema: ReportSchema,
        /// Judged target
        report: DriverReport,
    },
    /// The discovered roots differ from the reviewed inventory
    InventoryMismatch {
        /// Always [`REPORT_SCHEMA`]
        schema: ReportSchema,
        /// Every difference
        mismatches: InventoryMismatches,
        /// Evidence that the mismatches were derived from
        report: DriverReport,
    },
    /// Setup, compilation or the protocol failed
    ToolFailure {
        /// Always [`REPORT_SCHEMA`]
        schema: ReportSchema,
        /// Explanation for people
        message: String,
        /// Compiler errors when a build failed with diagnostics
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diagnostics: Option<CompilerErrors>,
    },
}

/// Version field that only accepts [`REPORT_SCHEMA`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct ReportSchema;

impl From<ReportSchema> for u32 {
    fn from(_: ReportSchema) -> Self {
        REPORT_SCHEMA
    }
}

impl TryFrom<u32> for ReportSchema {
    type Error = ReportError;

    fn try_from(schema: u32) -> Result<Self, Self::Error> {
        if schema == REPORT_SCHEMA {
            Ok(Self)
        } else {
            Err(ReportError::Schema(schema))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, from_str, from_value, json, to_value};

    use super::{CheckReport, DiagnosticCode, DriverReport, DriverRequest, Verdict};

    const GOLDEN: &str = include_str!("../tests/golden/driver-report-v5.json");

    /// Change to a report and the expected reason
    type Edit = (fn(&mut Value), &'static str);

    fn rejected(edit: fn(&mut Value), message: &str) {
        let mut value: Value = from_str(GOLDEN).unwrap();
        edit(&mut value);
        let error = from_value::<DriverReport>(value).unwrap_err().to_string();
        assert!(error.contains(message), "{error}");
    }

    #[test]
    fn golden_report_round_trips() {
        let original: Value = from_str(GOLDEN).unwrap();
        let report: DriverReport = from_str(GOLDEN).unwrap();
        let codes = report.roots()[0]
            .findings()
            .iter()
            .map(|finding| finding.violation().code())
            .collect::<Vec<_>>();

        assert_eq!(
            codes,
            [
                DiagnosticCode::ForbiddenService,
                DiagnosticCode::UnresolvedCall
            ]
        );
        assert_eq!(report.roots()[1].verdict(), Verdict::Pass);
        assert_eq!(report.roots()[0].exhaustion(), None);
        let exhaustion = report.roots()[1].exhaustion().unwrap();
        assert_eq!(exhaustion.sources().get(), 1);
        assert_eq!(report.verdict(), Verdict::Fail);
        assert_eq!(to_value(&report).unwrap(), original);
    }

    #[test]
    fn contradictory_reports_are_rejected() {
        rejected(
            |v| v["roots"][0]["scope"] = json!({"kind": "generic"}),
            "missing field `through_caller`",
        );
        rejected(
            |v| {
                v["roots"][0]["scope"] =
                    json!({"kind": "concrete", "through_caller": [{"drop":"T"}]})
            },
            "unknown field `through_caller`",
        );
        rejected(|v| v["schema"] = json!(1), "schema 1");
        rejected(|v| v["schema"] = json!(4), "schema 4");
        rejected(
            |v| v["roots"][1]["declared"]["clauses"] = json!([{"kind": "copies", "limit": 0}]),
            "derived field",
        );
        rejected(
            |v| v["roots"][1]["declared"]["clauses"] = json!([{"kind": "steps"}]),
            "derived field",
        );
        // a failing graph cannot hide a missing copy finding on the same root
        rejected(
            |v| v["roots"][0]["declared"]["clauses"] = json!([{"kind": "copies", "limit": 0}]),
            "derived field",
        );
        rejected(|v| v["rules_version"] = json!(2), "rules version 2");
        rejected(|v| v["rules_version"] = json!(4), "rules version 4");
        rejected(|v| v["rules_version"] = json!(5), "rules version 5");
        rejected(|v| v["rules_version"] = json!(6), "rules version 6");
        rejected(|v| v["rules_version"] = json!(8), "rules version 8");
        rejected(|v| v["rules_version"] = json!(9), "rules version 9");
        rejected(|v| v["rules_version"] = json!(10), "rules version 10");
        rejected(|v| v["rules_version"] = json!(12), "rules version 12");
        rejected(|v| v["verdict"] = json!("pass"), "derived field");
        rejected(|v| v["stats"]["roots"] = json!(3), "derived field");
        rejected(
            |v| v["roots"][0]["findings"] = json!([]),
            "do not match its facts",
        );
        rejected(
            |v| v["roots"][0]["findings"][0]["code"] = json!("BL102"),
            "BL102 does not match",
        );
        rejected(
            |v| v["roots"][0]["findings"][0]["witnesses"] = json!([]),
            "invalid witness count 0",
        );
        rejected(
            |v| v["roots"][1]["exhaustion"]["omitted"] = json!(1),
            "wrong number of omitted places",
        );
        rejected(
            |v| v["roots"][0]["findings"][0]["witnesses"][0]["place"] = json!(2),
            "place index is outside the path",
        );
        rejected(
            |v| v["roots"][0]["findings"][0]["sources"] = json!(2),
            "invalid witness count 1",
        );
        rejected(
            |v| v["roots"][1]["exhaustion"]["sources"] = json!(0),
            "nonzero",
        );
        rejected(
            |v| v["roots"][1]["exhaustion"]["witnesses"] = json!([]),
            "invalid witness count 0",
        );
        rejected(
            |v| {
                v["roots"][1].as_object_mut().unwrap().remove("exhaustion");
            },
            "missing field `exhaustion`",
        );
        rejected(
            |v| v["roots"][1]["path"] = json!("crate::draw"),
            "reported more than once",
        );
        rejected(|v| v["compiler_commit"] = json!("ac83"), "commit hash");
    }

    /// Golden report whose second root breaks both limits of its clauses
    fn beyond_limits() -> Value {
        let at = |line: u64| json!({"function": "crate::copy_frame", "site": {"file": "src/main.rs", "line": line, "column": 5}});
        let copies = json!({"kind": "finite", "maximum": 2});
        let none = json!({"kind": "finite", "maximum": 0});
        let counts = json!({"allocations": copies, "copies": copies, "relocations": none});
        let copy = |line| json!({"movement": {"kind": "copy", "buffer": "u8"}, "name": "alloc::slice::[]::to_vec", "path": [at(line)]});
        let place = |line, operation| json!({"place": 0, "steps": [], "operation": operation, "rule": null, "site": at(line)["site"]});
        let mut value: Value = from_str(GOLDEN).unwrap();
        let root = &mut value["roots"][1];
        root["declared"]["clauses"] = json!([{"kind": "copies", "limit": 1}, {"kind": "steps"}]);
        root["bounds"] = json!({
            "kind": "checked",
            "prefixes": counts,
            "returns": counts,
            "operations": [copy(8), copy(9)],
            "steps": {
                "coverage": {"kind": "unknown", "reason": "inline-assembly", "at": at(10), "cycles": []},
                "created": [[at(11)]],
                "library": [],
            },
        });
        let checks = root["checks"].as_array_mut().unwrap();
        checks.push(json!({"clause": "copies", "evidence": "source", "outcome": "finding"}));
        checks.push(json!({"clause": "steps", "evidence": "source", "outcome": "finding"}));
        root["findings"] = json!([
            {
                "code": "BL104", "violation": {"kind": "copy-limit"},
                "sources": 2, "omitted": 0,
                "witnesses": [place(8, "alloc::slice::[]::to_vec"), place(9, "alloc::slice::[]::to_vec")],
            },
            {
                "code": "BL106", "violation": {"kind": "fresh-budget"},
                "sources": 1, "omitted": 0,
                "witnesses": [place(11, "bloodlust::steps::Steps::new")],
            },
            {
                "code": "BL202",
                "violation": {"kind": "unknown-steps", "reason": "inline-assembly"},
                "paths": [[at(10)]],
            },
        ]);
        root["verdict"] = json!("fail");
        value["stats"]["failed_roots"] = json!(2);
        value
    }

    #[test]
    fn broken_limits_are_stored_as_findings() {
        let original = beyond_limits();
        let report: DriverReport = from_value(original.clone()).unwrap();
        assert_eq!(report.roots()[1].verdict(), Verdict::Fail);
        assert_eq!(to_value(&report).unwrap(), original);

        let edits: [Edit; 14] = [
            // a broken limit without any place is no result
            (|root| root["findings"] = json!([]), "no place explains"),
            (
                |root| {
                    root["findings"].as_array_mut().unwrap().remove(2);
                },
                "derived field",
            ),
            (
                |root| {
                    root["findings"].as_array_mut().unwrap().remove(1);
                },
                "no place explains",
            ),
            (
                // the counts are within the limit, so no place breaks it
                |root| root["declared"]["clauses"][0]["limit"] = json!(2),
                "derived field",
            ),
            (
                |root| root["checks"][2]["outcome"] = json!("pass"),
                "derived field",
            ),
            (
                |root| {
                    root["checks"].as_array_mut().unwrap().pop();
                },
                "derived field",
            ),
            (|root| root["verdict"] = json!("pass"), "derived field"),
            (
                |root| root["findings"][0]["witnesses"] = json!([]),
                "invalid witness count 0",
            ),
            (
                |root| root["findings"][0]["sources"] = json!(3),
                "invalid witness count 2",
            ),
            (
                |root| root["findings"][2]["paths"] = json!([]),
                "derived field",
            ),
            (
                |root| root["findings"][0]["code"] = json!("BL105"),
                "BL105 does not match",
            ),
            (
                |root| {
                    let again = root["findings"][0].clone();
                    root["findings"].as_array_mut().unwrap().push(again);
                },
                "derived field",
            ),
            (
                |root| root["findings"][0]["violation"] = json!({"kind": "copy-limit", "note": 1}),
                "did not match any variant",
            ),
            (
                // nobody counted the places
                |root| root["findings"][2]["sources"] = json!(1),
                "did not match any variant",
            ),
        ];
        for (edit, message) in edits {
            let mut value = beyond_limits();
            edit(&mut value["roots"][1]);
            let error = from_value::<DriverReport>(value).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn check_reports_need_a_version_and_a_difference() {
        let report: Value = from_str(GOLDEN).unwrap();
        let mismatch = json!({
            "result": "inventory-mismatch",
            "schema": 5,
            "mismatches": [{"code": "BL301", "path": "crate::draw"}],
            "report": report,
        });
        let parsed: CheckReport = from_value(mismatch.clone()).unwrap();
        assert_eq!(to_value(&parsed).unwrap(), mismatch);

        let mut empty = mismatch.clone();
        empty["mismatches"] = json!([]);
        let error = from_value::<CheckReport>(empty).unwrap_err().to_string();
        assert!(error.contains("at least one difference"), "{error}");

        let mut other = mismatch;
        other["schema"] = json!(1);
        let error = from_value::<CheckReport>(other).unwrap_err().to_string();
        assert!(error.contains("schema 1"), "{error}");
    }

    #[test]
    fn requests_need_an_absolute_report_path() {
        let request = json!({
            "schema": 5,
            "run_id": "0193-a",
            "report_path": "/tmp/run/report.json",
            "package": "frame-demo",
            "target": {"kind": "bin", "name": "frame-demo"},
            "host": "x86_64-unknown-linux-gnu",
            "profile": "release",
        });
        let parsed: DriverRequest = from_value(request.clone()).unwrap();
        assert_eq!(to_value(&parsed).unwrap(), request);

        let mut facts = request.clone();
        facts["facts"] = json!(true);
        let parsed: DriverRequest = from_value(facts.clone()).unwrap();
        assert_eq!(parsed.task, super::DriverTask::Facts);
        assert_eq!(to_value(parsed).unwrap(), facts);
        let mut suggest = request.clone();
        suggest["suggest"] = json!(["crate::draw"]);
        let parsed: DriverRequest = from_value(suggest.clone()).unwrap();
        assert!(matches!(&parsed.task, super::DriverTask::Suggest(paths) if paths.len() == 1));
        assert_eq!(to_value(parsed).unwrap(), suggest);
        suggest["facts"] = json!(true);
        assert!(from_value::<DriverRequest>(suggest).is_err());
        facts["can_receive_duty"] = json!(true);
        assert!(
            from_value::<DriverRequest>(facts)
                .unwrap_err()
                .to_string()
                .contains("facts request")
        );

        let mut relative = request;
        relative["report_path"] = json!("report.json");
        let error = from_value::<DriverRequest>(relative)
            .unwrap_err()
            .to_string();
        assert!(error.contains("not absolute"), "{error}");
    }
}
