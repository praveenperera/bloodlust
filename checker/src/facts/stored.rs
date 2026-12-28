//! Saved form of the facts, which has to agree with itself before anything reads it

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{BodyFacts, FACTS_SCHEMA, FactsBuild, FactsReport, Gap};
use crate::{
    policy::{RootPath, RunId},
    report::Assumption,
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
    /// A body runs one that the report does not have
    #[error("`{0}` runs a body that is not in the report")]
    MissingBody(RootPath),
}

pub(super) fn verify(bodies: &[BodyFacts]) -> Result<(), FactsError> {
    if let Some([_, body]) = bodies
        .array_windows::<2>()
        .find(|[first, second]| first.key >= second.key)
    {
        return Err(FactsError::Order(body.key.path.clone()));
    }
    match bodies
        .iter()
        .find(|body| body.runs.last().is_some_and(|&next| next >= bodies.len()))
    {
        Some(body) => Err(FactsError::MissingBody(body.key.path.clone())),
        None => Ok(()),
    }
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
