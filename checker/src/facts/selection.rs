//! Select facts from one baseline, then check them against a later report
//!
//! ```json
//! {"schema":1,"keep":[{"function":"crate::draw","facts":["services","allocation","copies"]}]}
//! ```
//!
//! Each function as written occurs once. `services`, `allocation`, `waiting` and
//! `variation` protect the static summary. `allocation-bound` and `copies` protect
//! the two counts independently. A new unknown in a selected dimension is a loss.
//! The file accompanies the saved baseline. It does not repeat the build or the limits.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use thiserror::Error;

use super::{
    BodyFacts, BodyKey, FactsReport, PlaceFact,
    compare::{Bound, Cause, Change, Comparison, Differences, JudgeAgain, Metric, Side, compare},
};
use crate::{
    graph::UnknownDimension,
    policy::RootPath,
    report::{Assumption, CheckScope},
};

/// Version of the JSON selection format
pub const SELECTION_SCHEMA: u32 = 1;

/// A dimension to keep at least as strict as in the baseline
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fact {
    /// No additional services
    Services,
    /// No new static allocation capability
    Allocation,
    /// No new wait
    Waiting,
    /// No new source of variation
    Variation,
    /// No higher all-prefix allocation count
    AllocationBound,
    /// No higher all-prefix copy count
    Copies,
}

impl Fact {
    fn affected(self, dimension: UnknownDimension) -> bool {
        match dimension {
            UnknownDimension::All => true,
            UnknownDimension::Effects => self == Self::Services,
            UnknownDimension::Allocation => {
                matches!(self, Self::Allocation | Self::AllocationBound)
            }
            UnknownDimension::Waiting => self == Self::Waiting,
            UnknownDimension::Variation => self == Self::Variation,
        }
    }

    fn metric(self) -> Option<Metric> {
        match self {
            Self::AllocationBound => Some(Metric::Allocations),
            Self::Copies => Some(Metric::Copies),
            _ => None,
        }
    }

    fn known(self, body: &BodyFacts) -> bool {
        !body
            .inferred
            .unknowns
            .iter()
            .any(|u| self.affected(u.dimension))
            && self
                .metric()
                .is_none_or(|m| m.bound(body) != Bound::Unknown)
    }

    fn lost(self, change: &Change<'_>) -> bool {
        match change {
            Change::Added(fact) => match fact {
                PlaceFact::Unknown { unknown } => self.affected(unknown.dimension),
                PlaceFact::Service { .. } => self == Self::Services,
                PlaceFact::Allocation {} => self == Self::Allocation,
                PlaceFact::Wait {} => self == Self::Waiting,
                PlaceFact::Variation {} => self == Self::Variation,
                PlaceFact::Copy {} => self == Self::Copies,
            },
            Change::Bound(metric, old, new) => {
                self.metric() == Some(*metric) && (new > old || *new == Bound::Unknown)
            }
            Change::Scope(old, CheckScope::Generic { through_caller }) => {
                // an extra caller exclusion weakens the static guarantee even if
                // the remaining services and flags stayed unchanged
                self.metric().is_none()
                    && match old {
                        CheckScope::Concrete {} => !through_caller.is_empty(),
                        CheckScope::Generic {
                            through_caller: previous,
                        } => !through_caller.is_subset(previous),
                    }
            }
            Change::Gap(_) => true,
            Change::Scope(..)
            | Change::Resolved(_)
            | Change::GapChanged(..)
            | Change::New
            | Change::Gone
            | Change::Lost(_) => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    schema: u32,
    keep: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    function: RootPath,
    facts: Vec<Fact>,
}

/// Why a selection cannot name a set of established baseline facts
#[derive(Debug, Error)]
pub enum SelectionError {
    /// Invalid JSON or a field outside the schema
    #[error(transparent)]
    Format(#[from] serde_json::Error),
    /// The version is unsupported
    #[error("selection schema {0} is not supported, expected {SELECTION_SCHEMA}")]
    Schema(u32),
    /// Nothing was selected
    #[error("select at least one function")]
    Empty,
    /// A function has no requested facts
    #[error("select at least one fact for `{0}`")]
    EmptyFacts(RootPath),
    /// A function occurs twice
    #[error("repeated function `{0}`")]
    DuplicateFunction(RootPath),
    /// A fact occurs twice
    #[error("repeated fact {1:?} for `{0}`")]
    DuplicateFact(RootPath, Fact),
    /// No such definition with facts in the baseline
    #[error("no baseline facts for `{0}`")]
    Missing(RootPath),
    /// A missing fact cannot form a promise
    #[error("{1:?} was already unknown for `{0}`")]
    Unknown(RootPath, Fact),
}

/// A selection bound to the report that established it
#[derive(Debug)]
pub struct Selection<'a> {
    baseline: &'a FactsReport,
    selected: BTreeMap<&'a RootPath, BTreeSet<Fact>>,
}

/// Judgment of one selected definition
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome<'a> {
    /// All selected facts still hold
    Kept,
    /// Changes that weakened the requested facts, grouped by cause
    Lost(BTreeMap<Cause<'a>, Vec<Change<'a>>>),
    /// No matching definition. Candidates need an owner's decision
    Gone {
        /// Identity of the missing definition in the baseline
        key: &'a BodyKey,
        /// New functions with the same name or the same summary and bounds
        candidates: Vec<&'a RootPath>,
    },
}

/// Results for the selected functions and all other differences
#[derive(Debug, PartialEq, Eq)]
pub struct Review<'a> {
    /// Target-wide changes in trust, including when every function kept its facts
    pub assumptions: BTreeMap<Assumption, Side>,
    /// Exactly one outcome per selected function
    pub functions: BTreeMap<&'a RootPath, Outcome<'a>>,
    /// Changes that do not break a selected fact
    pub advice: Differences<'a>,
}

fn definitions(report: &FactsReport) -> BTreeMap<&RootPath, &BodyFacts> {
    report
        .bodies()
        .iter()
        .filter(|b| b.key.is_definition())
        .map(|b| (&b.key.path, b))
        .collect()
}

impl<'a> Selection<'a> {
    /// Report that established the selected facts
    pub fn baseline(&self) -> &'a FactsReport {
        self.baseline
    }

    /// Read the complete JSON document against the original report
    ///
    /// # Errors
    ///
    /// Rejects invalid, empty, repeated, missing and unknown selections
    pub fn parse(input: &str, baseline: &'a FactsReport) -> Result<Self, SelectionError> {
        let file: File = serde_json::from_str(input)?;
        if file.schema != SELECTION_SCHEMA {
            return Err(SelectionError::Schema(file.schema));
        }
        if file.keep.is_empty() {
            return Err(SelectionError::Empty);
        }
        let available = definitions(baseline);
        let mut selected = BTreeMap::new();
        for Entry { function, facts } in file.keep {
            let Some(body) = available.get(&function) else {
                return Err(SelectionError::Missing(function));
            };
            if facts.is_empty() {
                return Err(SelectionError::EmptyFacts(function));
            }
            let mut keep = BTreeSet::new();
            for fact in facts {
                if !keep.insert(fact) {
                    return Err(SelectionError::DuplicateFact(function, fact));
                }
                if !fact.known(body) {
                    return Err(SelectionError::Unknown(function, fact));
                }
            }
            if selected.insert(&body.key.path, keep).is_some() {
                return Err(SelectionError::DuplicateFunction(function));
            }
        }
        Ok(Self { baseline, selected })
    }

    /// Check only the requested promises and retain other changes as advice
    ///
    /// # Errors
    ///
    /// A different build requires a new judgment
    pub fn check(&self, current: &'a FactsReport) -> Result<Review<'a>, JudgeAgain> {
        let Comparison {
            changes,
            assumptions,
        } = compare(self.baseline, current)?;
        let old = definitions(self.baseline);
        let new = definitions(current);
        let mut losses = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
        let mut gone = BTreeSet::new();
        let mut advice = Differences::new();
        for (cause, affected) in changes {
            if matches!(cause, Cause::UnkeyedGap(..)) {
                advice.insert(cause, affected);
                continue;
            }
            for (key, differences) in affected {
                let selected = self.selected.get(&key.path).filter(|_| key.is_definition());
                for change in differences {
                    if selected.is_some() && change == Change::Gone {
                        gone.insert(&key.path);
                    } else if selected.is_some_and(|facts| facts.iter().any(|f| f.lost(&change))) {
                        losses
                            .entry(&key.path)
                            .or_default()
                            .entry(cause)
                            .or_default()
                            .push(change);
                    } else {
                        advice
                            .entry(cause)
                            .or_default()
                            .entry(key)
                            .or_default()
                            .push(change);
                    }
                }
            }
        }
        let mut functions = BTreeMap::new();
        for &path in self.selected.keys() {
            let outcome = if gone.contains(path) {
                let previous = old[path];
                let candidates = new
                    .iter()
                    .filter_map(|(&path, body)| {
                        (!old.contains_key(path) && candidate(previous, body)).then_some(path)
                    })
                    .collect();
                Outcome::Gone {
                    key: &previous.key,
                    candidates,
                }
            } else if let Some(changes) = losses.remove(path) {
                Outcome::Lost(changes)
            } else {
                Outcome::Kept
            };
            functions.insert(path, outcome);
        }
        Ok(Review {
            assumptions,
            functions,
            advice,
        })
    }
}

fn candidate(old: &BodyFacts, new: &BodyFacts) -> bool {
    old.key.path.as_str().rsplit("::").next() == new.key.path.as_str().rsplit("::").next()
        || (old.inferred == new.inferred
            && old.scope == new.scope
            && [Metric::Allocations, Metric::Copies]
                .into_iter()
                .all(|m| m.bound(old) == m.bound(new)))
}
