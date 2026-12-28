//! Upper bounds on execution prefixes and normal returns, and cycles that can skip every tick
//!
//! Build a [`Program`] in the same instance namespace as the [`Graph`](crate::graph::Graph).
//! Split at each call and tick, including ones in cleanups. Use [`analyze`] once, then query
//! any number of entries. Supply every possible transfer. A [return budget](ReturnBudget)
//! names the failure block that the engine adds to every normal exit of its region.
//!
//! [Metered](Steps::Metered) means every cycle crosses a marked successful charge.
//! To bound a loop by its caller's finite budget, mark only positive spends from that
//! budget or its loans. The driver must also report budget creation within the contract.
//! For example, a loop can pass a fresh `Steps::new(1)` to a shared helper on every
//! iteration. The helper spends a step each time without depleting the caller's budget.
//!
//! Counts include work on unwind and before divergence. A run-time allocation limit applies
//! only to a completed normal call. It cannot bound a prefix, a panic or an unguarded drop.
//! Unknown facts are independent and take precedence over all count results for that fact.

mod algebra;
mod count;
mod flow;
mod guarded;
mod input;
mod scc;
mod steps;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::graph::{NodeId, UnknownReason};
use flow::{Exit, Flow};

pub use input::{
    Block, BlockId, Body, Edge, End, Event, Fact, InputError, Metric, Program, ReturnBudget,
};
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

/// Maximum of one kind of event for the specified set of paths
pub type Bound = algebra::Value<Arc<Cycle>, Unknown>;

/// Whether every reachable cycle must spend a step
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Steps {
    /// No cycle is reachable
    Acyclic,
    /// Every cycle crosses a marked success. Check budget creation separately
    Metered,
    /// One witness, with all regions available through [`Analysis::unticked`]
    Unticked(Arc<Cycle>),
    /// A missing fact can hide a cycle, even when other cycles are known
    Unknown(Unknown),
}

/// Event bounds for one set of paths
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counts {
    /// Heap requests
    pub allocations: Bound,
    /// Logical buffer copies
    pub copies: Bound,
    /// Buffer relocations
    pub relocations: Bound,
}

/// Whether the entry has a path to a normal return
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Returns {
    /// Every path diverges, stops or unwinds
    Never,
    /// Bounds for the paths that can reach a normal return
    Possible(Counts),
}

/// Results for one entry, independent of which limits its contract asks for
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// All finite prefixes, including work before unwind or divergence
    pub prefixes: Counts,
    /// Normal exits, without assuming the entry's own guard will pass
    pub returns: Returns,
    /// Successful charges on cycles
    pub steps: Steps,
}

/// Shared results for all entries of one program
pub struct Analysis {
    summaries: Vec<Option<Summary>>,
    steps: steps::Index,
}

impl Analysis {
    /// Reachable calls in this frame that can enter a tick-free cycle in the callee
    pub fn calls_to_cycles(&self, entry: NodeId) -> &[(BlockId, NodeId)] {
        self.steps
            .calls
            .get(entry.index())
            .map_or(&[], Vec::as_slice)
    }

    /// Looks up an instance in constant time, including absent descriptions
    pub fn summary(&self, entry: NodeId) -> Summary {
        let missing = Unknown::Missing(entry);
        if let Some(Some(summary)) = self.summaries.get(entry.index()) {
            return summary.clone();
        }
        let counts = Counts {
            allocations: Bound::Unknown(missing),
            copies: Bound::Unknown(missing),
            relocations: Bound::Unknown(missing),
        };
        Summary {
            prefixes: counts.clone(),
            returns: Returns::Possible(counts),
            steps: Steps::Unknown(missing),
        }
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
    let counts = |var| Counts {
        allocations: allocations.at(var).clone(),
        copies: copies.at(var).clone(),
        relocations: relocations.at(var).clone(),
    };
    let steps = steps::Index::new(&flow);
    let summaries = program
        .entries
        .iter()
        .map(|entry| {
            entry.map(|i| Summary {
                prefixes: counts(Exit::Prefix.at(i)),
                returns: if flow.paths[Exit::Return.at(i)].is_empty() {
                    Returns::Never
                } else {
                    Returns::Possible(counts(Exit::Return.at(i)))
                },
                steps: steps.summary(i),
            })
        })
        .collect();
    Analysis { summaries, steps }
}
