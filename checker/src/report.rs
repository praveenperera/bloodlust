//! Findings, verdicts and the records exchanged between the command and the driver

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    graph::{EdgeKind, EdgePath, SourceLocation, Unknown, UnknownDimension},
    policy::{
        AllocationCheckMode, CompilerCommit, Contract, FeatureSet, HostTriple, PackageName,
        Profile, RootPath, RuleId, RunId, Service, ServiceSet, Target,
    },
};

/// Version of [`DriverRequest`], [`DriverReport`] and [`CheckReport`]
pub const REPORT_SCHEMA: u32 = 3;

/// Version of the classification rules, raised whenever a rule changes meaning
pub const RULES_VERSION: u32 = 4;

/// Environment variable with the path of the [`DriverRequest`] file
pub const REQUEST_ENV: &str = "BLOODLUST_DRIVER_REQUEST";

/// Environment variable that makes `#[contract]` emit markers when its value is `1`
pub const EMIT_MARKERS_ENV: &str = "BLOODLUST_EMIT_MARKERS";

/// Largest number of example paths stored per finding
pub const MAX_WITNESSES: usize = 3;

/// Stable identity of a diagnostic
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DiagnosticCode {
    /// A root can reach a service it does not declare
    #[serde(rename = "BL101")]
    ForbiddenService,
    /// A root with a zero limit can reach an allocation
    #[serde(rename = "BL102")]
    PotentialAllocation,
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
}

impl DiagnosticCode {
    /// Returns the code as shown to users
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ForbiddenService => "BL101",
            Self::PotentialAllocation => "BL102",
            Self::UnresolvedCall => "BL201",
            Self::UnsupportedForm => "BL202",
            Self::MissingCoverage => "BL301",
            Self::UnexpectedRoot => "BL302",
            Self::ChangedPolicy => "BL303",
        }
    }
}

/// Everything a root can do, as far as the analysis established
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inferred {
    /// Services the root can use
    pub effects: ServiceSet,
    /// Whether the root can request heap storage
    pub may_allocate: bool,
    /// Facts that are missing, whether or not the contract depends on them
    pub unknowns: BTreeSet<Unknown>,
}

// the variant without data is braced because serde ignores unknown fields on tagged unit variants

/// Reason a root does not pass
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Violation {
    /// The root can use an undeclared service
    ForbiddenService {
        /// The undeclared service
        service: Service,
    },
    /// The root has a zero limit and can allocate
    PotentialAllocation {},
    /// A fact that the contract depends on is missing
    Unknown {
        /// The missing fact
        unknown: Unknown,
    },
}

impl Violation {
    /// Returns the diagnostic code
    pub const fn code(self) -> DiagnosticCode {
        match self {
            Self::ForbiddenService { .. } => DiagnosticCode::ForbiddenService,
            Self::PotentialAllocation {} => DiagnosticCode::PotentialAllocation,
            Self::Unknown { unknown } => unknown.reason.code(),
        }
    }

    /// Returns every reason `inferred` does not satisfy `declared`
    ///
    /// A missing service fact always counts because every contract declares its services. A
    /// missing allocation fact only counts when a zero limit is checked statically
    pub fn all(declared: Contract, inferred: &Inferred) -> BTreeSet<Self> {
        let forbids_allocation =
            declared.allocation.check_mode() == AllocationCheckMode::StaticZeroAndRuntime;

        let services = inferred
            .effects
            .difference(declared.effects)
            .iter()
            .map(|service| Self::ForbiddenService { service });
        let allocation =
            (forbids_allocation && inferred.may_allocate).then_some(Self::PotentialAllocation {});
        let unknowns = inferred
            .unknowns
            .iter()
            .filter(|unknown| {
                forbids_allocation || unknown.dimension != UnknownDimension::Allocation
            })
            .map(|unknown| Self::Unknown { unknown: *unknown });

        services.chain(allocation).chain(unknowns).collect()
    }
}

/// One call on the path from a root to a fact
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WitnessStep {
    /// Called function as shown to a user
    pub callee: String,
    /// How control passes to it
    pub kind: EdgeKind,
    /// Ordinary or cleanup path
    pub path: EdgePath,
    /// Call site, or `null` in generated code without a source position
    pub site: Option<SourceLocation>,
}

/// Shortest path from a root to one source of a fact
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Witness {
    /// Calls after the root, empty when the root body itself is the source
    pub steps: Vec<WitnessStep>,
    /// Operation at the end of the path, such as `std::time::Instant::now`
    pub operation: String,
    /// Rule that classified it, when one did
    pub rule: Option<RuleId>,
    /// Where it happens, or `null` without a source position
    pub site: Option<SourceLocation>,
}

/// Proof that a root can reach a fact
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "EvidenceWire", into = "EvidenceWire")]
pub struct Evidence {
    sources: NonZeroU64,
    witnesses: Vec<Witness>,
}

impl Evidence {
    /// Combines the exact number of sources with some example paths
    ///
    /// # Errors
    ///
    /// Fails without a witness, or with more than [`MAX_WITNESSES`] or `sources` of them
    pub fn new(sources: NonZeroU64, witnesses: Vec<Witness>) -> Result<Self, ReportError> {
        let count = witnesses.len();
        if count == 0 || count > MAX_WITNESSES || count as u64 > sources.get() {
            return Err(ReportError::WitnessCount { count, sources });
        }

        Ok(Self { sources, witnesses })
    }

    /// Returns the exact number of reachable sources
    pub const fn sources(&self) -> NonZeroU64 {
        self.sources
    }

    /// Returns between one and [`MAX_WITNESSES`] example paths
    pub fn witnesses(&self) -> &[Witness] {
        &self.witnesses
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceWire {
    sources: NonZeroU64,
    witnesses: Vec<Witness>,
}

impl From<Evidence> for EvidenceWire {
    fn from(evidence: Evidence) -> Self {
        Self {
            sources: evidence.sources,
            witnesses: evidence.witnesses,
        }
    }
}

impl TryFrom<EvidenceWire> for Evidence {
    type Error = ReportError;

    fn try_from(wire: EvidenceWire) -> Result<Self, Self::Error> {
        Self::new(wire.sources, wire.witnesses)
    }
}

/// Violation with its evidence
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "FindingWire", into = "FindingWire")]
pub struct Finding {
    violation: Violation,
    evidence: Evidence,
}

impl Finding {
    /// Combines what is wrong with where it happens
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

    /// Returns the exact number of reachable sources
    pub const fn sources(&self) -> NonZeroU64 {
        self.evidence.sources()
    }

    /// Returns between one and [`MAX_WITNESSES`] example paths
    pub fn witnesses(&self) -> &[Witness] {
        self.evidence.witnesses()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FindingWire {
    code: DiagnosticCode,
    violation: Violation,
    sources: NonZeroU64,
    witnesses: Vec<Witness>,
}

impl From<Finding> for FindingWire {
    fn from(finding: Finding) -> Self {
        Self {
            code: finding.violation.code(),
            violation: finding.violation,
            sources: finding.evidence.sources,
            witnesses: finding.evidence.witnesses,
        }
    }
}

impl TryFrom<FindingWire> for Finding {
    type Error = ReportError;

    fn try_from(wire: FindingWire) -> Result<Self, Self::Error> {
        if wire.code != wire.violation.code() {
            return Err(ReportError::WrongCode(wire.code.as_str()));
        }

        Ok(Self::new(
            wire.violation,
            Evidence::new(wire.sources, wire.witnesses)?,
        ))
    }
}

/// Whether a root or a whole target satisfies its contracts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// No violation and no relevant missing fact
    Pass,
    /// At least one finding
    Fail,
}

/// Work selected by the caller of a generic function
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallerOperation {
    /// Method supplied by the root's bounds or the bounds of a caller's associated type
    Call(String),
    /// Destructor of a type parameter or a caller's associated type
    Drop(String),
}

/// Boundary of the static check, independent of the run-time budget
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum CheckScope {
    /// Dispatch includes the implementations selected by concrete types
    Concrete {},
    /// The static check excludes the listed operations, the run-time budget includes them
    Generic {
        /// Distinct operations that still require a concrete caller
        through_caller: BTreeSet<CallerOperation>,
    },
}

/// Judged root
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RootReportWire", into = "RootReportWire")]
pub struct RootReport {
    path: RootPath,
    scope: CheckScope,
    declared: Contract,
    inferred: Inferred,
    rule_hits: BTreeMap<RuleId, NonZeroU64>,
    findings: Vec<Finding>,
    exhaustion: Option<Evidence>,
}

impl RootReport {
    /// Builds a report whose findings explain exactly the violations of the contract
    ///
    /// # Errors
    ///
    /// Fails when `findings` misses, repeats or adds a violation
    pub fn new(
        path: RootPath,
        declared: Contract,
        inferred: Inferred,
        rule_hits: BTreeMap<RuleId, NonZeroU64>,
        findings: Vec<Finding>,
        exhaustion: Option<Evidence>,
    ) -> Result<Self, ReportError> {
        let explained = findings
            .iter()
            .map(Finding::violation)
            .collect::<BTreeSet<_>>();
        if explained.len() != findings.len() || explained != Violation::all(declared, &inferred) {
            return Err(ReportError::FindingsMismatch(path));
        }

        Ok(Self {
            path,
            scope: CheckScope::Concrete {},
            declared,
            inferred,
            rule_hits,
            findings,
            exhaustion,
        })
    }

    /// Records the operations left to the caller during a generic walk
    pub fn with_caller(mut self, through_caller: BTreeSet<CallerOperation>) -> Self {
        self.scope = CheckScope::Generic { through_caller };
        self
    }

    /// Returns which work the static check includes
    pub const fn scope(&self) -> &CheckScope {
        &self.scope
    }

    /// Returns the path of the root
    pub const fn path(&self) -> &RootPath {
        &self.path
    }

    /// Returns the declaration found in the source
    pub const fn declared(&self) -> Contract {
        self.declared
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

    /// Returns whether the root satisfies its contract
    pub const fn verdict(&self) -> Verdict {
        if self.findings.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootReportWire {
    path: RootPath,
    scope: CheckScope,
    declared: Contract,
    check_mode: AllocationCheckMode,
    inferred: Inferred,
    rule_hits: BTreeMap<RuleId, NonZeroU64>,
    findings: Vec<Finding>,
    // without this attribute a missing field would read as a promise
    #[serde(deserialize_with = "Option::deserialize")]
    exhaustion: Option<Evidence>,
    verdict: Verdict,
}

impl From<RootReport> for RootReportWire {
    fn from(report: RootReport) -> Self {
        Self {
            check_mode: report.declared.allocation.check_mode(),
            verdict: report.verdict(),
            path: report.path,
            scope: report.scope,
            declared: report.declared,
            inferred: report.inferred,
            rule_hits: report.rule_hits,
            findings: report.findings,
            exhaustion: report.exhaustion,
        }
    }
}

impl TryFrom<RootReportWire> for RootReport {
    type Error = ReportError;

    fn try_from(wire: RootReportWire) -> Result<Self, Self::Error> {
        let mode = wire.check_mode;
        let verdict = wire.verdict;
        let mut report = Self::new(
            wire.path,
            wire.declared,
            wire.inferred,
            wire.rule_hits,
            wire.findings,
            wire.exhaustion,
        )?;
        report.scope = wire.scope;
        if mode != report.declared.allocation.check_mode() || verdict != report.verdict() {
            return Err(ReportError::DerivedFieldMismatch);
        }

        Ok(report)
    }
}

/// Boundary that a passing result depends on
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Assumption {
    /// Panic machinery and hooks are outside the graph
    PanicMachinery,
    /// Process termination is outside the graph
    ProcessTermination,
    /// The chosen allocator does not use services
    AllocatorInternals,
    /// The bloodlust runtime itself was reviewed instead of analyzed
    MeterInstrumentation,
}

/// Identity of one analyzed build
#[derive(Debug, Clone, PartialEq, Eq)]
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
pub struct DriverReport {
    build: BuildIdentity,
    rules_version: u32,
    roots: Vec<RootReport>,
    assumptions: BTreeSet<Assumption>,
    size: GraphSize,
}

impl DriverReport {
    /// Builds a report under the current [`RULES_VERSION`]
    ///
    /// # Errors
    ///
    /// Fails when two roots share a path
    pub fn new(
        build: BuildIdentity,
        roots: Vec<RootReport>,
        assumptions: BTreeSet<Assumption>,
        size: GraphSize,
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

    /// Returns whether every root passes, which also holds without any root
    pub fn verdict(&self) -> Verdict {
        if self.failed_roots() == 0 {
            Verdict::Pass
        } else {
            Verdict::Fail
        }
    }

    fn failed_roots(&self) -> usize {
        self.roots
            .iter()
            .filter(|root| root.verdict() == Verdict::Fail)
            .count()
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
    verdict: Verdict,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
            verdict,
        }
    }
}

impl TryFrom<DriverReportWire> for DriverReport {
    type Error = ReportError;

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
        let report = Self::new(build, wire.roots, wire.assumptions, size)?;
        if wire.stats != report.stats() || wire.verdict != report.verdict() {
            return Err(ReportError::DerivedFieldMismatch);
        }

        Ok(report)
    }
}

/// Record that contradicts itself or uses another version
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReportError {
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
    /// The evidence of a finding is missing or excessive
    #[error("a finding with {sources} sources cannot have {count} witnesses")]
    WitnessCount {
        /// Number of witnesses
        count: usize,
        /// Exact number of sources
        sources: NonZeroU64,
    },
    /// A diagnostic code belongs to another violation
    #[error("diagnostic code {0} does not match its violation")]
    WrongCode(&'static str),
    /// A stored verdict, mode or count disagrees with the data it summarizes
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
}

/// Request that a driver cannot follow
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RequestError {
    /// The request has another version
    #[error("request schema {0} is not supported, expected {REPORT_SCHEMA}")]
    Schema(u32),
    /// The report path depends on the working directory of the driver
    #[error("report path `{}` is not absolute", .0.display())]
    RelativeReportPath(PathBuf),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DriverRequestWire {
    schema: u32,
    run_id: RunId,
    report_path: PathBuf,
    package: PackageName,
    target: Target,
    host: HostTriple,
    profile: Profile,
}

impl From<DriverRequest> for DriverRequestWire {
    fn from(request: DriverRequest) -> Self {
        Self {
            schema: REPORT_SCHEMA,
            run_id: request.run_id,
            report_path: request.report_path,
            package: request.package,
            target: request.target,
            host: request.host,
            profile: request.profile,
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
        })
    }
}

/// Difference between the reviewed roots and the discovered ones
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
}

impl InventoryMismatch {
    /// Returns the diagnostic code
    pub const fn code(&self) -> DiagnosticCode {
        match self {
            Self::Missing { .. } => DiagnosticCode::MissingCoverage,
            Self::Unexpected { .. } => DiagnosticCode::UnexpectedRoot,
            Self::Changed { .. } => DiagnosticCode::ChangedPolicy,
        }
    }
}

/// One or more differences between the reviewed roots and the discovered ones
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

    const GOLDEN: &str = include_str!("../tests/golden/driver-report-v3.json");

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
        rejected(|v| v["rules_version"] = json!(2), "rules version 2");
        rejected(|v| v["rules_version"] = json!(9), "rules version 9");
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
            "cannot have 0 witnesses",
        );
        rejected(
            |v| v["roots"][1]["exhaustion"]["sources"] = json!(0),
            "nonzero",
        );
        rejected(
            |v| v["roots"][1]["exhaustion"]["witnesses"] = json!([]),
            "cannot have 0 witnesses",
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

    #[test]
    fn check_reports_need_a_version_and_a_difference() {
        let report: Value = from_str(GOLDEN).unwrap();
        let mismatch = json!({
            "result": "inventory-mismatch",
            "schema": 3,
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
            "schema": 3,
            "run_id": "0193-a",
            "report_path": "/tmp/run/report.json",
            "package": "frame-demo",
            "target": {"kind": "bin", "name": "frame-demo"},
            "host": "x86_64-unknown-linux-gnu",
            "profile": "release",
        });
        let parsed: DriverRequest = from_value(request.clone()).unwrap();
        assert_eq!(to_value(&parsed).unwrap(), request);

        let mut relative = request;
        relative["report_path"] = json!("report.json");
        let error = from_value::<DriverRequest>(relative)
            .unwrap_err()
            .to_string();
        assert!(error.contains("not absolute"), "{error}");
    }
}
