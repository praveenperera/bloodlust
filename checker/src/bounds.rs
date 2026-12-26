//! Upper bounds on finite execution prefixes and cycles that can skip every successful tick
//!
//! Build a [`Program`] in the same instance namespace as the [`Graph`](crate::graph::Graph).
//! Split at each call and tick, including ones in cleanups. Use [`analyze`] once, then query
//! any number of entries. The driver must supply every possible transfer, including guard
//! failure, and mark success only for positive charges to a budget from the caller.
//!
//! Counts include work on unwind and before divergence. A run-time allocation limit applies
//! only to a completed normal call. It cannot bound a prefix, a panic or an unguarded drop.
//! Unknown facts are independent and take precedence over all count results for that fact.

mod algebra;
mod count;
mod flow;
mod input;
mod scc;
mod steps;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::graph::{NodeId, UnknownReason};
use flow::{Exit, Flow};

pub use input::{Block, BlockId, Body, Edge, End, Event, Fact, InputError, Metric, Program};
pub use steps::{Region, Transfer};

/// Missing evidence for a particular result
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unknown {
    /// No description for this instance
    Missing(NodeId),
    /// An operation with a fact that the driver could not establish
    Operation(BlockId, UnknownReason),
}

/// A closed walk, with its first block repeated at the end
///
/// A call followed by its continuation stands for a complete execution of the callee.
/// An edge into a callee stands for descent into a new frame
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cycle {
    /// Blocks in execution order, suitable for lookup with [`Program::block`]
    pub path: Vec<BlockId>,
    /// Whether the walk enters another frame without matching its return
    pub recursive: bool,
}

/// Maximum of one kind of event over all finite prefixes
pub type Bound = algebra::Value<Arc<Cycle>, Unknown>;

/// Whether every reachable cycle must spend a step
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Steps {
    /// No cycle is reachable
    Acyclic,
    /// Every cycle crosses a successful charge
    Metered,
    /// One witness, with all regions available through [`Analysis::unticked`]
    Unticked(Arc<Cycle>),
    /// A missing fact can hide a cycle, even when other cycles are known
    Unknown(Unknown),
}

/// Results for one entry, independent of which limits its contract asks for
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// Heap requests
    pub allocations: Bound,
    /// Logical buffer copies
    pub copies: Bound,
    /// Buffer relocations
    pub relocations: Bound,
    /// Successful charges on cycles
    pub steps: Steps,
}

/// Shared results for all entries of one program
pub struct Analysis {
    summaries: Vec<Option<Summary>>,
    steps: steps::Index,
}

impl Analysis {
    /// Looks up an instance in constant time, including absent descriptions
    pub fn summary(&self, entry: NodeId) -> Summary {
        let missing = Unknown::Missing(entry);
        self.summaries
            .get(entry.index())
            .cloned()
            .flatten()
            .unwrap_or(Summary {
                allocations: Bound::Unknown(missing),
                copies: Bound::Unknown(missing),
                relocations: Bound::Unknown(missing),
                steps: Steps::Unknown(missing),
            })
    }

    /// Lists every reachable region with a tick-free cycle, including under unknowns
    ///
    /// Expands shared lists only on demand. Each region contains all its cyclic
    /// transfers, so even exponentially many overlapping cycles have a linear representation
    pub fn unticked(&self, entry: NodeId) -> Vec<&Region> {
        self.steps.regions(entry)
    }
}

/// Computes the summaries together without expanding calls or enumerating paths
pub fn analyze(program: &Program) -> Analysis {
    let flow = Flow::new(program);
    let allocations = count::solve(&flow, Metric::Allocation);
    let copies = count::solve(&flow, Metric::Copy);
    let relocations = count::solve(&flow, Metric::Relocation);
    let steps = steps::Index::new(&flow);
    let summaries = program
        .entries
        .iter()
        .map(|entry| {
            entry.map(|i| Summary {
                allocations: allocations.at(Exit::Prefix.at(i)).clone(),
                copies: copies.at(Exit::Prefix.at(i)).clone(),
                relocations: relocations.at(Exit::Prefix.at(i)).clone(),
                steps: steps.summary(i),
            })
        })
        .collect();
    Analysis { summaries, steps }
}
