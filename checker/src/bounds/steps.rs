//! A prefix either descends into a new frame or stays in this frame. In the latter
//! case a call is one transfer, possible without a tick only for a matching free exit.
//! A cycle in this projection therefore describes either a loop or unbounded descent

use std::{collections::HashSet, sync::Arc};

use super::{
    BlockId, Cycle, Fact, Steps,
    flow::{Exit, Flow, block},
    scc::{Components, Link, Walks},
};
use crate::graph::NodeId;

/// A transfer that can run without a successful tick
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transfer {
    /// Block containing the operation
    pub from: BlockId,
    /// Next block after the transfer
    pub to: BlockId,
    /// True for entry to a new frame, false for a local or matched transfer
    pub descend: bool,
}

/// A maximal strongly connected set of transfers that can skip every tick
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    /// All transfers on cycles in this region
    pub transfers: Vec<Transfer>,
    /// One concrete closed walk
    pub witness: Arc<Cycle>,
}

// share a component's reachable regions across all its callers. A chain with a
// single bad loop then needs one lookup per contract, even for the full list
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Set {
    One(usize),
    Union(usize),
}

pub(super) struct Index {
    pub calls: Vec<Vec<(BlockId, NodeId)>>,
    entries: Vec<Option<Set>>,
    regions: Vec<Region>,
    unions: Vec<Vec<Set>>,
    summaries: Vec<Steps>,
}

impl Index {
    pub fn new(flow: &Flow<'_>) -> Self {
        let mut edges = Vec::new();
        let mut free = Vec::new();
        for i in 0..flow.program.blocks.len() {
            let mut all = Vec::new();
            let mut unticked = Vec::new();
            for path in &flow.paths[Exit::Prefix.at(i)] {
                let link = match (path.call, path.next) {
                    (_, Some(to)) => Link {
                        to: block(to),
                        descend: false,
                    },
                    (Some(to), None) => Link {
                        to: block(to),
                        descend: true,
                    },
                    (None, None) => continue,
                };
                all.push(link);
                if !path.charged {
                    unticked.push(link);
                }
            }
            edges.push(all);
            free.push(unticked);
        }
        let components = Components::new(&free);
        let mut walks = Walks::new(&components, &free);
        let mut regions = Vec::new();
        let mut unions = Vec::new();
        let mut region = vec![None; edges.len()];
        let site = |i: usize| flow.program.blocks[i].0;
        for members in &components.groups {
            let mut transfers = Vec::new();
            let mut first = None;
            for &from in members {
                for &link in &free[from] {
                    if components.internal(from, link.to) {
                        if first.is_none() || link.descend {
                            first = Some((from, link));
                        }
                        transfers.push(Transfer {
                            from: site(from),
                            to: site(link.to),
                            descend: link.descend,
                        });
                    }
                }
            }
            if let Some((from, link)) = first {
                for &i in members {
                    region[i] = Some(regions.len());
                }
                let witness = Arc::new(walks.through(from, link, site));
                regions.push(Region { transfers, witness });
            }
        }

        // a successful charge on the way to a loop does not protect the loop itself
        let full = Components::new(&edges);
        let mut summaries = vec![Steps::Acyclic; edges.len()];
        let mut reachable = vec![None; edges.len()];
        for members in &full.groups {
            let mut result = Steps::Acyclic;
            let mut children = Vec::new();
            let mut seen = HashSet::new();
            for &from in members {
                if let Some(reason) = flow.unknown(from, Fact::Steps) {
                    result = Steps::Unknown(reason);
                }
                if let Some(id) = region[from]
                    && seen.insert(Set::One(id))
                {
                    children.push(Set::One(id));
                    result = result.join(Steps::Unticked(Arc::clone(&regions[id].witness)));
                }
                for link in &edges[from] {
                    let next = if full.internal(from, link.to) {
                        Steps::Metered
                    } else {
                        if let Some(id) = reachable[link.to]
                            && seen.insert(id)
                        {
                            children.push(id);
                        }
                        summaries[link.to].clone()
                    };
                    result = result.join(next);
                }
            }
            let set = match children.as_slice() {
                [] => None,
                [only] => Some(*only),
                _ => {
                    unions.push(children);
                    Some(Set::Union(unions.len() - 1))
                }
            };
            for &i in members {
                summaries[i] = result.clone();
                reachable[i] = set;
            }
        }
        // keep the actual call sites for reports, including calls after a charge
        let mut calls = vec![vec![]; flow.program.entries.len()];
        let mut visited = vec![false; edges.len()];
        for &entry in flow.program.entries.iter().flatten() {
            if reachable[entry].is_none() {
                continue;
            }
            let mut pending = vec![entry];
            while let Some(i) = pending.pop() {
                if std::mem::replace(&mut visited[i], true) {
                    continue;
                }
                for link in &edges[i] {
                    if reachable[link.to].is_none() {
                        continue;
                    }
                    if link.descend {
                        calls[site(i).function.index()].push((site(i), site(link.to).function));
                    } else {
                        pending.push(link.to);
                    }
                }
            }
        }
        Self {
            calls,
            entries: flow
                .program
                .entries
                .iter()
                .map(|entry| entry.and_then(|i| reachable[i]))
                .collect(),
            regions,
            unions,
            summaries,
        }
    }

    pub fn summary(&self, i: usize) -> Steps {
        self.summaries[i].clone()
    }

    pub fn regions(&self, entry: NodeId) -> Vec<&Region> {
        let Some(&Some(start)) = self.entries.get(entry.index()) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut work = vec![start];
        let mut output = Vec::new();
        while let Some(i) = work.pop() {
            if !seen.insert(i) {
                continue;
            }
            match i {
                Set::One(region) => output.push(&self.regions[region]),
                Set::Union(group) => work.extend(self.unions[group].iter().rev().copied()),
            }
        }
        output
    }
}

impl Steps {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown(reason), _) | (_, Self::Unknown(reason)) => Self::Unknown(reason),
            (Self::Unticked(cycle), _) | (_, Self::Unticked(cycle)) => Self::Unticked(cycle),
            (Self::Metered, _) | (_, Self::Metered) => Self::Metered,
            _ => Self::Acyclic,
        }
    }
}
