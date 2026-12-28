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

/// A recursive descent is itself a place. In a frame, iteratively walk the free
/// transfers and keep each loop head once, even for several continue statements
fn sites(region: &Region) -> Vec<BlockId> {
    let mut local = HashMap::<_, Vec<_>>::new();
    let mut result = Vec::new();
    for edge in &region.transfers {
        if edge.descend {
            result.push(edge.from);
        } else {
            local.entry(edge.from).or_default().push(edge.to);
        }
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
    Source(PlaceId),
    Block(NodeId, usize),
}

impl Sources<'_> {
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
        // synthetic guard frames have no call in the source graph
        if from == to && at.function != target && location.is_none() {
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
        for at in regions.iter().flat_map(|r| sites(r)) {
            if local(at.function) || seen.insert(at.function) {
                pending.push_back((at, at));
            }
        }
        // stop each reverse path at the last local call, sharing its external tail
        while let Some((at, end)) = pending.pop_front() {
            if !local(at.function) && at.function != entry {
                for &caller in incoming.get(&at.function).into_iter().flatten() {
                    if local(caller.function) || seen.insert(caller.function) {
                        suffix.insert(caller, at);
                        pending.push_back((caller, end));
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
                .map(Place::Source)
                .unwrap_or(Place::Block(self.origins[at.function.index()], at.index));
            let mut current = at;
            while current != end {
                let next = suffix[&current];
                if let Some((step, site)) = self.cycle_step(current, next.function) {
                    if current == at
                        && let Some(site) = site
                    {
                        key = Place::Source(site);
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
