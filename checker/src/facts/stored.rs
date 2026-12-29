//! Saved form of the facts, which has to agree with itself before anything reads it

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{BodyFacts, FACTS_SCHEMA, FactsBuild, FactsReport, Gap, PlaceFact};
use crate::{
    policy::{RootPath, RunId},
    quantities::Count,
    report::{Assumption, Inferred},
};

/// Facts that cannot come from an analysis
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FactsError {
    /// The file has another version
    #[error("facts schema {0} is not supported, expected {FACTS_SCHEMA}")]
    Schema(u32),
    /// A key is repeated or out of order
    #[error("`{0}` is repeated or out of order")]
    Order(RootPath),
    /// Two gaps without a key share a name
    #[error("gap without a key named `{0}` occurs twice")]
    DuplicateGap(String),
    /// A body runs one that the report does not have
    #[error("`{0}` runs a body that is not in the report")]
    MissingBody(RootPath),
    /// A summary includes an unexplained fact or omits a reachable one
    #[error("`{0}` disagrees with its reachable places about {1:?}")]
    Summary(RootPath, PlaceFact),
    /// A count needs an operation or a cycle that is absent
    #[error("`{0}` lacks evidence for its {1:?} count")]
    Count(RootPath, PlaceFact),
}

pub(super) fn claims(summary: &Inferred) -> BTreeSet<PlaceFact> {
    let mut facts = BTreeSet::new();
    facts.extend(
        summary
            .effects
            .iter()
            .map(|service| PlaceFact::Service { service }),
    );
    facts.extend(
        summary
            .unknowns
            .iter()
            .map(|&unknown| PlaceFact::Unknown { unknown }),
    );
    facts.extend(summary.may_allocate.then_some(PlaceFact::Allocation {}));
    facts.extend(summary.may_wait.then_some(PlaceFact::Wait {}));
    facts.extend(summary.may_vary.then_some(PlaceFact::Variation {}));
    facts
}

// control flow can exclude a graph edge (for example, loading a function pointer)
// or miss a count independently of the service review. Only positive counts need a place
fn supported(count: &Count, reachable: bool) -> bool {
    match count {
        Count::Unknown { .. } | Count::Finite { maximum: 0 } => true,
        Count::Repeated { cycle, .. } => reachable && !cycle.is_empty(),
        Count::Overflow {} | Count::Finite { .. } => reachable,
    }
}

pub(super) fn verify(bodies: &[BodyFacts], gaps: &[Gap]) -> Result<Vec<bool>, FactsError> {
    if let Some([_, body]) = bodies
        .array_windows::<2>()
        .find(|[first, second]| first.key >= second.key)
    {
        return Err(FactsError::Order(body.key.path.clone()));
    }
    let mut keys = BTreeSet::new();
    let mut names = BTreeSet::new();
    for gap in gaps {
        if let Some(key) = &gap.key {
            if !keys.insert(key) || bodies.binary_search_by(|body| body.key.cmp(key)).is_ok() {
                return Err(FactsError::Order(key.path.clone()));
            }
        } else if !names.insert(&gap.name) {
            return Err(FactsError::DuplicateGap(gap.name.clone()));
        }
    }
    let mut callers = vec![Vec::new(); bodies.len()];
    let mut evidence = vec![BTreeSet::new(); bodies.len()];
    let mut pending = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        for &callee in &body.runs {
            let Some(incoming) = callers.get_mut(callee) else {
                return Err(FactsError::MissingBody(body.key.path.clone()));
            };
            incoming.push(index);
        }
        for place in &body.places {
            if evidence[index].insert(place.fact) {
                pending.push((index, place.fact));
            }
        }
    }

    // start only at places so a cycle cannot justify its own claims. Each edge is
    // visited at most once per member of the fixed vocabulary of facts
    while let Some((index, fact)) = pending.pop() {
        for &caller in &callers[index] {
            if evidence[caller].insert(fact) {
                pending.push((caller, fact));
            }
        }
    }
    let mut may_copy = Vec::with_capacity(bodies.len());
    for (body, mut reachable) in bodies.iter().zip(evidence) {
        // caller-selected operations are outside both the places and the static
        // summary of a generic entry. Its own work needs exactly the same evidence
        let copies = reachable.remove(&PlaceFact::Copy {});
        if let Some(&fact) = reachable
            .symmetric_difference(&claims(&body.inferred))
            .next()
        {
            return Err(FactsError::Summary(body.key.path.clone(), fact));
        }
        if !supported(&body.counts.allocations, body.inferred.may_allocate) {
            return Err(FactsError::Count(
                body.key.path.clone(),
                PlaceFact::Allocation {},
            ));
        }
        may_copy.push(copies);
        if !supported(&body.counts.copies, copies) {
            return Err(FactsError::Count(body.key.path.clone(), PlaceFact::Copy {}));
        }
    }
    Ok(may_copy)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Report {
    schema: u32,
    run_id: RunId,
    build: FactsBuild,
    bodies: Vec<BodyFacts>,
    gaps: Vec<Gap>,
    assumptions: BTreeSet<Assumption>,
}

impl From<FactsReport> for Report {
    fn from(report: FactsReport) -> Self {
        Self {
            schema: FACTS_SCHEMA,
            run_id: report.run_id,
            build: report.build,
            bodies: report.bodies,
            gaps: report.gaps,
            assumptions: report.assumptions,
        }
    }
}

impl TryFrom<Report> for FactsReport {
    type Error = FactsError;

    fn try_from(wire: Report) -> Result<Self, Self::Error> {
        if wire.schema != FACTS_SCHEMA {
            return Err(FactsError::Schema(wire.schema));
        }

        Self::new(
            wire.run_id,
            wire.build,
            wire.bodies,
            wire.gaps,
            wire.assumptions,
        )
    }
}
