//! Solve the maximum of sums over productive alternatives. Inside a strongly connected
//! component every variable dominates every other one, so their maxima are equal.
//! Remove internal children and take the largest remaining sum. If a removed child has
//! positive context, that context can be repeated arbitrarily often. Otherwise every
//! internal rule just forwards one value (or adds zeros), and the maximum is final

use std::sync::Arc;

use super::{
    Bound, Event, Fact, Metric,
    algebra::{Component, Internal},
    flow::{Exit, Flow, Path, block},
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

    fn links(self, recursive_cut: bool) -> impl Iterator<Item = Link> {
        let callee = self
            .call
            .filter(|_| !recursive_cut)
            .map(|to| Link { to, descend: true });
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
    group: Vec<usize>,
    values: Vec<Bound>,
}

impl Solution {
    pub fn at(&self, var: usize) -> &Bound {
        &self.values[self.group[var]]
    }
}

pub(super) fn solve(flow: &Flow<'_>, metric: Metric) -> Solution {
    let unrestricted = evaluate(flow, metric, None);
    if metric != Metric::Allocation || !flow.program.budgets.iter().any(Option::is_some) {
        return unrestricted;
    }
    // a normal return through a recursive call may depend on its caller. Use the
    // independent proof from the first pass on those edges to avoid circular reasoning.
    // between components, the callee is already solved with all its nested limits
    evaluate(flow, metric, Some(&unrestricted))
}

fn evaluate(flow: &Flow<'_>, metric: Metric, unrestricted: Option<&Solution>) -> Solution {
    let cut = |var: usize, path: Path| {
        let proof = unrestricted?;
        let call = path.call?;
        let limit = path.limit(flow)?;
        (proof.group[var] == proof.group[call]).then(|| proof.at(call).clone().guarded(limit))
    };
    let edges: Vec<Vec<_>> = flow
        .paths
        .iter()
        .enumerate()
        .map(|(var, paths)| {
            paths
                .iter()
                .flat_map(|path| path.links(cut(var, *path).is_some()))
                .collect()
        })
        .collect();
    let components = Components::new(&edges);
    let mut walks = Walks::new(&components, &edges);
    let mut values: Vec<Bound> = Vec::with_capacity(components.groups.len());
    for members in &components.groups {
        let mut component = Component::new();
        for &var in members {
            let cost = local(flow, block(var), metric);
            for &path in &flow.paths[var] {
                let replacement = cut(var, path);
                let links = path.links(replacement.is_some());
                let mut context = cost.clone();
                if let Some(value) = replacement {
                    context = context.add(value);
                }
                let mut internal = Internal::None;
                for link in links {
                    if components.internal(var, link.to) {
                        internal = internal.include((var, link));
                    } else {
                        let mut child = values[components.group[link.to]].clone();
                        if link.descend
                            && unrestricted.is_some()
                            && let Some(limit) = path.limit(flow)
                        {
                            child = child.guarded(limit);
                        }
                        context = context.add(child);
                    }
                }
                component = component.include(context, internal);
            }
        }
        values.push(component.finish(|(from, link)| {
            Arc::new(walks.through(from, link, |var| flow.program.blocks[block(var)].0))
        }));
    }
    Solution {
        group: components.group,
        values,
    }
}
