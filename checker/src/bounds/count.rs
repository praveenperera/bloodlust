//! Solve the maximum of sums over productive alternatives. In a component
//! without internal limits every variable dominates every other one, so
//! their maxima are equal.
//! Remove internal children and take the largest remaining sum. If a removed child has
//! positive context, that context can be repeated arbitrarily often. Otherwise every
//! internal rule just forwards one value (or adds zeros), and the maximum is final

use std::sync::Arc;

use super::{
    Bound, Event, Fact, Metric,
    algebra::{Component, Internal},
    flow::{Exit, Flow, Path, block},
    guarded::{self, Rule, Term},
    scc::{Components, Link, Walks},
};

impl Path {
    fn limit(self, flow: &Flow<'_>) -> Option<u64> {
        let call = self.call?;
        if call == Exit::Return.at(block(call)) {
            let id = flow.program.blocks[block(call)].0.function;
            flow.program.budgets[id.index()].map(|guard| guard.limit)
        } else {
            None
        }
    }

    fn links(self) -> impl Iterator<Item = Link> {
        let callee = self.call.map(|to| Link { to, descend: true });
        callee
            .into_iter()
            .chain(self.next.map(|to| Link { to, descend: false }))
    }
}

fn local(flow: &Flow<'_>, i: usize, metric: Metric) -> Bound {
    if let Some(reason) = flow.unknown(i, Fact::Count(metric)) {
        return Bound::Unknown(reason);
    }
    let body = flow.program.blocks[i]
        .1
        .as_ref()
        .expect("missing bodies have unknown counts");
    body.events
        .iter()
        .filter(|&&event| event == Event::Count(metric))
        .fold(Bound::Finite(0), |cost, _| cost.add(Bound::Finite(1)))
}

pub(super) struct Solution {
    values: Vec<Bound>,
}

impl Solution {
    pub fn at(&self, var: usize) -> &Bound {
        &self.values[var]
    }
}

pub(super) fn solve(flow: &Flow<'_>, metric: Metric) -> Solution {
    let edges: Vec<Vec<_>> = flow
        .paths
        .iter()
        .map(|paths| paths.iter().flat_map(|path| path.links()).collect())
        .collect();
    let components = Components::new(&edges);
    let mut walks = Walks::new(&components, &edges);
    let mut values = vec![Bound::Finite(0); edges.len()];
    let mut position = vec![0; edges.len()];
    let site = |var| flow.program.blocks[block(var)].0;
    for members in &components.groups {
        // lower components have their final values, including nested limits. The
        // independent proof ignores only the limits within this component
        let mut component = Component::new();
        let mut smallest = None;
        for (index, &var) in members.iter().enumerate() {
            position[var] = index;
            let cost = local(flow, block(var), metric);
            for &path in &flow.paths[var] {
                let mut context = cost.clone();
                let mut internal = Internal::None;
                for link in path.links() {
                    let limit = if metric == Metric::Allocation && link.descend {
                        path.limit(flow)
                    } else {
                        None
                    };
                    if components.internal(var, link.to) {
                        internal = internal.include((var, link));
                        if let Some(n) = limit {
                            smallest = Some(smallest.map_or(n, |m: u64| m.min(n)));
                        }
                    } else {
                        context = context.add(Term { link, limit }.charge(&values));
                    }
                }
                component = component.include(context, internal);
            }
        }
        let independent =
            component.finish(|(from, link)| Arc::new(walks.through(from, link, site)));
        // if no guard can change the result, all members have the same maximum.
        // unknown information crosses every dependency, even a zero limit
        if smallest.is_none_or(|limit| {
            matches!(independent, Bound::Unknown(_))
                || matches!(independent, Bound::Finite(n) if n <= limit)
        }) {
            for &var in members {
                values[var] = independent.clone();
            }
            continue;
        }

        // only recursive allocation components with a binding limit need a local
        // system. Keep all finished children as constants throughout refinement
        let rules = members
            .iter()
            .map(|&var| {
                let cost = local(flow, block(var), metric);
                flow.paths[var]
                    .iter()
                    .map(|&path| {
                        let mut rule = Rule::new(cost.clone());
                        for link in path.links() {
                            let limit = if link.descend { path.limit(flow) } else { None };
                            if components.internal(var, link.to) {
                                let link = Link {
                                    to: position[link.to],
                                    ..link
                                };
                                rule.insert(Term { link, limit });
                            } else {
                                rule.base = rule.base.add(Term { link, limit }.charge(&values));
                            }
                        }
                        rule
                    })
                    .collect()
            })
            .collect();
        let refined = guarded::solve(rules, |i| site(members[i]));
        for (&var, value) in members.iter().zip(refined) {
            values[var] = value;
        }
    }
    Solution { values }
}
