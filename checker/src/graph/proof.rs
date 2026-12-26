//! Meaning of a graph, and the lemmas behind the proofs of the analysis
//!
//! The definitions here say what the analysis has to establish. They never mention how it works, so
//! they can be read without the code

use std::collections::BTreeSet;

use vstd::{
    laws_cmp::{obeys_cmp, obeys_cmp_concrete_eq},
    prelude::*,
    std_specs::btree::btree_set_inv,
};

use super::{
    Edge, Fact, Graph, GraphBuilder, Node, NodeBody, NodeId, Observation, Reach, Root, Source,
    Unknown, Visit,
};
use crate::{
    policy::{
        Contract, Service,
        proof::{is_zero, lists, rank},
    },
    report::{
        Evidence, Inferred, RootReport, Violation, Witness, WitnessStep,
        proof::{is_found, is_violation},
    },
};

verus! {

// ---- what a graph says ----

impl NodeId {
    /// Position of the node
    pub open(super) spec fn at(self) -> int {
        self.0 as int
    }
}

impl Graph {
    /// Nodes in interning order
    pub open(super) spec fn all_nodes(self) -> Seq<Node> {
        self.nodes@
    }

    /// Roots in discovery order
    pub open(super) spec fn all_roots(self) -> Seq<Root> {
        self.roots@
    }
}

impl GraphBuilder {
    /// Labels in interning order, with the description that each one has so far
    pub open(super) spec fn interned(self) -> Seq<(String, Option<NodeBody>)> {
        self.nodes@
    }

    pub open(super) spec fn pending_roots(self) -> Seq<Root> {
        self.roots@
    }
}

/// Whether every handle of a graph leads to one of its nodes
pub open spec fn is_complete(nodes: Seq<Node>, roots: Seq<Root>) -> bool {
    &&& is_closed(nodes)
    &&& forall|i: int|
        0 <= i < roots.len() ==> (#[trigger] roots[i]).entry.at() < nodes.len()
}

/// Resolved calls of a node
pub open spec fn edges(node: Node) -> Seq<Edge> {
    match node.body {
        NodeBody::Analyzed { edges, .. } => edges@,
        NodeBody::Reviewed(_) | NodeBody::Opaque { .. } => Seq::empty(),
    }
}

/// Facts that the driver observed in a node
pub open spec fn observations(node: Node) -> Seq<Observation> {
    match node.body {
        NodeBody::Analyzed { observations, .. } => observations@,
        NodeBody::Opaque { known, .. } => known@,
        NodeBody::Reviewed(_) => Seq::empty(),
    }
}

/// Whether the description of a node contains a fact, leaving out its callees
pub open spec fn establishes(node: Node, fact: Fact) -> bool {
    ||| exists|i: int| 0 <= i < observations(node).len() && #[trigger] observations(node)[i].fact == fact
    ||| match node.body {
        NodeBody::Analyzed { .. } => false,
        NodeBody::Reviewed(leaf) => match fact {
            Fact::Service(service) => lists(leaf.services, service),
            Fact::MayAllocate => leaf.may_allocate,
            Fact::MayExhaust => leaf.may_exhaust,
            Fact::Unknown(_) => false,
        },
        NodeBody::Opaque { missing, .. } => fact == Fact::Unknown(missing),
    }
}

/// Whether one node calls another, over an edge of any kind and path
pub open spec fn calls(nodes: Seq<Node>, caller: int, callee: int) -> bool {
    exists|i: int|
        0 <= i < edges(nodes[caller]).len() && #[trigger] edges(nodes[caller])[i].callee.at()
            == callee
}

pub open spec fn calls_next(nodes: Seq<Node>, path: Seq<int>, i: int) -> bool {
    calls(nodes, path[i], path[i + 1])
}

/// Whether a path of nodes follows real edges
pub open spec fn is_path(nodes: Seq<Node>, path: Seq<int>) -> bool {
    &&& path.len() > 0
    &&& 0 <= path[0] < nodes.len()
    &&& forall|i: int| 0 <= i < path.len() - 1 ==> #[trigger] calls_next(nodes, path, i)
}

/// Whether some path of any length leads from one node to another
pub open spec fn reaches(nodes: Seq<Node>, from: int, to: int) -> bool {
    exists|path: Seq<int>| #[trigger] is_path(nodes, path) && path[0] == from && path.last() == to
}

/// Whether a node or anything that it reaches establishes a fact
pub open spec fn can(nodes: Seq<Node>, from: int, fact: Fact) -> bool {
    exists|to: int| #[trigger] reaches(nodes, from, to) && establishes(nodes[to], fact)
}

/// Whether every edge leads to a node of the graph
pub open spec fn is_closed(nodes: Seq<Node>) -> bool {
    forall|node: int, i: int|
        0 <= node < nodes.len() && 0 <= i < edges(nodes[node]).len() ==> (
        #[trigger] edges(nodes[node])[i]).callee.at() < nodes.len()
}

// ---- what a contract says ----

/// Whether a contract does not permit a fact
pub open spec fn is_forbidden(contract: Contract, fact: Fact) -> bool {
    match fact {
        Fact::Service(service) => !lists(contract.effects, service),
        Fact::MayAllocate => is_zero(contract.allocation),
        Fact::MayExhaust => false,
        Fact::Unknown(unknown) => match unknown.dimension {
            super::UnknownDimension::Effects | super::UnknownDimension::Both => true,
            super::UnknownDimension::Allocation => is_zero(contract.allocation),
        },
    }
}

/// Whether nothing that a root reaches is forbidden, which is what a pass has to mean
pub open spec fn satisfies(nodes: Seq<Node>, entry: int, contract: Contract) -> bool {
    forall|fact: Fact| #[trigger] can(nodes, entry, fact) ==> !is_forbidden(contract, fact)
}

// ---- what a report says ----

/// Whether the facts of a summary include one
pub open spec fn holds(facts: Inferred, fact: Fact) -> bool {
    match fact {
        Fact::Service(service) => lists(facts.effects, service),
        Fact::MayAllocate => facts.may_allocate,
        Fact::MayExhaust => false,
        Fact::Unknown(unknown) => facts.unknowns@.contains(unknown),
    }
}

/// Fact that a violation is about
pub open spec fn fact_of(violation: Violation) -> Fact {
    match violation {
        Violation::ForbiddenService { service } => Fact::Service(service),
        Violation::PotentialAllocation {} => Fact::MayAllocate,
        Violation::Unknown { unknown } => Fact::Unknown(unknown),
    }
}

/// Whether a step of a witness is an edge of a node
pub open spec fn is_step(nodes: Seq<Node>, caller: int, callee: int, step: WitnessStep) -> bool {
    exists|i: int|
        {
            &&& 0 <= i < edges(nodes[caller]).len()
            &&& (#[trigger] edges(nodes[caller])[i]).callee.at() == callee
            &&& edges(nodes[caller])[i].kind == step.kind
            &&& edges(nodes[caller])[i].path == step.path
            &&& edges(nodes[caller])[i].site is Some == step.site is Some
            &&& step.callee@ == nodes[callee].label@
        }
}

/// Whether the steps of a witness follow real edges from an entry to a node
pub open spec fn follows(
    nodes: Seq<Node>,
    path: Seq<int>,
    entry: int,
    end: int,
    steps: Seq<WitnessStep>,
) -> bool {
    &&& path.len() == steps.len() + 1
    &&& path[0] == entry
    &&& path.last() == end
    &&& 0 <= entry < nodes.len()
    &&& forall|i: int|
        0 <= i < steps.len() ==> is_step(nodes, path[i], path[i + 1], #[trigger] steps[i])
}

/// Whether a witness is a real path from an entry to a real source of a fact
pub open spec fn is_real(nodes: Seq<Node>, entry: int, fact: Fact, witness: Witness) -> bool {
    exists|path: Seq<int>, end: int|
        {
            &&& #[trigger] follows(nodes, path, entry, end, witness.steps@)
            &&& establishes(nodes[end], fact)
        }
}

/// Whether evidence has at least one witness, and only real ones
pub open spec fn is_evidence(nodes: Seq<Node>, entry: int, fact: Fact, evidence: Evidence) -> bool {
    &&& evidence.paths().len() > 0
    &&& forall|i: int|
        0 <= i < evidence.paths().len() ==> is_real(
            nodes,
            entry,
            fact,
            #[trigger] evidence.paths()[i],
        )
}

// ---- laws of the standard library's ordered sets ----

/// The derived orders are total and agree with equality
///
/// Tests check this for every value of both types, see `derived_orders_are_lawful`
pub axiom fn unknown_order()
    ensures
        is_lawful::<Unknown>(),
;

pub axiom fn violation_order()
    ensures
        is_lawful::<Violation>(),
;

/// A set that serde read back from a file is a set like any other, because it only uses `insert`
pub axiom fn stored_sets_are_sound(facts: Inferred)
    ensures
        is_sound(facts),
;

/// Whether an order is total and only equal values compare as equal
pub open spec fn is_lawful<T: Ord>() -> bool {
    obeys_cmp::<T>() && obeys_cmp_concrete_eq::<T>()
}

/// Whether a set was built through its own operations, which all sets are
pub open spec fn is_sound_set<T: Ord>(set: BTreeSet<T>) -> bool {
    is_lawful::<T>() && btree_set_inv(&set)
}

pub open spec fn is_sound(facts: Inferred) -> bool {
    is_sound_set(facts.unknowns)
}

// ---- paths ----

pub proof fn lemma_reaches_itself(nodes: Seq<Node>, node: int)
    requires
        0 <= node < nodes.len(),
    ensures
        reaches(nodes, node, node),
{
    let path = seq![node];
    assert(is_path(nodes, path));
    assert(path.last() == node);
}

/// Puts a caller in front of a path
pub proof fn lemma_caller_reaches(nodes: Seq<Node>, caller: int, callee: int, to: int)
    requires
        0 <= caller < nodes.len(),
        calls(nodes, caller, callee),
        reaches(nodes, callee, to),
    ensures
        reaches(nodes, caller, to),
{
    let path = choose|path: Seq<int>| #[trigger]
        is_path(nodes, path) && path[0] == callee && path.last() == to;
    let longer = seq![caller] + path;
    assert forall|i: int| 0 <= i < longer.len() - 1 implies #[trigger] calls_next(
        nodes,
        longer,
        i,
    ) by {
        if i > 0 {
            assert(calls_next(nodes, path, i - 1));
            assert(longer[i] == path[i - 1]);
            assert(longer[i + 1] == path[i]);
        } else {
            assert(longer[1] == path[0]);
        }
    }
    assert(is_path(nodes, longer));
    assert(longer.last() == to);
}

pub proof fn lemma_caller_can(nodes: Seq<Node>, caller: int, callee: int, fact: Fact)
    requires
        0 <= caller < nodes.len(),
        calls(nodes, caller, callee),
        can(nodes, callee, fact),
    ensures
        can(nodes, caller, fact),
{
    let to = choose|to: int| #[trigger]
        reaches(nodes, callee, to) && establishes(nodes[to], fact);
    lemma_caller_reaches(nodes, caller, callee, to);
}

pub proof fn lemma_own_fact(nodes: Seq<Node>, node: int, fact: Fact)
    requires
        0 <= node < nodes.len(),
        establishes(nodes[node], fact),
    ensures
        can(nodes, node, fact),
{
    lemma_reaches_itself(nodes, node);
}

/// Every node of a path is a node of the graph
pub proof fn lemma_path_stays_inside(nodes: Seq<Node>, path: Seq<int>, i: int)
    requires
        is_closed(nodes),
        is_path(nodes, path),
        0 <= i < path.len(),
    ensures
        0 <= path[i] < nodes.len(),
    decreases i,
{
    if i > 0 {
        lemma_path_stays_inside(nodes, path, i - 1);
        assert(calls_next(nodes, path, i - 1));
    }
}

/// Whether the facts of every callee are among those of its caller
pub open spec fn is_fixed(nodes: Seq<Node>, summaries: Seq<Inferred>) -> bool {
    forall|caller: int, callee: int, fact: Fact|
        0 <= caller < nodes.len() && #[trigger] calls(nodes, caller, callee) && #[trigger] holds(
            summaries[callee],
            fact,
        ) ==> holds(summaries[caller], fact)
}

/// At a fixed point, a fact moves up along a path of any length
pub proof fn lemma_fact_moves_up(
    nodes: Seq<Node>,
    summaries: Seq<Inferred>,
    path: Seq<int>,
    i: int,
    fact: Fact,
)
    requires
        is_closed(nodes),
        is_fixed(nodes, summaries),
        is_path(nodes, path),
        0 <= i < path.len(),
        holds(summaries[path[i]], fact),
    ensures
        holds(summaries[path[0]], fact),
    decreases i,
{
    if i > 0 {
        lemma_path_stays_inside(nodes, path, i - 1);
        assert(calls_next(nodes, path, i - 1));
        assert(holds(summaries[path[i - 1]], fact));
        lemma_fact_moves_up(nodes, summaries, path, i - 1, fact);
    }
}

/// Whether a summary has exactly the facts that a node can reach, apart from exhaustion
pub open spec fn is_exact(nodes: Seq<Node>, node: int, facts: Inferred) -> bool {
    &&& is_sound(facts)
    &&& forall|fact: Fact| #[trigger]
        holds(facts, fact) <==> fact != Fact::MayExhaust && can(nodes, node, fact)
}

pub proof fn lemma_fixed_is_exact(nodes: Seq<Node>, summaries: Seq<Inferred>)
    requires
        is_closed(nodes),
        summaries.len() == nodes.len(),
        is_fixed(nodes, summaries),
        forall|n: int| 0 <= n < nodes.len() ==> is_sound(#[trigger] summaries[n]),
        forall|n: int, fact: Fact|
            0 <= n < nodes.len() && fact != Fact::MayExhaust && #[trigger] establishes(
                nodes[n],
                fact,
            ) ==> holds(summaries[n], fact),
        forall|n: int, fact: Fact|
            0 <= n < nodes.len() && #[trigger] holds(summaries[n], fact) ==> can(nodes, n, fact),
    ensures
        forall|n: int| 0 <= n < nodes.len() ==> is_exact(nodes, n, #[trigger] summaries[n]),
{
    assert forall|n: int, fact: Fact|
        0 <= n < nodes.len() && fact != Fact::MayExhaust && can(nodes, n, fact) implies #[trigger] holds(
        summaries[n],
        fact,
    ) by {
        let to = choose|to: int| #[trigger]
            reaches(nodes, n, to) && establishes(nodes[to], fact);
        let path = choose|path: Seq<int>| #[trigger]
            is_path(nodes, path) && path[0] == n && path.last() == to;
        lemma_path_stays_inside(nodes, path, path.len() - 1);
        lemma_fact_moves_up(nodes, summaries, path, path.len() - 1, fact);
    }
}

// ---- the loop of the propagation ----

/// Whether a loop over references goes through a list
pub open spec fn iterates<T>(items: Seq<&T>, list: Seq<T>) -> bool {
    &&& items.len() == list.len()
    &&& forall|i: int| 0 <= i < list.len() ==> *(#[trigger] items[i]) == list[i]
}

/// Whether a loop over references goes through a set
pub open spec fn visits_set<T>(items: Seq<&T>, set: Set<T>) -> bool {
    &&& forall|i: int| 0 <= i < items.len() ==> set.contains(*#[trigger] items[i])
    &&& forall|item: T| #[trigger] set.contains(item) ==> comes_before(items, items.len() as int, item)
}

/// Whether an item is among the first ones
pub open spec fn comes_before<T>(items: Seq<&T>, end: int, item: T) -> bool {
    exists|i: int| 0 <= i < end && *(#[trigger] items[i]) == item
}

/// The next item is the only new one
pub proof fn lemma_comes_next<T>(items: Seq<&T>, i: int)
    requires
        0 <= i < items.len(),
    ensures
        forall|item: T| #[trigger]
            comes_before(items, i + 1, item) <==> comes_before(items, i, item) || item == *items[i],
{
    assert forall|item: T| comes_before(items, i, item) || item == *items[i] implies #[trigger] comes_before(
        items,
        i + 1,
        item,
    ) by {
        if comes_before(items, i, item) {
            let k = choose|k: int| 0 <= k < i && *(#[trigger] items[k]) == item;
            assert(*items[k] == item);
        } else {
            assert(*items[i] == item);
        }
    }
}

/// The items of an ordered set are what its iterator returns
pub proof fn lemma_visits_set<T>(items: Seq<&T>, set: Set<T>)
    requires
        items.unref().to_set() == set,
    ensures
        visits_set(items, set),
{
    broadcast use vstd::set::group_set_lemmas;

    let values = items.unref();
    assert forall|i: int| 0 <= i < items.len() implies set.contains(*#[trigger] items[i]) by {
        assert(values[i] == *items[i]);
        assert(values.contains(values[i]));
    }
    assert forall|item: T| #[trigger] set.contains(item) implies comes_before(
        items,
        items.len() as int,
        item,
    ) by {
        assert(values.contains(item));
        let i = choose|i: int| 0 <= i < values.len() && values[i] == item;
        assert(*items[i] == item);
    }
}

/// Whether one summary has every fact of another
pub open spec fn includes(facts: Inferred, others: Inferred) -> bool {
    forall|fact: Fact| #[trigger] holds(others, fact) ==> holds(facts, fact)
}

pub open spec fn is_same(facts: Inferred, others: Inferred) -> bool {
    forall|fact: Fact|
        #![trigger holds(facts, fact)]
        #![trigger holds(others, fact)]
        holds(facts, fact) <==> holds(others, fact)
}

/// Whether a summary has exactly the facts of the node itself, apart from exhaustion
pub open spec fn is_own(node: Node, facts: Inferred) -> bool {
    &&& is_sound(facts)
    &&& forall|fact: Fact| #[trigger]
        holds(facts, fact) <==> fact != Fact::MayExhaust && establishes(node, fact)
}

/// Whether the summaries have the facts of their nodes, and nothing that is out of reach
pub open spec fn is_growing(
    nodes: Seq<Node>,
    summaries: Seq<Inferred>,
    universe: Set<Unknown>,
) -> bool {
    &&& summaries.len() == nodes.len()
    &&& forall|n: int|
        0 <= n < nodes.len() ==> is_sound(#[trigger] summaries[n])
            && summaries[n].unknowns@.subset_of(universe)
    &&& forall|n: int, fact: Fact|
        0 <= n < nodes.len() && fact != Fact::MayExhaust && #[trigger] establishes(nodes[n], fact)
            ==> holds(summaries[n], fact)
    &&& forall|n: int, fact: Fact|
        0 <= n < nodes.len() && #[trigger] holds(summaries[n], fact) ==> can(nodes, n, fact)
}

/// Whether the lists of callers have every edge up to one of a node, and nothing else
pub open spec fn is_partial_caller_list(
    nodes: Seq<Node>,
    callers: Seq<Vec<usize>>,
    node: int,
    done: int,
) -> bool {
    &&& callers.len() == nodes.len()
    &&& forall|callee: int, k: int|
        0 <= callee < nodes.len() && 0 <= k < callers[callee]@.len() ==> (
        #[trigger] callers[callee]@[k]) < nodes.len() && calls(
            nodes,
            callers[callee]@[k] as int,
            callee,
        )
    &&& forall|caller: int, i: int|
        0 <= caller < nodes.len() && 0 <= i < edges(nodes[caller]).len() && (caller < node || caller
            == node && i < done) ==> callers[(#[trigger] edges(
            nodes[caller],
        )[i]).callee.at()]@.contains(caller as usize)
}

pub open spec fn is_caller_list(nodes: Seq<Node>, callers: Seq<Vec<usize>>) -> bool {
    is_partial_caller_list(nodes, callers, nodes.len() as int, 0)
}

pub proof fn lemma_caller_added(
    nodes: Seq<Node>,
    before: Seq<Vec<usize>>,
    after: Seq<Vec<usize>>,
    caller: usize,
    i: int,
)
    requires
        is_closed(nodes),
        caller < nodes.len(),
        0 <= i < edges(nodes[caller as int]).len(),
        is_partial_caller_list(nodes, before, caller as int, i),
        after.len() == before.len(),
        ({
            let callee = edges(nodes[caller as int])[i].callee.at();
            &&& after[callee]@ == before[callee]@.push(caller)
            &&& forall|other: int|
                0 <= other < before.len() && other != callee ==> after[other] == before[other]
        }),
    ensures
        is_partial_caller_list(nodes, after, caller as int, i + 1),
{
    let callee = edges(nodes[caller as int])[i].callee.at();
    assert(calls(nodes, caller as int, callee));
    assert forall|other: int, x: usize|
        0 <= other < before.len() && before[other]@.contains(x) implies #[trigger] after[other]@.contains(
        x,
    ) by {
        let k = before[other]@.index_of(x);
        assert(after[other]@[k] == x);
    }
    assert(after[callee]@.last() == caller);
}

/// Whether a queue has a node
pub open spec fn waits(queue: Seq<usize>, node: int) -> bool {
    exists|k: int| 0 <= k < queue.len() && #[trigger] queue[k] == node
}

/// Taking one entry off a queue leaves the others
pub proof fn lemma_still_waiting(rest: Seq<usize>, taken: usize, other: int)
    requires
        waits(seq![taken] + rest, other),
        other != taken,
    ensures
        waits(rest, other),
{
    let queue = seq![taken] + rest;
    let k = choose|k: int| 0 <= k < queue.len() && #[trigger] queue[k] == other;
    assert(rest[k - 1] == other);
}

pub proof fn lemma_waits_longer(before: Seq<usize>, added: usize, after: Seq<usize>)
    requires
        after == before.push(added),
    ensures
        forall|node: int| waits(before, node) ==> #[trigger] waits(after, node),
        waits(after, added as int),
{
    assert forall|node: int| waits(before, node) implies #[trigger] waits(after, node) by {
        let k = choose|k: int| 0 <= k < before.len() && #[trigger] before[k] == node;
        assert(after[k] == node);
    }
    assert(after[before.len() as int] == added);
}

/// Adding the facts of a callee keeps the summaries truthful and leaves no more room than before
pub proof fn lemma_absorbed(
    nodes: Seq<Node>,
    before: Seq<Inferred>,
    after: Seq<Inferred>,
    caller: int,
    callee: int,
    summary: Inferred,
    universe: Set<Unknown>,
)
    requires
        is_growing(nodes, before, universe),
        0 <= caller < nodes.len(),
        0 <= callee < nodes.len(),
        calls(nodes, caller, callee),
        is_same(summary, before[callee]),
        after == before.update(caller, after[caller]),
        is_sound(after[caller]),
        forall|fact: Fact| #[trigger]
            holds(after[caller], fact) <==> holds(before[caller], fact) || holds(summary, fact),
        keeps(before[caller], after[caller]),
    ensures
        is_growing(nodes, after, universe),
        is_same(summary, after[callee]),
        total_room(universe, after) <= total_room(universe, before),
        gains(before[caller], after[caller]) ==> total_room(universe, after) < total_room(universe, before),
{
    broadcast use vstd::set::group_set_lemmas;

    assert forall|fact: Fact| #[trigger] holds(after[caller], fact) implies can(
        nodes,
        caller,
        fact,
    ) by {
        if holds(summary, fact) {
            assert(holds(before[callee], fact));
            lemma_caller_can(nodes, caller, callee, fact);
        }
    }
    assert forall|unknown: Unknown| after[caller].unknowns@.contains(unknown) implies #[trigger] universe.contains(
        unknown,
    ) by {
        let fact = Fact::Unknown(unknown);
        assert(holds(after[caller], fact));
        if holds(before[caller], fact) {
            assert(before[caller].unknowns@.subset_of(universe));
        } else {
            assert(holds(before[callee], fact));
            assert(before[callee].unknowns@.subset_of(universe));
        }
    }
    lemma_total_room_update(universe, before, caller, after[caller]);
    lemma_room_shrinks(universe, before[caller], after[caller]);
}

pub proof fn lemma_callee_inside(nodes: Seq<Node>, caller: int, callee: int)
    requires
        is_closed(nodes),
        0 <= caller < nodes.len(),
        calls(nodes, caller, callee),
    ensures
        0 <= callee < nodes.len(),
{
}

/// Whether a summary lost nothing
pub open spec fn keeps(before: Inferred, after: Inferred) -> bool {
    &&& includes(after, before)
    &&& rank(before.effects) <= rank(after.effects) <= 255
}

/// Whether a summary gained something, which can happen only so often
pub open spec fn gains(before: Inferred, after: Inferred) -> bool {
    ||| rank(before.effects) < rank(after.effects)
    ||| !before.may_allocate && after.may_allocate
    ||| exists|u: Unknown| #[trigger]
        after.unknowns@.contains(u) && !before.unknowns@.contains(u)
}

// ---- why propagation ends ----

pub open spec fn one_if(condition: bool) -> nat {
    if condition { 1 } else { 0 }
}

/// How much a summary can still gain, out of a finite set of unknowns
pub open spec fn room(universe: Set<Unknown>, facts: Inferred) -> nat {
    (255 - rank(facts.effects)) as nat + one_if(!facts.may_allocate) + universe.difference(
        facts.unknowns@,
    ).len()
}

pub open spec fn total_room(universe: Set<Unknown>, summaries: Seq<Inferred>) -> nat
    decreases summaries.len(),
{
    if summaries.len() == 0 {
        0
    } else {
        total_room(universe, summaries.drop_last()) + room(universe, summaries.last())
    }
}

pub proof fn lemma_total_room_update(
    universe: Set<Unknown>,
    summaries: Seq<Inferred>,
    i: int,
    facts: Inferred,
)
    requires
        0 <= i < summaries.len(),
    ensures
        total_room(universe, summaries.update(i, facts)) + room(universe, summaries[i])
            == total_room(universe, summaries) + room(universe, facts),
    decreases summaries.len(),
{
    let updated = summaries.update(i, facts);
    if i == summaries.len() - 1 {
        assert(updated.drop_last() =~= summaries.drop_last());
    } else {
        assert(updated.drop_last() =~= summaries.drop_last().update(i, facts));
        lemma_total_room_update(universe, summaries.drop_last(), i, facts);
    }
}

/// Gaining something leaves less room
pub proof fn lemma_room_shrinks(universe: Set<Unknown>, before: Inferred, after: Inferred)
    requires
        keeps(before, after),
        after.unknowns@.subset_of(universe),
    ensures
        room(universe, after) <= room(universe, before),
        gains(before, after) ==> room(universe, after) < room(universe, before),
{
    broadcast use vstd::set::group_set_lemmas;

    assert(before.may_allocate ==> after.may_allocate) by {
        if before.may_allocate {
            assert(holds(before, Fact::MayAllocate));
            assert(holds(after, Fact::MayAllocate));
        }
    }
    let old_rest = universe.difference(before.unknowns@);
    let new_rest = universe.difference(after.unknowns@);
    assert forall|unknown: Unknown| before.unknowns@.contains(unknown) implies #[trigger] after.unknowns@.contains(
        unknown,
    ) by {
        assert(holds(before, Fact::Unknown(unknown)));
        assert(holds(after, Fact::Unknown(unknown)));
    }
    assert(new_rest.subset_of(old_rest));
    vstd::set_lib::lemma_len_subset(new_rest, old_rest);
    if exists|u: Unknown| #[trigger] after.unknowns@.contains(u) && !before.unknowns@.contains(u) {
        let u = choose|u: Unknown| #[trigger]
            after.unknowns@.contains(u) && !before.unknowns@.contains(u);
        assert(old_rest.contains(u));
        assert(!new_rest.contains(u));
        assert(new_rest.subset_of(old_rest.remove(u)));
        vstd::set_lib::lemma_len_subset(new_rest, old_rest.remove(u));
    }
}

/// Every unknown that some summary has
pub open spec fn all_unknowns(summaries: Seq<Inferred>) -> Set<Unknown>
    decreases summaries.len(),
{
    if summaries.len() == 0 {
        Set::empty()
    } else {
        all_unknowns(summaries.drop_last()).union(summaries.last().unknowns@)
    }
}

pub proof fn lemma_all_unknowns(summaries: Seq<Inferred>, i: int)
    requires
        0 <= i < summaries.len(),
    ensures
        summaries[i].unknowns@.subset_of(all_unknowns(summaries)),
    decreases summaries.len(),
{
    broadcast use vstd::set::group_set_lemmas;

    if i < summaries.len() - 1 {
        lemma_all_unknowns(summaries.drop_last(), i);
        assert(summaries.drop_last()[i] == summaries[i]);
    }
}

// ---- one search from an entry ----

/// Whether a source is a fact of a node
pub(super) open spec fn is_source(node: Node, source: Source<'_>) -> bool {
    establishes(node, source.fact)
}

/// Whether one of the sources is about a fact
pub(super) open spec fn is_listed(sources: Seq<Source<'_>>, fact: Fact) -> bool {
    exists|i: int| 0 <= i < sources.len() && (#[trigger] sources[i]).fact == fact
}

pub(super) proof fn lemma_last_is_listed(sources: Seq<Source<'_>>)
    requires
        sources.len() > 0,
    ensures
        is_listed(sources, sources.last().fact),
{
    assert(sources[sources.len() - 1].fact == sources.last().fact);
}

/// Whether the sources start with the observations of a node, in their order
pub(super) open spec fn has_observations(node: Node, sources: Seq<Source<'_>>) -> bool {
    &&& sources.len() >= observations(node).len()
    &&& forall|i: int|
        0 <= i < observations(node).len() ==> (#[trigger] sources[i]).fact == observations(node)[i].fact
}

/// More sources list at least the same facts
pub(super) proof fn lemma_still_listed(before: Seq<Source<'_>>, after: Seq<Source<'_>>)
    requires
        before.len() <= after.len(),
        forall|i: int| 0 <= i < before.len() ==> #[trigger] after[i] == before[i],
    ensures
        forall|fact: Fact| is_listed(before, fact) ==> #[trigger] is_listed(after, fact),
{
    assert forall|fact: Fact| is_listed(before, fact) implies #[trigger] is_listed(after, fact) by {
        let i = choose|i: int| 0 <= i < before.len() && (#[trigger] before[i]).fact == fact;
        assert(after[i].fact == fact);
    }
}

pub(super) proof fn lemma_all_listed(node: Node, sources: Seq<Source<'_>>, fact: Fact)
    requires
        establishes(node, fact),
        has_observations(node, sources),
        node.body matches NodeBody::Reviewed(leaf) ==> {
            &&& forall|service: Service|
                lists(leaf.services, service) ==> #[trigger] is_listed(
                    sources,
                    Fact::Service(service),
                )
            &&& leaf.may_allocate ==> is_listed(sources, Fact::MayAllocate)
            &&& leaf.may_exhaust ==> is_listed(sources, Fact::MayExhaust)
        },
        node.body matches NodeBody::Opaque { missing, .. } ==> is_listed(
            sources,
            Fact::Unknown(missing),
        ),
    ensures
        is_listed(sources, fact),
{
    if exists|i: int| 0 <= i < observations(node).len() && #[trigger] observations(node)[i].fact
        == fact {
        let i = choose|i: int| 0 <= i < observations(node).len() && #[trigger] observations(node)[i].fact
            == fact;
        assert(sources[i].fact == fact);
    }
}

/// One more source lists one more fact
pub(super) proof fn lemma_listed_next(sources: Seq<Source<'_>>, i: int)
    requires
        0 <= i < sources.len(),
    ensures
        forall|fact: Fact| #[trigger]
            is_listed(sources.take(i + 1), fact) <==> is_listed(sources.take(i), fact) || fact
                == sources[i].fact,
{
    let (before, after) = (sources.take(i), sources.take(i + 1));
    assert(after[i] == sources[i]);
    lemma_still_listed(before, after);
    assert forall|fact: Fact| #[trigger] is_listed(after, fact) implies is_listed(before, fact)
        || fact == sources[i].fact by {
        let k = choose|k: int| 0 <= k < after.len() && (#[trigger] after[k]).fact == fact;
        if k < i {
            assert(before[k].fact == fact);
        }
    }
}

/// Whether the visits so far form a tree of real edges
pub(super) open spec fn is_search(nodes: Seq<Node>, visits: Seq<Visit<'_>>) -> bool {
    &&& visits.len() > 0
    &&& visits[0].arrival is None
    &&& forall|i: int| 0 <= i < visits.len() ==> (#[trigger] visits[i]).node < nodes.len()
    &&& forall|i: int, j: int|
        0 <= i < j < visits.len() ==> (#[trigger] visits[i]).node != (#[trigger] visits[j]).node
    &&& forall|i: int| 0 < i < visits.len() ==> is_arrival(nodes, visits, #[trigger] visits[i], i)
}

/// Whether a visit came over a real edge from an earlier visit
pub(super) open spec fn is_arrival(
    nodes: Seq<Node>,
    visits: Seq<Visit<'_>>,
    visit: Visit<'_>,
    i: int,
) -> bool {
    match visit.arrival {
        None => false,
        Some((caller, edge)) => {
            &&& caller < i
            &&& edge.callee.at() == visit.node
            &&& exists|e: int|
                0 <= e < edges(nodes[visits[caller as int].node as int]).len()
                    && #[trigger] edges(nodes[visits[caller as int].node as int])[e] == *edge
        },
    }
}

pub(super) open spec fn is_visited(visits: Seq<Visit<'_>>, node: int) -> bool {
    exists|i: int| 0 <= i < visits.len() && (#[trigger] visits[i]).node == node
}

/// Whether a search is finished, so that it has every callee of every visited node
pub(super) open spec fn is_search_complete(nodes: Seq<Node>, visits: Seq<Visit<'_>>, done: int) -> bool {
    forall|i: int, callee: int|
        0 <= i < done && #[trigger] calls(nodes, (#[trigger] visits[i]).node as int, callee)
            ==> is_visited(visits, callee)
}

pub(super) proof fn lemma_path_is_visited(
    nodes: Seq<Node>,
    visits: Seq<Visit<'_>>,
    path: Seq<int>,
    i: int,
)
    requires
        is_search_complete(nodes, visits, visits.len() as int),
        is_path(nodes, path),
        is_visited(visits, path[0]),
        0 <= i < path.len(),
    ensures
        is_visited(visits, path[i]),
    decreases i,
{
    if i > 0 {
        lemma_path_is_visited(nodes, visits, path, i - 1);
        assert(calls_next(nodes, path, i - 1));
        let position = choose|k: int|
            0 <= k < visits.len() && (#[trigger] visits[k]).node == path[i - 1];
        assert(calls(nodes, visits[position].node as int, path[i]));
    }
}

/// A search finds everything that its entry reaches
pub(super) proof fn lemma_search_finds_all(
    nodes: Seq<Node>,
    visits: Seq<Visit<'_>>,
    entry: int,
    to: int,
)
    requires
        is_search(nodes, visits),
        visits[0].node == entry,
        is_search_complete(nodes, visits, visits.len() as int),
        reaches(nodes, entry, to),
    ensures
        is_visited(visits, to),
{
    let path = choose|path: Seq<int>| #[trigger]
        is_path(nodes, path) && path[0] == entry && path.last() == to;
    assert(visits[0].node == entry);
    lemma_path_is_visited(nodes, visits, path, path.len() - 1);
}

/// Distinct positions below a limit are no more than the limit
pub(super) proof fn lemma_visits_are_few(nodes: Seq<Node>, visits: Seq<Visit<'_>>)
    requires
        is_search(nodes, visits),
    ensures
        visits.len() <= nodes.len(),
{
    let positions = Seq::new(visits.len(), |i: int| visits[i].node as int);
    assert(positions.no_duplicates());
    positions.unique_seq_to_set();
    let all = vstd::set_lib::set_int_range(0, nodes.len() as int);
    vstd::set_lib::lemma_int_range(0, nodes.len() as int);
    assert(positions.to_set().subset_of(all)) by {
        broadcast use vstd::set::group_set_lemmas;

        assert forall|n: int| positions.to_set().contains(n) implies #[trigger] all.contains(n) by {
            let i = choose|i: int| 0 <= i < positions.len() && positions[i] == n;
            assert(visits[i].node < nodes.len());
        }
    }
    vstd::set_lib::lemma_len_subset(positions.to_set(), all);
}

/// Whether a search has everything that its first visit reaches
pub(super) open spec fn is_finished(reach: Reach<'_>) -> bool {
    &&& is_closed(reach.nodes@)
    &&& is_search(reach.nodes@, reach.visits@)
    &&& is_search_complete(reach.nodes@, reach.visits@, reach.visits@.len() as int)
}

/// The same as [`is_finished`], hidden from the solver where only its consequences matter
pub(super) closed spec fn is_done(reach: Reach<'_>) -> bool {
    is_finished(reach)
}

pub(super) proof fn lemma_done(reach: Reach<'_>)
    ensures
        is_done(reach) <==> is_finished(reach),
{
}

pub(super) proof fn lemma_visit_inside(reach: Reach<'_>, i: int)
    requires
        is_done(reach),
        0 <= i < reach.visits@.len(),
    ensures
        reach.visits@[i].node < reach.nodes@.len(),
{
}

/// Whether none of the first visits establishes a fact
pub(super) open spec fn is_without(reach: Reach<'_>, done: int, fact: Fact) -> bool {
    forall|i: int|
        0 <= i < done ==> !establishes(
            reach.nodes@[(#[trigger] reach.visits@[i]).node as int],
            fact,
        )
}

/// One more visit keeps the earlier ones
pub(super) proof fn lemma_visit_added(
    nodes: Seq<Node>,
    before: Seq<Visit<'_>>,
    visit: Visit<'_>,
    after: Seq<Visit<'_>>,
)
    requires
        is_search(nodes, before),
        after == before.push(visit),
        visit.node < nodes.len(),
        !is_visited(before, visit.node as int),
        is_arrival(nodes, before, visit, before.len() as int),
    ensures
        is_search(nodes, after),
        forall|n: int| #[trigger]
            is_visited(after, n) <==> is_visited(before, n) || n == visit.node,
{
    assert forall|i: int| 0 <= i < before.len() implies #[trigger] after[i] == before[i] by {
    }
    assert forall|i: int| 0 < i < after.len() implies is_arrival(
        nodes,
        after,
        #[trigger] after[i],
        i,
    ) by {
        if i < before.len() {
            assert(is_arrival(nodes, before, before[i], i));
        }
    }
    assert forall|n: int| is_visited(before, n) || n == visit.node implies #[trigger] is_visited(
        after,
        n,
    ) by {
        if is_visited(before, n) {
            let i = choose|i: int| 0 <= i < before.len() && (#[trigger] before[i]).node == n;
            assert(after[i].node == n);
        } else {
            assert(after[before.len() as int].node == n);
        }
    }
    assert forall|n: int| #[trigger] is_visited(after, n) implies is_visited(before, n) || n
        == visit.node by {
        let i = choose|i: int| 0 <= i < after.len() && (#[trigger] after[i]).node == n;
        if i < before.len() {
            assert(before[i].node == n);
        }
    }
}

/// A fact that the entry can reach belongs to a visited node
pub(super) proof fn lemma_search_finds_source(reach: Reach<'_>, fact: Fact)
    requires
        is_finished(reach),
        can(reach.nodes@, reach.visits@[0].node as int, fact),
    ensures
        exists|i: int|
            0 <= i < reach.visits@.len() && establishes(
                reach.nodes@[(#[trigger] reach.visits@[i]).node as int],
                fact,
            ),
{
    let entry = reach.visits@[0].node as int;
    let to = choose|to: int| #[trigger]
        reaches(reach.nodes@, entry, to) && establishes(reach.nodes@[to], fact);
    lemma_search_finds_all(reach.nodes@, reach.visits@, entry, to);
}

// ---- witnesses ----

/// Whether the steps, last one first, follow the path
pub(super) open spec fn is_backwards(
    nodes: Seq<Node>,
    path: Seq<int>,
    steps: Seq<WitnessStep>,
) -> bool {
    &&& path.len() == steps.len() + 1
    &&& forall|i: int|
        0 <= i < steps.len() ==> is_step(
            nodes,
            path[steps.len() - 1 - i],
            path[steps.len() - i],
            #[trigger] steps[i],
        )
}

pub(super) proof fn lemma_step_added(
    nodes: Seq<Node>,
    path: Seq<int>,
    before: Seq<WitnessStep>,
    caller: int,
    step: WitnessStep,
    after: Seq<WitnessStep>,
)
    requires
        is_backwards(nodes, path, before),
        after == before.push(step),
        is_step(nodes, caller, path[0], step),
    ensures
        is_backwards(nodes, seq![caller] + path, after),
{
    let longer = seq![caller] + path;
    assert forall|i: int| 0 <= i < after.len() implies is_step(
        nodes,
        longer[after.len() - 1 - i],
        longer[after.len() - i],
        #[trigger] after[i],
    ) by {
        if i < before.len() {
            assert(longer[after.len() - 1 - i] == path[before.len() - 1 - i]);
            assert(longer[after.len() - i] == path[before.len() - i]);
        }
    }
}

pub(super) proof fn lemma_reversed(
    nodes: Seq<Node>,
    path: Seq<int>,
    backwards: Seq<WitnessStep>,
    steps: Seq<WitnessStep>,
)
    requires
        is_backwards(nodes, path, backwards),
        steps == backwards.reverse(),
    ensures
        forall|i: int|
            0 <= i < steps.len() ==> is_step(nodes, path[i], path[i + 1], #[trigger] steps[i]),
{
    assert forall|i: int| 0 <= i < steps.len() implies is_step(
        nodes,
        path[i],
        path[i + 1],
        #[trigger] steps[i],
    ) by {
        assert(steps[i] == backwards[backwards.len() - 1 - i]);
    }
}

/// Whether the witnesses so far are real, and there is one as soon as there is a source
pub(super) open spec fn is_partial_evidence(
    nodes: Seq<Node>,
    entry: int,
    fact: Fact,
    count: u64,
    witnesses: Seq<Witness>,
) -> bool {
    &&& witnesses.len() <= count
    &&& witnesses.len() <= crate::report::MAX_WITNESSES
    &&& count > 0 ==> witnesses.len() > 0
    &&& forall|i: int|
        0 <= i < witnesses.len() ==> is_real(nodes, entry, fact, #[trigger] witnesses[i])
}

/// Evidence cannot be invented, because a real witness ends at a fact in reach
pub proof fn lemma_evidence_is_reachable(
    nodes: Seq<Node>,
    entry: int,
    fact: Fact,
    evidence: Evidence,
)
    requires
        is_evidence(nodes, entry, fact, evidence),
    ensures
        can(nodes, entry, fact),
{
    let witness = evidence.paths()[0];
    let steps = witness.steps@;
    let (path, end) = choose|path: Seq<int>, end: int|
        {
            &&& #[trigger] follows(nodes, path, entry, end, steps)
            &&& establishes(nodes[end], fact)
        };
    assert forall|i: int| 0 <= i < path.len() - 1 implies #[trigger] calls_next(nodes, path, i) by {
        assert(is_step(nodes, path[i], path[i + 1], steps[i]));
    }
    assert(is_path(nodes, path));
    assert(reaches(nodes, entry, end));
}

// ---- the result ----

/// Everything that is promised about the report of a root
pub open spec fn is_judged(nodes: Seq<Node>, root: Root, report: RootReport) -> bool {
    let entry = root.entry.at();
    // a pass means that nothing forbidden is in reach, and the other way round
    &&& report.passes() <==> satisfies(nodes, entry, root.contract)
    // every fact in reach is listed, and nothing else
    &&& is_exact(nodes, entry, report.facts())
    // every finding is a forbidden fact with a real path to it
    &&& forall|i: int|
        0 <= i < report.all_findings().len() ==> {
            let finding = #[trigger] report.all_findings()[i];
            &&& is_forbidden(root.contract, fact_of(finding.about()))
            &&& is_evidence(nodes, entry, fact_of(finding.about()), finding.proof())
        }
    // every forbidden fact in reach has a finding
    &&& forall|violation: Violation|
        can(nodes, entry, #[trigger] fact_of(violation)) && is_forbidden(
            root.contract,
            fact_of(violation),
        ) ==> is_found(report.all_findings(), violation)
    // the note on storage exhaustion is there exactly when the handler is in reach
    &&& match report.exhausts() {
        Some(evidence) => is_evidence(nodes, entry, Fact::MayExhaust, evidence),
        None => !can(nodes, entry, Fact::MayExhaust),
    }
    &&& report.contract() == root.contract
}

/// Violation that a forbidden fact amounts to
pub open spec fn violation_of(fact: Fact) -> Violation {
    match fact {
        Fact::Service(service) => Violation::ForbiddenService { service },
        Fact::MayAllocate | Fact::MayExhaust => Violation::PotentialAllocation {},
        Fact::Unknown(unknown) => Violation::Unknown { unknown },
    }
}

/// A consistent report over exact facts is right about the graph
pub proof fn lemma_judged(nodes: Seq<Node>, root: Root, report: RootReport)
    requires
        report.is_consistent(),
        report.contract() == root.contract,
        is_exact(nodes, root.entry.at(), report.facts()),
        forall|i: int|
            0 <= i < report.all_findings().len() ==> {
                let finding = #[trigger] report.all_findings()[i];
                is_evidence(nodes, root.entry.at(), fact_of(finding.about()), finding.proof())
            },
        match report.exhausts() {
            Some(evidence) => is_evidence(nodes, root.entry.at(), Fact::MayExhaust, evidence),
            None => !can(nodes, root.entry.at(), Fact::MayExhaust),
        },
    ensures
        is_judged(nodes, root, report),
{
    let entry = root.entry.at();
    let findings = report.all_findings();
    if report.passes() {
        assert forall|fact: Fact| #[trigger] can(nodes, entry, fact) implies !is_forbidden(
            root.contract,
            fact,
        ) by {
            if is_forbidden(root.contract, fact) {
                assert(holds(report.facts(), fact));
                assert(fact_of(violation_of(fact)) == fact);
                assert(is_violation(root.contract, report.facts(), violation_of(fact)));
            }
        }
    } else {
        let fact = fact_of(findings[0].about());
        assert(holds(report.facts(), fact));
        assert(can(nodes, entry, fact));
        assert(is_forbidden(root.contract, fact));
    }
    assert forall|violation: Violation|
        can(nodes, entry, #[trigger] fact_of(violation)) && is_forbidden(
            root.contract,
            fact_of(violation),
        ) implies is_found(findings, violation) by {
        assert(holds(report.facts(), fact_of(violation)));
        assert(is_violation(root.contract, report.facts(), violation));
    }
}

/// Whether every node that was interned was also described, with nothing changed on the way
pub open spec fn is_described(
    interned: Seq<(String, Option<NodeBody>)>,
    nodes: Seq<Node>,
) -> bool {
    &&& interned.len() == nodes.len()
    &&& forall|i: int|
        0 <= i < nodes.len() ==> #[trigger] interned[i] == (nodes[i].label, Some(nodes[i].body))
}

// ---- what follows from the result ----

/// Whether a renaming of positions turns one graph into another
///
/// The other graph can also list the edges and facts of each node in another order, and repeat them
pub open spec fn is_renamed(
    nodes: Seq<Node>,
    others: Seq<Node>,
    rename: spec_fn(int) -> int,
    back: spec_fn(int) -> int,
) -> bool {
    &&& nodes.len() == others.len()
    &&& forall|n: int|
        0 <= n < nodes.len() ==> 0 <= #[trigger] rename(n) < nodes.len() && back(rename(n)) == n
    &&& forall|n: int|
        0 <= n < nodes.len() ==> 0 <= #[trigger] back(n) < nodes.len() && rename(back(n)) == n
    &&& forall|n: int, fact: Fact|
        0 <= n < nodes.len() ==> (#[trigger] establishes(nodes[n], fact) <==> establishes(
            others[rename(n)],
            fact,
        ))
    &&& forall|caller: int, callee: int|
        0 <= caller < nodes.len() && 0 <= callee < nodes.len() ==> (#[trigger] calls(
            nodes,
            caller,
            callee,
        ) <==> calls(others, rename(caller), rename(callee)))
}

pub proof fn lemma_renamed_back(
    nodes: Seq<Node>,
    others: Seq<Node>,
    rename: spec_fn(int) -> int,
    back: spec_fn(int) -> int,
)
    requires
        is_renamed(nodes, others, rename, back),
    ensures
        is_renamed(others, nodes, back, rename),
{
    assert forall|n: int, fact: Fact| 0 <= n < nodes.len() implies (#[trigger] establishes(
        others[n],
        fact,
    ) <==> establishes(nodes[back(n)], fact)) by {
        assert(rename(back(n)) == n);
    }
    assert forall|caller: int, callee: int|
        0 <= caller < nodes.len() && 0 <= callee < nodes.len() implies (#[trigger] calls(
        others,
        caller,
        callee,
    ) <==> calls(nodes, back(caller), back(callee))) by {
        assert(rename(back(caller)) == caller && rename(back(callee)) == callee);
    }
}

pub proof fn lemma_renamed_can(
    nodes: Seq<Node>,
    others: Seq<Node>,
    rename: spec_fn(int) -> int,
    back: spec_fn(int) -> int,
    entry: int,
    fact: Fact,
)
    requires
        is_closed(nodes),
        is_renamed(nodes, others, rename, back),
        0 <= entry < nodes.len(),
        can(nodes, entry, fact),
    ensures
        can(others, rename(entry), fact),
{
    let to = choose|to: int| #[trigger]
        reaches(nodes, entry, to) && establishes(nodes[to], fact);
    let path = choose|path: Seq<int>| #[trigger]
        is_path(nodes, path) && path[0] == entry && path.last() == to;
    let renamed = Seq::new(path.len(), |i: int| rename(path[i]));
    lemma_path_stays_inside(nodes, path, path.len() - 1);
    assert forall|i: int| 0 <= i < renamed.len() - 1 implies #[trigger] calls_next(
        others,
        renamed,
        i,
    ) by {
        lemma_path_stays_inside(nodes, path, i);
        lemma_path_stays_inside(nodes, path, i + 1);
        assert(calls_next(nodes, path, i));
    }
    assert(is_path(others, renamed));
    assert(reaches(others, rename(entry), rename(to)));
    assert(establishes(others[rename(to)], fact));
}

/// The order of nodes, edges and facts changes neither the verdict nor the facts nor the violations
///
/// It can change which example paths are shown, because those are the first nearest ones
pub proof fn order_does_not_matter(
    nodes: Seq<Node>,
    root: Root,
    report: RootReport,
    others: Seq<Node>,
    other_root: Root,
    other_report: RootReport,
    rename: spec_fn(int) -> int,
    back: spec_fn(int) -> int,
)
    requires
        is_closed(nodes),
        is_closed(others),
        is_renamed(nodes, others, rename, back),
        root.entry.at() < nodes.len(),
        other_root.entry.at() == rename(root.entry.at()),
        other_root.contract == root.contract,
        is_judged(nodes, root, report),
        is_judged(others, other_root, other_report),
    ensures
        report.passes() == other_report.passes(),
        is_same(report.facts(), other_report.facts()),
        forall|violation: Violation| #[trigger]
            is_found(report.all_findings(), violation) <==> is_found(other_report.all_findings(), violation),
{
    let (entry, other_entry) = (root.entry.at(), other_root.entry.at());
    lemma_renamed_back(nodes, others, rename, back);
    assert forall|fact: Fact|
        #![trigger can(nodes, entry, fact)]
        #![trigger can(others, other_entry, fact)]
        can(nodes, entry, fact) <==> can(others, other_entry, fact) by {
        if can(nodes, entry, fact) {
            lemma_renamed_can(nodes, others, rename, back, entry, fact);
        }
        if can(others, other_entry, fact) {
            lemma_renamed_can(others, nodes, back, rename, other_entry, fact);
        }
    }
    assert(satisfies(nodes, entry, root.contract) <==> satisfies(
        others,
        other_entry,
        root.contract,
    ));
    assert forall|violation: Violation| #[trigger] is_found(report.all_findings(), violation) <==> is_found(
        other_report.all_findings(),
        violation,
    ) by {
        lemma_finds(nodes, root, report, violation);
        lemma_finds(others, other_root, other_report, violation);
    }
}

/// A finding is there exactly when its fact is forbidden and in reach
pub proof fn lemma_finds(nodes: Seq<Node>, root: Root, report: RootReport, violation: Violation)
    requires
        is_judged(nodes, root, report),
    ensures
        is_found(report.all_findings(), violation) <==> is_forbidden(root.contract, fact_of(violation)) && can(
            nodes,
            root.entry.at(),
            fact_of(violation),
        ),
{
    if is_found(report.all_findings(), violation) {
        let i = choose|i: int|
            0 <= i < report.all_findings().len() && (#[trigger] report.all_findings()[i]).about()
                == violation;
        lemma_evidence_is_reachable(
            nodes,
            root.entry.at(),
            fact_of(violation),
            report.all_findings()[i].proof(),
        );
    }
}

/// A part of the graph that was not expanded never passes, whatever the contract allows
///
/// The driver describes such a part as missing for services, or for services and allocation
pub proof fn a_missing_part_never_passes(
    nodes: Seq<Node>,
    root: Root,
    report: RootReport,
    part: int,
    missing: Unknown,
)
    requires
        is_judged(nodes, root, report),
        reaches(nodes, root.entry.at(), part),
        nodes[part].body matches NodeBody::Opaque { missing: found, .. } && found == missing,
        !(missing.dimension is Allocation),
    ensures
        !report.passes(),
{
    let fact = Fact::Unknown(missing);
    assert(establishes(nodes[part], fact));
    assert(can(nodes, root.entry.at(), fact));
    assert(is_forbidden(root.contract, fact));
}

} // verus!
