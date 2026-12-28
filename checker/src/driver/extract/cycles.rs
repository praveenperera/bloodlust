//! Recover the local places of an already judged step failure

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    num::NonZeroU64,
};

use bloodlust_checker::{
    bounds::{Analysis, BlockId, Region},
    graph::{NodeId, Owner, PlaceId},
    report::{Evidence, Witness, WitnessStep},
};

use super::{Sources, edges};

/// A block can be the head of a loop and also end in a call. Each needs its own charge
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Loop,
    Call,
}

/// In each frame, iteratively walk the free transfers and keep each loop head once,
/// even for several continue statements
fn loop_heads(region: &Region) -> Vec<BlockId> {
    let mut local = HashMap::<_, Vec<_>>::new();
    let mut result = Vec::new();
    for edge in region.transfers.iter().filter(|edge| !edge.descend) {
        local.entry(edge.from).or_default().push(edge.to);
    }
    let mut starts: Vec<_> = local.keys().copied().collect();
    starts.sort_by_key(|id| (id.function.index(), id.index));
    let mut seen = HashSet::new();
    let mut active = HashSet::new();
    for start in starts {
        if !seen.insert(start) {
            continue;
        }
        active.insert(start);
        let mut stack = vec![(start, local[&start].iter())];
        while let Some((at, next)) = stack.last_mut() {
            if let Some(&to) = next.next() {
                if active.contains(&to) {
                    result.push(to);
                } else if seen.insert(to)
                    && let Some(links) = local.get(&to)
                {
                    active.insert(to);
                    stack.push((to, links.iter()));
                }
            } else {
                active.remove(at);
                stack.pop();
            }
        }
    }
    result
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Source(Kind, PlaceId),
    Block(NodeId, usize),
}

impl Sources<'_> {
    /// Loop heads and recursive calls that the source contains
    fn cycle_sources(&self, region: &Region) -> Vec<(Kind, BlockId)> {
        let calls = region
            .transfers
            .iter()
            .filter(|edge| edge.descend && !self.enters_guard(edge.from, edge.to.function))
            .map(|edge| (Kind::Call, edge.from));
        let loops = loop_heads(region).into_iter().map(|at| (Kind::Loop, at));
        calls.chain(loops).collect()
    }

    /// True for the call that connects a function to its own guarded region
    fn enters_guard(&self, at: BlockId, target: NodeId) -> bool {
        at.function != target
            && self.origins[at.function.index()] == self.origins[target.index()]
            && self
                .program
                .block(at)
                .is_some_and(|block| block.site.is_none())
    }

    fn cycle_site(&self, at: BlockId) -> Option<PlaceId> {
        self.cycle_sites
            .get(&BlockId {
                function: self.origins[at.function.index()],
                ..at
            })
            .copied()
    }

    fn cycle_step(&self, at: BlockId, target: NodeId) -> Option<(WitnessStep, Option<PlaceId>)> {
        let from = self.origins[at.function.index()];
        let to = self.origins[target.index()];
        let site = self.cycle_site(at);
        let location = self.program.block(at)?.site.as_ref();
        if self.enters_guard(at, target) {
            return None;
        }
        let edge = edges(self.original, from)
            .iter()
            .filter(|edge| edge.callee == to)
            .min_by_key(|edge| {
                (
                    edge.site.as_ref().map(|s| s.id) != site,
                    edge.site.as_ref().map(|s| &s.location) != location,
                )
            })?;
        let node = &self.original.nodes()[to.index()];
        Some((
            WitnessStep {
                callee: node.label.clone(),
                owner: node.owner,
                kind: edge.kind,
                path: edge.path,
                site: edge.site.as_ref().map(|s| s.location.clone()),
            },
            edge.site.as_ref().map(|s| s.id),
        ))
    }

    pub(super) fn cycle_places(
        &self,
        entry: NodeId,
        analysis: &Analysis,
        regions: &[&Region],
    ) -> Evidence {
        // the same function can have a metered and an unmetered instance, depending
        // on its budget argument. Follow only calls in this root's step analysis
        let mut incoming = HashMap::<_, Vec<_>>::new();
        let mut prefix = HashMap::new();
        let mut queue = VecDeque::from([entry]);
        while let Some(id) = queue.pop_front() {
            for &(at, child) in analysis.calls_to_cycles(id) {
                incoming.entry(child).or_default().push(at);
                if child != entry
                    && let std::collections::hash_map::Entry::Vacant(slot) = prefix.entry(child)
                {
                    slot.insert(at);
                    queue.push_back(child);
                }
            }
        }
        let local = |id: NodeId| {
            self.original.nodes()[self.origins[id.index()].index()].owner == Owner::Local
        };
        let mut places = BTreeMap::new();
        let mut suffix = HashMap::new();
        let mut pending = VecDeque::new();
        let mut seen = HashSet::new();
        for (kind, at) in regions.iter().flat_map(|r| self.cycle_sources(r)) {
            if local(at.function) || seen.insert(at.function) {
                pending.push_back((kind, at, at));
            }
        }
        // stop each reverse path at the last local call, sharing its external tail
        while let Some((kind, at, end)) = pending.pop_front() {
            if !local(at.function) && at.function != entry {
                for &caller in incoming.get(&at.function).into_iter().flatten() {
                    if local(caller.function) || seen.insert(caller.function) {
                        suffix.insert(caller, at);
                        pending.push_back((Kind::Call, caller, end));
                    }
                }
                continue;
            }
            let mut steps = Vec::new();
            let mut id = at.function;
            while let Some(&call) = prefix.get(&id) {
                if let Some((step, _)) = self.cycle_step(call, id) {
                    steps.push(step);
                }
                id = call.function;
            }
            steps.reverse();
            let place = steps.len();
            let mut key = self
                .cycle_site(at)
                .map(|site| Place::Source(kind, site))
                .unwrap_or(Place::Block(self.origins[at.function.index()], at.index));
            let mut current = at;
            while current != end {
                let next = suffix[&current];
                if let Some((step, site)) = self.cycle_step(current, next.function) {
                    if current == at
                        && let Some(site) = site
                    {
                        key = Place::Source(kind, site);
                    }
                    steps.push(step);
                }
                current = next;
            }
            let position = self.position(end);
            places.entry(key).or_insert(Witness {
                place,
                steps,
                operation: position.function,
                rule: None,
                site: position.site,
            });
        }
        let count = NonZeroU64::new(places.len() as u64).expect("a reachable cycle has a place");
        Evidence::new(count, places.into_values().collect()).expect("one path per cycle place")
    }
}
