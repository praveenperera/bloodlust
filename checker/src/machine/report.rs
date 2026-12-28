//! Clauses judged in one finished executable
//!
//! The report keeps the records of the build, so the same file can be judged again with nothing but
//! this report. See [`ExecutableReport::verify`]

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{
    Artifact, EvidenceError, FileDigest, InputGuard, Judgment, PanicAnswer, StackBound, StackEntry,
    UnitBuild, UnitRecord,
};
use crate::{
    policy::{PackageName, PanicMode, ProfileName, RootPath, Target, TargetKind},
    report::{DiagnosticCode, InventoryMismatches, Obligations, ReportSchema},
};

const CHECKER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Result of judging executable clauses in one file, independent of any run-time checks
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutableVerdict {
    /// Every executable clause holds
    Pass,
    /// All checks succeeded and at least one depends on the arguments of the call
    Conditional,
    /// At least one clause is violated or cannot be established
    Fail,
}

/// Content of the file that `cargo bloodlust build --json` writes, except for a failed run
///
/// That has the same form as [`crate::report::CheckReport::ToolFailure`]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BuildReport {
    /// The contracts match the reviewed ones and every clause about the executable was judged
    Complete {
        /// Always [`crate::report::REPORT_SCHEMA`]
        schema: ReportSchema,
        /// Judged file
        report: Box<ExecutableReport>,
        /// Reviewed targets with such a clause that Cargo did not build for this executable
        not_built: Vec<TargetIdentity>,
    },
    /// The contracts differ from the reviewed ones, so there is no judged file
    InventoryMismatch {
        /// Always [`crate::report::REPORT_SCHEMA`]
        schema: ReportSchema,
        /// Every target with a difference
        targets: Vec<TargetMismatch>,
    },
}

/// Library or executable of a package
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetIdentity {
    /// Package of the target
    pub package: PackageName,
    /// Library or executable of that package
    pub target: Target,
}

/// Contracts of one target that differ from the reviewed ones
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetMismatch {
    /// Package of the target
    pub package: PackageName,
    /// Library or executable of that package
    pub target: Target,
    /// Every difference
    pub mismatches: InventoryMismatches,
}

/// Every answer about one file
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ExecutableWire", into = "ExecutableWire")]
pub struct ExecutableReport {
    /// Where the command wrote the file
    pub path: PathBuf,
    executable: FileDigest,
    profile: ProfileName,
    targets: Vec<TargetAnswers>,
}

/// Answers for one crate that the project owns
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetAnswers {
    /// Compilation of the crate, with all of its contracts
    pub build: UnitBuild,
    /// Whether the crate is a part of the executable. Cargo also builds libraries that no source
    /// file mentions, and the functions of such a library are not in the file
    pub in_executable: bool,
    /// One result for each stack limit of a crate in the executable
    pub stacks: Vec<RootStack>,
    /// One result for each `no_panic` of a crate in the executable
    pub panics: Vec<RootPanic>,
}

/// Bound of one function, compared with its limit
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RootStackWire", into = "RootStackWire")]
pub struct RootStack {
    path: RootPath,
    limit: u64,
    via: StackEntry,
    bound: StackBound,
}

/// Answer for one function with `no_panic`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RootPanicWire", into = "RootPanicWire")]
pub struct RootPanic {
    path: RootPath,
    answer: PanicAnswer,
}

/// Result of one `no_panic`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PanicJudgment {
    /// No call starts or resumes a panic
    Pass,
    /// A call that meets the input condition cannot start or resume a panic
    Conditional,
    /// Some path leads to the start of a panic
    Finding,
    /// Some code could not be followed
    Unknown,
}

/// Report that does not describe the file next to it
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VerifyError {
    /// The file and the records do not belong together
    #[error(transparent)]
    Evidence(#[from] EvidenceError),
    /// The file gives other results
    #[error("the report contradicts the executable, which gives other results")]
    Contradiction,
}

impl ExecutableReport {
    /// Judges every clause about the executable of the recorded crates in the bytes of a file
    ///
    /// # Errors
    ///
    /// Fails when the records do not describe exactly this file
    pub fn judge(
        bytes: &[u8],
        records: &[UnitRecord],
        path: PathBuf,
        profile: ProfileName,
    ) -> Result<Self, EvidenceError> {
        let artifact = Artifact::open(bytes, records)?;
        let stacks = artifact.stacks();
        let panics = artifact.panics();
        let targets = records
            .iter()
            .map(|UnitRecord { build, .. }| {
                let own = stacks
                    .iter()
                    .filter(|stack| stack.package == build.package && stack.target == build.target);
                let own_panics = panics
                    .iter()
                    .filter(|panic| panic.package == build.package && panic.target == build.target);

                TargetAnswers {
                    build: build.clone(),
                    in_executable: artifact.contains(build),
                    stacks: own
                        .map(|stack| RootStack {
                            path: stack.entry.clone(),
                            limit: stack.limit,
                            via: stack.via,
                            bound: stack.stack.clone(),
                        })
                        .collect(),
                    panics: own_panics
                        .map(|panic| RootPanic {
                            path: panic.entry.clone(),
                            answer: panic.answer.clone(),
                        })
                        .collect(),
                }
            })
            .collect();

        Ok(Self {
            path,
            executable: FileDigest::of(bytes),
            profile,
            targets,
        })
    }

    /// Judges the file again with the recorded crates, and requires the same report
    ///
    /// The table in the file identifies the contracts of each crate, so a changed contract in the
    /// report is found as well
    ///
    /// # Errors
    ///
    /// Fails when the bytes are another file or give other results
    pub fn verify(&self, bytes: &[u8]) -> Result<(), VerifyError> {
        let records = self
            .targets
            .iter()
            .map(|target| UnitRecord {
                build: target.build.clone(),
                executable: (target.build.target.kind == TargetKind::Bin)
                    .then_some(self.executable),
            })
            .collect::<Vec<_>>();
        let found = Self::judge(bytes, &records, self.path.clone(), self.profile.clone())?;
        if found == *self {
            Ok(())
        } else {
            Err(VerifyError::Contradiction)
        }
    }

    /// Returns the hash of the judged file
    pub const fn executable(&self) -> FileDigest {
        self.executable
    }

    /// Returns the Cargo profile of the build
    pub const fn profile(&self) -> &ProfileName {
        &self.profile
    }

    /// Returns the crates of the project that Cargo built for the executable
    pub fn targets(&self) -> &[TargetAnswers] {
        &self.targets
    }

    /// Returns every judged stack limit
    pub fn stacks(&self) -> impl Iterator<Item = &RootStack> {
        self.targets.iter().flat_map(|target| &target.stacks)
    }

    /// Returns every judged `no_panic`
    pub fn panics(&self) -> impl Iterator<Item = &RootPanic> {
        self.targets.iter().flat_map(|target| &target.panics)
    }

    /// Returns the crate-wide results for the sources of the crates that are in the file
    pub fn obligations(&self) -> impl Iterator<Item = &Obligations> {
        self.targets
            .iter()
            .filter(|target| target.in_executable)
            .filter_map(|target| target.build.obligations.as_ref())
    }

    /// Returns whether every clause about the executable holds in the file, and no crate in it can
    /// lose a value that must be finished
    pub fn verdict(&self) -> ExecutableVerdict {
        if self.stacks().any(|root| root.outcome() != Judgment::Pass)
            || !self.obligations().all(Obligations::is_kept)
        {
            return ExecutableVerdict::Fail;
        }
        let mut verdict = ExecutableVerdict::Pass;
        for result in self.panics().map(RootPanic::outcome) {
            match result {
                PanicJudgment::Pass => {}
                PanicJudgment::Conditional => verdict = ExecutableVerdict::Conditional,
                PanicJudgment::Finding | PanicJudgment::Unknown => return ExecutableVerdict::Fail,
            }
        }
        verdict
    }
}

impl RootStack {
    /// Returns the call that determines the bound or the gap
    pub const fn via(&self) -> StackEntry {
        self.via
    }

    /// Returns the path of the function in its crate
    pub const fn path(&self) -> &RootPath {
        &self.path
    }

    /// Returns the bytes that the contract allows
    pub const fn limit(&self) -> u64 {
        self.limit
    }

    /// Returns the bound in the judged file, or the reason why there is none
    pub const fn bound(&self) -> &StackBound {
        &self.bound
    }

    /// Compares the bound with the limit
    pub fn outcome(&self) -> Judgment {
        self.bound.judge(self.limit)
    }

    /// Returns the code of a limit that does not hold
    pub fn code(&self) -> Option<DiagnosticCode> {
        match self.outcome() {
            Judgment::Pass => None,
            Judgment::Exceeded => Some(DiagnosticCode::StackLimit),
            Judgment::Unknown => Some(DiagnosticCode::UnresolvedCall),
        }
    }
}

impl RootPanic {
    /// Returns the path of the function in its crate
    pub const fn path(&self) -> &RootPath {
        &self.path
    }

    /// Returns what the judged file shows about panics
    pub const fn answer(&self) -> &PanicAnswer {
        &self.answer
    }

    /// Returns the result of the clause
    pub const fn outcome(&self) -> PanicJudgment {
        match self.answer {
            PanicAnswer::Absent => PanicJudgment::Pass,
            PanicAnswer::Conditional { .. } => PanicJudgment::Conditional,
            PanicAnswer::Possible { .. } => PanicJudgment::Finding,
            PanicAnswer::Unknown(_) => PanicJudgment::Unknown,
        }
    }

    /// Returns the code of a clause that was not shown to hold
    pub const fn code(&self) -> Option<DiagnosticCode> {
        match self.outcome() {
            PanicJudgment::Pass | PanicJudgment::Conditional => None,
            PanicJudgment::Finding => Some(DiagnosticCode::PotentialPanic),
            PanicJudgment::Unknown => Some(DiagnosticCode::UnresolvedCall),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecutableWire {
    checker: String,
    path: PathBuf,
    sha256: FileDigest,
    profile: ProfileName,
    targets: Vec<TargetAnswers>,
    verdict: ExecutableVerdict,
}

/// Stored report whose fields contradict each other or this version
#[derive(Debug, Error)]
enum StoredError {
    #[error("bloodlust-checker {0} wrote the report, but this is {CHECKER_VERSION}")]
    Version(String),
    #[error("a derived field does not match the facts of the report")]
    DerivedField,
}

impl From<ExecutableReport> for ExecutableWire {
    fn from(report: ExecutableReport) -> Self {
        Self {
            checker: CHECKER_VERSION.to_owned(),
            verdict: report.verdict(),
            path: report.path,
            sha256: report.executable,
            profile: report.profile,
            targets: report.targets,
        }
    }
}

impl TryFrom<ExecutableWire> for ExecutableReport {
    type Error = StoredError;

    fn try_from(wire: ExecutableWire) -> Result<Self, Self::Error> {
        if wire.checker != CHECKER_VERSION {
            return Err(StoredError::Version(wire.checker));
        }
        let report = Self {
            path: wire.path,
            executable: wire.sha256,
            profile: wire.profile,
            targets: wire.targets,
        };
        if report.verdict() != wire.verdict
            || !report.targets.iter().all(TargetAnswers::matches_panics)
        {
            return Err(StoredError::DerivedField);
        }

        Ok(report)
    }
}

impl TargetAnswers {
    // the result cannot drop a condition, invent a witness or omit a contract
    fn matches_panics(&self) -> bool {
        let mut results = self.panics.iter();
        for root in self.build.entries().filter(|_| self.in_executable) {
            let Some(mode) = root.contract.no_panic else {
                continue;
            };
            let Some(result) = results.next().filter(|r| r.path == root.path) else {
                return false;
            };
            let evidence = self.build.input_guards.get(&root.path);
            match (mode, &result.answer, evidence) {
                (PanicMode::Always, PanicAnswer::Conditional { .. }, _) => return false,
                (PanicMode::Always, _, None) => {}
                (
                    PanicMode::IfValid,
                    PanicAnswer::Conditional {
                        requires, witness, ..
                    },
                    Some(InputGuard::Ready { witness: found }),
                ) if Some(requires) == root.contract.conditions.expressions().0
                    && witness == found => {}
                (
                    PanicMode::IfValid,
                    PanicAnswer::Possible { .. },
                    Some(InputGuard::Ready { .. }),
                )
                | (PanicMode::IfValid, PanicAnswer::Unknown(_), Some(_)) => {}
                _ => return false,
            }
        }
        results.next().is_none()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootStackWire {
    path: RootPath,
    limit: u64,
    via: StackEntry,
    outcome: Judgment,
    code: Option<DiagnosticCode>,
    bound: StackBound,
}

impl From<RootStack> for RootStackWire {
    fn from(root: RootStack) -> Self {
        Self {
            outcome: root.outcome(),
            code: root.code(),
            path: root.path,
            limit: root.limit,
            via: root.via,
            bound: root.bound,
        }
    }
}

impl TryFrom<RootStackWire> for RootStack {
    type Error = StoredError;

    fn try_from(wire: RootStackWire) -> Result<Self, Self::Error> {
        let root = Self {
            path: wire.path,
            limit: wire.limit,
            via: wire.via,
            bound: wire.bound,
        };
        if (root.outcome(), root.code()) != (wire.outcome, wire.code) {
            return Err(StoredError::DerivedField);
        }

        Ok(root)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootPanicWire {
    path: RootPath,
    outcome: PanicJudgment,
    code: Option<DiagnosticCode>,
    answer: PanicAnswer,
}

impl From<RootPanic> for RootPanicWire {
    fn from(root: RootPanic) -> Self {
        Self {
            outcome: root.outcome(),
            code: root.code(),
            path: root.path,
            answer: root.answer,
        }
    }
}

impl TryFrom<RootPanicWire> for RootPanic {
    type Error = StoredError;

    fn try_from(wire: RootPanicWire) -> Result<Self, Self::Error> {
        let root = Self {
            path: wire.path,
            answer: wire.answer,
        };
        if (root.outcome(), root.code()) != (wire.outcome, wire.code) {
            return Err(StoredError::DerivedField);
        }

        Ok(root)
    }
}
