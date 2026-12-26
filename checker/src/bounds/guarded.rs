//! Refine one recursive component whose independent maximum exceeds a guard.
//! The equations are maxima of sums of nonnegative counts. A child contributes
//! its count or the smaller of its count and its limit. A guard never caps the
//! entry being checked, only a completed call within a finite derivation

use std::sync::Arc;

use super::{
    BlockId, Bound,
    algebra::{Component, Internal},
    scc::{Components, Link, Walks},
};

#[derive(Clone, Copy)]
pub(super) struct Term {
    pub link: Link,
    pub limit: Option<u64>,
}

impl Term {
    pub fn charge(self, values: &[Bound]) -> Bound {
        let value = values[self.link.to].clone();
        match self.limit {
            Some(limit) => value.guarded(limit),
            None => value,
        }
    }
}

pub(super) struct Rule {
    pub base: Bound,
    call: Option<Term>,
    next: Option<Term>,
}

impl Rule {
    pub fn new(base: Bound) -> Self {
        Self {
            base,
            call: None,
            next: None,
        }
    }

    pub fn insert(&mut self, term: Term) {
        if term.link.descend {
            self.call = Some(term);
        } else {
            self.next = Some(term);
        }
    }

    fn terms(&self) -> impl Iterator<Item = Term> {
        self.call.into_iter().chain(self.next)
    }
}

// after removing zero limits, every link preserves a positive contribution.
// every alternative is productive, so siblings can always complete
fn positive(rules: &[Vec<Rule>]) -> Vec<bool> {
    let mut users = vec![vec![]; rules.len()];
    let mut work = vec![];
    for (from, options) in rules.iter().enumerate() {
        for rule in options {
            if rule.base.positive() {
                work.push(from);
            }
            for term in rule.terms() {
                users[term.link.to].push(from);
            }
        }
    }
    let mut reachable = vec![false; rules.len()];
    while let Some(i) = work.pop() {
        if !reachable[i] {
            reachable[i] = true;
            work.extend(&users[i]);
        }
    }
    reachable
}

struct Edge {
    from: usize,
    to: usize,
    gain: bool,
    // keep the original callee when contracting components
    guard: Option<(u64, usize)>,
}

// for a guard of size L, consider only links that pass at least L. If the
// guard is on a cycle in a component with a positive context, repeat that
// context to obtain at least L in the count equations. Each trip adds at
// least one until L, and every path inside preserves at least L thereafter.
// replacing the guarded contribution by L is therefore exact, even if other
// guards are present. This argument uses finite derivations, not an assumed
// bound for the recursive call
fn saturate(gain: Vec<bool>, edges: Vec<Edge>, saturated: &mut [bool]) {
    let limits = edges.iter().filter_map(|e| e.guard.map(|(limit, _)| limit));
    let Some(low) = limits.clone().min() else {
        return;
    };
    let high = limits.max().expect("at least one limit");
    let threshold = low + (high - low).div_ceil(2);
    let upper = |e: &Edge| e.guard.is_none_or(|(limit, _)| limit >= threshold);
    let mut graph = vec![vec![]; gain.len()];
    for edge in edges.iter().filter(|e| upper(e)) {
        graph[edge.from].push(Link {
            to: edge.to,
            descend: false,
        });
    }
    let components = Components::new(&graph);
    drop(graph);
    let mut merged = vec![false; components.groups.len()];
    for (i, &grows) in gain.iter().enumerate() {
        merged[components.group[i]] |= grows;
    }
    for edge in &edges {
        if upper(edge) && components.internal(edge.from, edge.to) {
            merged[components.group[edge.from]] |= edge.gain;
        }
    }
    if low == high {
        for edge in edges {
            if let Some((_, callee)) = edge.guard
                && components.internal(edge.from, edge.to)
                && merged[components.group[edge.from]]
            {
                saturated[callee] = true;
            }
        }
        return;
    }
    // a higher link between components cannot close a cycle at a higher
    // threshold. Keep it only in the contracted lower graph. Each link goes
    // to one subproblem per bit, and isolated vertices are discarded
    let mut higher = vec![];
    let mut lower = vec![];
    for mut edge in edges {
        if upper(&edge) {
            if components.internal(edge.from, edge.to) {
                higher.push(edge);
                continue;
            }
            edge.guard = None;
        }
        edge.from = components.group[edge.from];
        edge.to = components.group[edge.to];
        lower.push(edge);
    }
    drop(components);
    refine(gain, higher, saturated);
    refine(merged, lower, saturated);
}

fn refine(gain: Vec<bool>, mut edges: Vec<Edge>, saturated: &mut [bool]) {
    let mut ids = vec![None; gain.len()];
    let mut active = vec![];
    for edge in &mut edges {
        for v in [&mut edge.from, &mut edge.to] {
            *v = *ids[*v].get_or_insert_with(|| {
                active.push(gain[*v]);
                active.len() - 1
            });
        }
    }
    drop(ids);
    drop(gain);
    saturate(active, edges, saturated);
}

fn cut(rules: &mut [Vec<Rule>]) {
    for rule in rules.iter_mut().flatten() {
        if rule.call.is_some_and(|call| call.limit == Some(0)) {
            rule.call = None;
        }
    }
    let positive = positive(rules);
    let mut edges = vec![];
    for (from, options) in rules.iter().enumerate() {
        for rule in options {
            for term in rule.terms() {
                let sibling = if term.link.descend {
                    rule.next
                } else {
                    rule.call
                };
                edges.push(Edge {
                    from,
                    to: term.link.to,
                    gain: rule.base.positive() || sibling.is_some_and(|s| positive[s.link.to]),
                    guard: term.limit.map(|limit| (limit, term.link.to)),
                });
            }
        }
    }
    let mut saturated = vec![false; rules.len()];
    saturate(vec![false; rules.len()], edges, &mut saturated);
    for rule in rules.iter_mut().flatten() {
        if let Some(call) = rule.call
            && let Some(limit) = call.limit
            && saturated[call.link.to]
        {
            rule.base = rule.base.clone().add(Bound::Finite(limit));
            rule.call = None;
        }
    }
}

// in any remaining component with a guard, a positive context would have
// saturated its smallest guard. Thus internal links can only forward a cost,
// possibly reducing it. The largest pending cost is final, since no further
// path can increase it. Use a monotone radix queue to avoid sorting the costs
struct Pending {
    top: u128,
    buckets: [Vec<(usize, Bound)>; 66],
}

fn priority(value: &Bound) -> u128 {
    match value {
        Bound::Finite(n) => u128::from(*n),
        Bound::Overflow => 1 << 64,
        Bound::Repeated(_) => (1 << 64) + 1,
        Bound::Unknown(_) => unreachable!("unknowns settle before refinement"),
    }
}

impl Pending {
    fn new() -> Self {
        Self {
            top: (1 << 64) + 1,
            buckets: std::array::from_fn(|_| vec![]),
        }
    }

    fn push(&mut self, var: usize, value: Bound) {
        let key = priority(&value);
        debug_assert!(key <= self.top);
        let bucket = u128::BITS - (self.top ^ key).leading_zeros();
        self.buckets[bucket as usize].push((var, value));
    }

    fn pop(&mut self) -> Option<(usize, Bound)> {
        if self.buckets[0].is_empty() {
            let bucket = self.buckets.iter_mut().find(|b| !b.is_empty())?;
            self.top = bucket.iter().map(|(_, v)| priority(v)).max()?;
            // all entries now share one more leading bit with the maximum
            for (var, value) in std::mem::take(bucket) {
                self.push(var, value);
            }
        }
        self.buckets[0].pop()
    }
}

pub(super) fn solve(mut rules: Vec<Vec<Rule>>, site: impl Fn(usize) -> BlockId) -> Vec<Bound> {
    cut(&mut rules);
    let graph: Vec<Vec<_>> = rules
        .iter()
        .map(|options| {
            options
                .iter()
                .flat_map(Rule::terms)
                .map(|term| term.link)
                .collect()
        })
        .collect();
    let parts = Components::new(&graph);
    let mut walks = Walks::new(&parts, &graph);
    let mut values = vec![Bound::Finite(0); rules.len()];
    let mut users = vec![vec![]; rules.len()];
    let mut settled = vec![false; rules.len()];
    for members in &parts.groups {
        let mut component = Component::new();
        let mut guarded = false;
        for &var in members {
            let mut base = Bound::Finite(0);
            for rule in &rules[var] {
                let mut context = rule.base.clone();
                let mut internal = Internal::None;
                for term in rule.terms() {
                    let link = term.link;
                    if parts.internal(var, link.to) {
                        internal = internal.include((var, link));
                        guarded |= term.limit.is_some();
                        users[link.to].push((var, term));
                    } else {
                        context = context.add(term.charge(&values));
                    }
                }
                base = base.choice(context.clone());
                component = component.include(context, internal);
            }
            values[var] = base;
        }
        if !guarded {
            let best = component.finish(|(from, link)| Arc::new(walks.through(from, link, &site)));
            for &var in members {
                values[var] = best.clone();
            }
            continue;
        }
        let mut pending = Pending::new();
        for &var in members {
            pending.push(var, values[var].clone());
        }
        while let Some((var, value)) = pending.pop() {
            if !settled[var] {
                settled[var] = true;
                values[var] = value;
                for &(user, term) in &users[var] {
                    pending.push(user, term.charge(&values));
                }
            }
        }
    }
    values
}
