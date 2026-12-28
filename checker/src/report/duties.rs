//! Result of the crate-wide check for values that must be finished
//!
//! It belongs to no contract. A crate asks for it by its use of `Duty` or in its manifest, so it has
//! a place of its own in the report

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
#[cfg(verus_only)]
use vstd::prelude::*;

use super::{DiagnosticCode, ReportError};
use crate::{
    graph::{SourceLocation, duty::LossReason},
    policy::{Followed, Watch},
};

/// One place in the checked crate where a value can be lost, with the way there
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "LostValueWire", into = "LostValueWire")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct LostValue {
    /// Type followed in the search that found this loss or gap
    pub subject: Followed,
    /// What happens to the value
    pub reason: LossReason,
    /// Function that the finding points into
    pub function: String,
    /// Place to change in that function, or `None` in generated code
    pub site: Option<SourceLocation>,
    /// Operation that loses the value
    pub operation: String,
    /// Where the value entered the function, when that could be traced
    pub origin: Option<SourceLocation>,
    /// Functions of a shortest way into `function` for this use, from the outside in
    pub callers: Vec<String>,
    /// Functions of a shortest way from the place to the loss
    pub steps: Vec<String>,
}

impl LostValue {
    /// Order of the source, so that a report does not depend on the order of the search
    fn order(&self) -> impl Ord + '_ {
        let site = self
            .site
            .as_ref()
            .map(|site| (&site.file, site.line, site.column));
        (
            site,
            &self.function,
            self.subject,
            self.reason,
            &self.operation,
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LostValueWire {
    subject: Followed,
    code: DiagnosticCode,
    reason: LossReason,
    function: String,
    site: Option<SourceLocation>,
    operation: String,
    origin: Option<SourceLocation>,
    callers: Vec<String>,
    steps: Vec<String>,
}

impl From<LostValue> for LostValueWire {
    fn from(lost: LostValue) -> Self {
        Self {
            subject: lost.subject,
            code: lost.reason.code(),
            reason: lost.reason,
            function: lost.function,
            site: lost.site,
            operation: lost.operation,
            origin: lost.origin,
            callers: lost.callers,
            steps: lost.steps,
        }
    }
}

impl TryFrom<LostValueWire> for LostValue {
    type Error = ReportError;

    fn try_from(wire: LostValueWire) -> Result<Self, Self::Error> {
        if wire.code != wire.reason.code() {
            return Err(ReportError::WrongCode(wire.code.as_str()));
        }

        Ok(Self {
            subject: wire.subject,
            reason: wire.reason,
            function: wire.function,
            site: wire.site,
            operation: wire.operation,
            origin: wire.origin,
            callers: wire.callers,
            steps: wire.steps,
        })
    }
}

/// Generic function that leaves the end of a value to code of its caller
///
/// Each use with a concrete type is judged where it is written. Nothing in the checked crate uses
/// this one with a value that must be finished
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct OpenObligation {
    /// The generic function
    pub function: String,
    /// What its caller supplies, such as `F::call_once` or `drop of T`
    pub operations: BTreeSet<String>,
}

/// What the check says about the whole crate
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum ObligationOutcome {
    /// Functions of the crate hold such values, and none of them can lose one
    Pass,
    /// No function of the crate holds such a value, so nothing was judged
    NoOwner,
    /// At least one finding
    Fail,
}

/// Result of the crate-wide check
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ObligationsWire", into = "ObligationsWire")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Obligations {
    watch: Watch,
    functions: u64,
    owners: u64,
    findings: Vec<LostValue>,
    open: Vec<OpenObligation>,
}

#[cfg(verus_only)]
verus! {

impl Obligations {
    /// Whether no place in the crate can lose a value
    pub closed spec fn keeps_all(self) -> bool {
        self.findings@.len() == 0
    }

    /// Whether the crate holds such a value or can lose one, so that there was something to judge
    pub closed spec fn judged(self) -> bool {
        self.owners > 0 || self.findings@.len() > 0
    }
}

} // verus!

impl Obligations {
    /// Collects a result
    ///
    /// `functions` counts everything that was judged, `owners` the ones that hold such a value
    ///
    /// # Errors
    ///
    /// Refuses a finding about a type outside the inventory
    pub fn new(
        watch: Watch,
        functions: u64,
        owners: u64,
        mut findings: Vec<LostValue>,
        open: Vec<OpenObligation>,
    ) -> Result<Self, ReportError> {
        if findings.iter().any(|lost| !watch.contains(lost.subject)) {
            return Err(ReportError::DerivedFieldMismatch);
        }
        // a report must not depend on the order of the search
        findings.sort_by(|a, b| a.order().cmp(&b.order()));

        Ok(Self {
            watch,
            functions,
            owners,
            findings,
            open,
        })
    }
}

#[cfg_attr(verus_only, verus_verify)]
impl Obligations {
    /// Returns which values were followed
    pub const fn watch(&self) -> &Watch {
        &self.watch
    }

    /// Returns how many functions of the crate were judged
    pub const fn functions(&self) -> u64 {
        self.functions
    }

    /// Returns how many of them hold a value that must be finished
    pub const fn owners(&self) -> u64 {
        self.owners
    }

    /// Returns every place that can lose a value, in source order
    pub fn findings(&self) -> &[LostValue] {
        &self.findings
    }

    /// Returns what is left to callers that this crate does not have
    pub fn open(&self) -> &[OpenObligation] {
        &self.open
    }

    /// Returns whether no place can lose a value, which also holds without any owner
    #[cfg_attr(verus_only, verus_spec(kept => ensures kept == self.keeps_all(), !kept ==> self.judged()))]
    pub const fn is_kept(&self) -> bool {
        self.findings.is_empty()
    }

    /// Returns whether the crate holds such a value or can lose one
    #[cfg_attr(verus_only, verus_spec(judged => ensures judged == self.judged()))]
    pub const fn is_judged(&self) -> bool {
        self.owners > 0 || !self.findings.is_empty()
    }

    /// Returns what the check says about the crate
    pub const fn outcome(&self) -> ObligationOutcome {
        if !self.is_kept() {
            ObligationOutcome::Fail
        } else if self.is_judged() {
            ObligationOutcome::Pass
        } else {
            ObligationOutcome::NoOwner
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObligationsWire {
    must_finish: Watch,
    functions: u64,
    owners: u64,
    findings: Vec<LostValue>,
    open: Vec<OpenObligation>,
    outcome: ObligationOutcome,
}

impl From<Obligations> for ObligationsWire {
    fn from(result: Obligations) -> Self {
        Self {
            outcome: result.outcome(),
            must_finish: result.watch,
            functions: result.functions,
            owners: result.owners,
            findings: result.findings,
            open: result.open,
        }
    }
}

impl TryFrom<ObligationsWire> for Obligations {
    type Error = ReportError;

    fn try_from(wire: ObligationsWire) -> Result<Self, Self::Error> {
        let result = Self::new(
            wire.must_finish,
            wire.functions,
            wire.owners,
            wire.findings,
            wire.open,
        )?;
        if result.outcome() != wire.outcome {
            return Err(ReportError::DerivedFieldMismatch);
        }

        Ok(result)
    }
}
