//! One result for each request of a contract, so that nothing asked for can go unmentioned

use serde::{Deserialize, Serialize};

use super::{CheckScope, DiagnosticCode, RootReport, Violation};
use crate::{
    graph::UnknownDimension,
    policy::{AllocationCheckMode, PanicMode},
};

/// Request of a contract that gets its own result
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Clause {
    /// `effects(...)`
    Services,
    /// `no_alloc`, or the heap limits of `budget(...)`
    Allocation,
    /// `no_copy` or `budget(copies = ...)`
    Copies,
    /// `steps`
    Steps,
    /// `no_block`
    NoBlock,
    /// `deterministic`
    Deterministic,
    /// `budget(stack = ...)`
    Stack,
    /// `no_panic`
    NoPanic,
    /// `no_panic(if_valid)`
    NoPanicIfValid,
    /// Entry condition
    Requires,
    /// Exit condition
    Ensures,
}

/// Kind of evidence behind a result, which never stands in for another kind
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Basis {
    /// Analysis of the source for one configuration, which covers every input
    Source,
    /// Guard inside the program, which covers the calls that run
    RunTime,
    /// Machine code of one finished executable, which covers every input of that file
    Executable,
}

/// What is known about one request
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// The request holds
    Pass,
    /// The request holds if the operations in [`CheckScope::Generic`] keep it as well
    Conditional,
    /// The checker found something that breaks the request
    Finding,
    /// The checker could not follow something that the request depends on
    Unknown,
    /// The code uses a form that the checker does not support
    Unsupported,
    /// Nothing in this run could judge the request
    NotRun,
}

/// Result of one request with one kind of evidence
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    clause: Clause,
    evidence: Basis,
    outcome: Outcome,
}

impl Check {
    /// Returns the request
    pub const fn clause(self) -> Clause {
        self.clause
    }

    /// Returns the kind of evidence
    pub const fn evidence(self) -> Basis {
        self.evidence
    }

    /// Returns what is known
    pub const fn outcome(self) -> Outcome {
        self.outcome
    }
}

impl RootReport {
    /// Lists every request of the contract with its result, in a fixed order
    ///
    /// A source contract passes exactly when each source check has [`Outcome::Pass`] or
    /// [`Outcome::Conditional`]
    pub fn checks(&self) -> Vec<Check> {
        let source = |clause, outcome| Check {
            clause,
            evidence: Basis::Source,
            outcome,
        };
        let is_conditional = matches!(
            self.scope(),
            CheckScope::Generic { through_caller } if !through_caller.is_empty()
        );
        let codes = |clause| {
            self.findings()
                .iter()
                .map(|finding| finding.violation())
                .filter(move |violation| concerns(*violation, clause))
                .map(Violation::code)
        };
        let graph = |clause| source(clause, judge(codes(clause), is_conditional));
        let declared = self.declared();
        let limits = self.bounds().findings(declared);

        let mut checks = Vec::new();
        if declared.checks_source() {
            checks.push(graph(Clause::Services));
        }
        let mode = declared.allocation.check_mode();
        if mode.checks_zero() {
            checks.push(graph(Clause::Allocation));
        }
        if mode == AllocationCheckMode::StaticLimitOnly {
            let codes = codes(Clause::Allocation).chain(limits.requests);
            checks.push(source(Clause::Allocation, judge(codes, false)));
        }
        if mode.has_guard() {
            checks.push(Check {
                clause: Clause::Allocation,
                evidence: Basis::RunTime,
                outcome: Outcome::NotRun,
            });
        }
        // these count the work of the caller as well, so they never depend on it silently
        if declared.copies.is_some() {
            checks.push(source(Clause::Copies, judge(limits.copies, false)));
        }
        if declared.steps {
            let codes = limits.steps.into_iter().chain(limits.creation);
            checks.push(source(Clause::Steps, judge(codes, false)));
        }
        if declared.no_block {
            checks.push(graph(Clause::NoBlock));
        }
        if declared.deterministic {
            checks.push(graph(Clause::Deterministic));
        }
        let executable = |clause| Check {
            clause,
            evidence: Basis::Executable,
            outcome: Outcome::NotRun,
        };
        if declared.stack.is_some() {
            checks.push(executable(Clause::Stack));
        }
        if let Some(mode) = declared.no_panic {
            checks.push(executable(match mode {
                PanicMode::Always => Clause::NoPanic,
                PanicMode::IfValid => Clause::NoPanicIfValid,
            }));
        }

        let (requires, ensures) = declared.conditions.expressions();
        for (clause, text) in [(Clause::Requires, requires), (Clause::Ensures, ensures)] {
            if text.is_some() {
                checks.push(Check {
                    clause,
                    evidence: Basis::RunTime,
                    outcome: Outcome::NotRun,
                });
            }
        }
        checks
    }
}

fn concerns(violation: Violation, clause: Clause) -> bool {
    match violation {
        Violation::ForbiddenService { .. } => clause == Clause::Services,
        Violation::PotentialAllocation {} => clause == Clause::Allocation,
        Violation::PotentialWait {} => clause == Clause::NoBlock,
        Violation::PotentialVariation {} => clause == Clause::Deterministic,
        Violation::Unknown { unknown } => match unknown.dimension {
            UnknownDimension::Effects => clause == Clause::Services,
            UnknownDimension::Allocation => clause == Clause::Allocation,
            UnknownDimension::Waiting => clause == Clause::NoBlock,
            UnknownDimension::Variation => clause == Clause::Deterministic,
            UnknownDimension::All => true,
        },
    }
}

/// A known violation counts more than a gap next to it
fn judge(codes: impl IntoIterator<Item = DiagnosticCode>, is_conditional: bool) -> Outcome {
    let start = if is_conditional {
        Outcome::Conditional
    } else {
        Outcome::Pass
    };

    codes.into_iter().fold(start, |outcome, code| {
        let next = match code {
            DiagnosticCode::UnresolvedCall => Outcome::Unknown,
            DiagnosticCode::UnsupportedForm => Outcome::Unsupported,
            _ => Outcome::Finding,
        };
        match (outcome, next) {
            (Outcome::Finding, _) | (_, Outcome::Finding) => Outcome::Finding,
            (Outcome::Unknown, _) | (_, Outcome::Unknown) => Outcome::Unknown,
            _ => next,
        }
    })
}
