//! What every function of one target can do, without asking for a contract
//!
//! A [`FactsReport`] lists each body of the checked crate once, with the places in its own source
//! and the bodies that it runs. Everything that a body can do comes from one of its places or from a
//! body that it runs, so no list of places has to be repeated or cut

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{
    graph::{SourceLocation, Unknown, UnknownReason},
    policy::{
        CompilerCommit, FeatureSet, HostTriple, PackageName, Profile, RootPath, RuleId, RunId,
        Service, Target,
    },
    quantities::Count,
    report::{Assumption, CheckScope, Inferred},
};

pub mod compare;
pub mod selection;
#[path = "facts/stored.rs"]
mod stored;
pub mod suggest;

pub use stored::FactsError;

/// Version of the saved format, separate from the one of a check result
pub const FACTS_SCHEMA: u32 = 1;

/// Build that the facts hold for
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactsBuild {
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
    /// Version of the rules that classified the operations
    pub rules_version: u32,
}

/// Closure below a function, constant or static, or below another closure
///
/// Numbers follow the source, separately for closures and constants in each body
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Closure {
    /// Unnamed constants around this closure, outermost first
    pub constants: Vec<u32>,
    /// Number in the innermost of them
    pub number: u32,
}

/// Name of one body, which stays the same when other code moves around it
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyKey {
    /// Function, constant or static that the body belongs to
    pub path: RootPath,
    /// Closures that lead to this body, outermost first, empty for the function itself
    pub closures: Vec<Closure>,
    /// Concrete type and constant arguments, empty for the function as it is written
    pub arguments: Vec<String>,
}

/// Something that one place in the source can do
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PlaceFact {
    /// It can use a service
    Service {
        /// Service that it can use
        service: Service,
    },
    /// It can request heap storage
    Allocation {},
    /// It can wait for a lock, another thread, a timer or I/O
    Wait {},
    /// It is a listed source of variation
    Variation {},
    /// It counts as a logical copy
    Copy {},
    /// It can do something that was not established
    Unknown {
        /// Missing fact
        unknown: Unknown,
    },
}

/// Place in the source of the checked crate where a fact starts
///
/// Calls through dependencies and local bodies without a matching entry count at the call site
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    /// What can happen here
    pub fact: PlaceFact,
    /// Operation that does it, such as `std::time::Instant::now`
    pub operation: String,
    /// Rule that classified the operation, when one did
    pub rule: Option<RuleId>,
    /// Position, or `None` in generated code without one
    pub source: Option<SourceLocation>,
    /// Intermediate functions, including local ones with different inputs or no entry
    pub through: Vec<String>,
}

/// Upper bounds for any execution, also one that unwinds or never returns
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyCounts {
    /// Heap requests, including requests for growth
    pub allocations: Count,
    /// Logical copies of buffers
    pub copies: Count,
}

/// What one body can do
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyFacts {
    /// Name of the body, unique in a report
    pub key: BodyKey,
    /// Position of its definition, or `None` in generated code without one
    pub source: Option<SourceLocation>,
    /// Whether some operations depend on the caller of a generic function
    pub scope: CheckScope,
    /// Everything that it can do, itself or through a body that it runs
    pub inferred: Inferred,
    /// Bounds with the bodies that it runs, the same kind of result as for a contract
    pub counts: BodyCounts,
    /// Places in its own source
    pub places: Vec<Place>,
    /// Positions in [`FactsReport::bodies`] of the bodies that it can run next
    ///
    /// The edge skips dependencies and local calls without a matching entry. Their operations
    /// appear at the call site with the intermediate names in [`Place::through`]
    pub runs: BTreeSet<usize>,
}

/// Why a body has no facts
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GapReason {
    /// Body of an `async` function, block or closure
    Async,
    /// Closure whose execution the checker could not follow
    NotFollowed,
    /// The analysis stopped at its limit of instances or edges
    ExpansionCap,
    /// Form that cannot have a contract either
    UnsupportedForm,
}

/// Body that the report names without facts
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    /// Identity of the body, absent only when its path cannot be represented
    pub key: Option<BodyKey>,
    /// Name for a reader
    pub name: String,
    /// Position of its definition, or `None` in generated code without one
    pub source: Option<SourceLocation>,
    /// Why it has no facts
    pub reason: GapReason,
}

/// Facts of every body in one target, which agree with their places
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "stored::Report", into = "stored::Report")]
pub struct FactsReport {
    run_id: RunId,
    build: FactsBuild,
    bodies: Vec<BodyFacts>,
    gaps: Vec<Gap>,
    assumptions: BTreeSet<Assumption>,
    // a reachable copy can have an unknown count and no flag in Inferred
    may_copy: Vec<bool>,
}

impl FactsReport {
    /// Builds a report with bodies in the order of their keys
    ///
    /// # Errors
    ///
    /// Fails on repeated keys, unsorted bodies, missing edges or inconsistent evidence
    pub fn new(
        run_id: RunId,
        build: FactsBuild,
        bodies: Vec<BodyFacts>,
        gaps: Vec<Gap>,
        assumptions: BTreeSet<Assumption>,
    ) -> Result<Self, FactsError> {
        let may_copy = stored::verify(&bodies, &gaps)?;

        Ok(Self {
            run_id,
            build,
            bodies,
            gaps,
            assumptions,
            may_copy,
        })
    }

    /// Returns the run that the report belongs to
    pub const fn run_id(&self) -> &RunId {
        &self.run_id
    }

    /// Returns the build that the facts hold for
    pub const fn build(&self) -> &FactsBuild {
        &self.build
    }

    /// Returns every body with facts, in the order of their keys
    pub fn bodies(&self) -> &[BodyFacts] {
        &self.bodies
    }

    pub(crate) fn reachable(&self, index: usize) -> BTreeSet<PlaceFact> {
        let mut facts = stored::claims(&self.bodies[index].inferred);
        if self.may_copy[index] {
            facts.insert(PlaceFact::Copy {});
        }
        facts
    }

    /// Returns every body without facts
    pub fn gaps(&self) -> &[Gap] {
        &self.gaps
    }

    /// Number of entries with missing facts or a gap because the walk reached a limit
    pub fn affected_by_limit(&self) -> usize {
        self.gaps
            .iter()
            .filter(|gap| gap.reason == GapReason::ExpansionCap)
            .count()
            + self
                .bodies
                .iter()
                .filter(|body| {
                    body.inferred
                        .unknowns
                        .iter()
                        .any(|u| u.reason == UnknownReason::ExpansionCap)
                })
                .count()
    }

    /// Returns the boundaries that the facts depend on
    pub const fn assumptions(&self) -> &BTreeSet<Assumption> {
        &self.assumptions
    }
}
