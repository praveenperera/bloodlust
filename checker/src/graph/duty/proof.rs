//! Meaning of the owners of a crate, and the lemmas behind the search for lost values
//!
//! The first part says what the search has to establish. It never mentions how the search works

use vstd::prelude::*;

use super::{
    Area, Arrival, Atlas, Body, Certainty, Custody, Known, Loss, LossReason, Moment, Owner,
    Passage, Place, Route, Routes, State, Table, Transfer,
};

verus! {

// ---- what a crate can lose ----

impl LossReason {
    /// Whether the loss is certain or only cannot be ruled out
    pub(super) open spec fn kind(self) -> Certainty {
        match self {
            LossReason::Dropped | LossReason::Escaped(_) => Certainty::Known,
            LossReason::Unknown(_) => Certainty::Unknown,
        }
    }
}

/// The moment in which a callee starts
pub open spec fn entered(passage: Passage, from: Moment) -> Moment {
    match passage {
        Passage::Same => from,
        Passage::Cleanup => Moment::Unwinding,
        Passage::Thread => Moment::Normal,
    }
}

/// Where a call leads
pub(super) open spec fn after(transfer: Transfer, from: State) -> State {
    State { body: transfer.callee.0, moment: entered(transfer.passage, from.moment) }
}

pub(super) open spec fn is_in_area(bodies: Seq<Body>, area: Area, state: State) -> bool {
    area == Area::Everywhere || bodies[state.body as int].owner != Owner::Local
}

/// Whether one call leads from a state to another, within an area
pub(super) open spec fn moves(bodies: Seq<Body>, area: Area, from: State, to: State) -> bool {
    &&& is_in_area(bodies, area, to)
    &&& exists|i: int|
        0 <= i < bodies[from.body as int].transfers@.len() && after(
            #[trigger] bodies[from.body as int].transfers@[i],
            from,
        ) == to
}

pub(super) open spec fn moves_next(bodies: Seq<Body>, area: Area, path: Seq<State>, i: int) -> bool {
    moves(bodies, area, path[i], path[i + 1])
}

/// Whether a path follows real calls
pub(super) open spec fn is_path(bodies: Seq<Body>, area: Area, path: Seq<State>) -> bool {
    &&& path.len() > 0
    &&& forall|i: int| 0 <= i < path.len() - 1 ==> #[trigger] moves_next(bodies, area, path, i)
}

pub(super) open spec fn reaches(bodies: Seq<Body>, area: Area, from: State, to: State) -> bool {
    exists|path: Seq<State>| #[trigger]
        is_path(bodies, area, path) && path[0] == from && path.last() == to
}

/// Whether a function loses a value itself in a state where that counts
pub(super) open spec fn loses(bodies: Seq<Body>, state: State) -> bool {
    state.moment == Moment::Normal && bodies[state.body as int].losses@.len() > 0
}

pub(super) open spec fn loses_here(bodies: Seq<Body>, state: State, kind: Certainty) -> bool {
    state.moment == Moment::Normal && exists|i: int|
        0 <= i < bodies[state.body as int].losses@.len()
            && (#[trigger] bodies[state.body as int].losses@[i]).reason.kind() == kind
}

pub(super) open spec fn root_state(roots: Seq<usize>, i: int) -> State {
    State { body: roots[i], moment: Moment::Normal }
}

/// Whether some function of the crate leads to a loss while its thread runs normally
pub open(super) spec fn can_lose(bodies: Seq<Body>, roots: Seq<usize>) -> bool {
    exists|i: int, to: State|
        0 <= i < roots.len() && #[trigger] reaches(bodies, Area::Everywhere, root_state(roots, i), to)
            && loses(bodies, to)
}

/// Whether every call leads to a function of the graph
pub open(super) spec fn is_closed(bodies: Seq<Body>) -> bool {
    forall|n: int, i: int|
        0 <= n < bodies.len() && 0 <= i < bodies[n].transfers@.len() ==> (
        #[trigger] bodies[n].transfers@[i]).callee.0 < bodies.len()
}

pub open(super) spec fn are_local(bodies: Seq<Body>, roots: Seq<usize>) -> bool {
    forall|i: int|
        0 <= i < roots.len() ==> (#[trigger] roots[i]) < bodies.len() && bodies[roots[i] as int].owner
            == Owner::Local
}

impl Custody {
    pub open(super) spec fn all_bodies(self) -> Seq<Body> {
        self.bodies@
    }

    pub open(super) spec fn all_roots(self) -> Seq<usize> {
        self.roots@
    }

    /// Whether every handle leads to a function, and every root is in the checked crate
    pub open(super) spec fn is_whole(self) -> bool {
        is_closed(self.all_bodies()) && are_local(self.all_bodies(), self.all_roots())
    }
}

// ---- what a finding shows ----

/// Whether a list of functions is a path from one of the starts to a state
pub(super) open spec fn leads(
    bodies: Seq<Body>,
    starts: Seq<State>,
    area: Area,
    way: Seq<usize>,
    end: State,
) -> bool {
    exists|path: Seq<State>| #[trigger] is_way(bodies, starts, area, way, end, path)
}

pub(super) open spec fn is_way(
    bodies: Seq<Body>,
    starts: Seq<State>,
    area: Area,
    way: Seq<usize>,
    end: State,
    path: Seq<State>,
) -> bool {
    &&& is_path(bodies, area, path)
    &&& starts.contains(path[0])
    &&& path.last() == end
    &&& way.len() == path.len()
    &&& forall|i: int| 0 <= i < way.len() ==> #[trigger] way[i] == path[i].body
}

pub(super) open spec fn is_chain(
    bodies: Seq<Body>,
    roots: Seq<usize>,
    chain: Seq<usize>,
    end: State,
) -> bool {
    exists|path: Seq<State>, i: int| #[trigger]
        is_path(bodies, Area::Everywhere, path) && 0 <= i < roots.len() && path[0] == #[trigger]
        root_state(roots, i) && path.last() == end && is_named(chain, path)
}

pub(super) open spec fn is_named(way: Seq<usize>, path: Seq<State>) -> bool {
    way.len() == path.len() && forall|i: int| 0 <= i < way.len() ==> #[trigger] way[i] == path[i].body
}

/// Whether a route leads from a state to a loss of one kind, outside the checked crate
pub(super) open spec fn is_route(bodies: Seq<Body>, start: State, kind: Certainty, route: Route) -> bool {
    exists|end: State| #[trigger]
        leads(bodies, seq![start], Area::Outside, route.bodies@, end) && end.moment
            == Moment::Normal && route.loss < bodies[end.body as int].losses@.len()
            && bodies[end.body as int].losses@[route.loss as int].reason.kind() == kind
}

pub(super) open spec fn loses_behind(bodies: Seq<Body>, start: State, kind: Certainty) -> bool {
    exists|to: State| #[trigger]
        reaches(bodies, Area::Outside, start, to) && loses_here(bodies, to, kind)
}

pub(super) open spec fn is_nearest(
    bodies: Seq<Body>,
    start: State,
    kind: Certainty,
    route: Option<Route>,
) -> bool {
    match route {
        Some(route) => is_route(bodies, start, kind, route),
        None => !loses_behind(bodies, start, kind),
    }
}

pub(super) open spec fn are_routes(bodies: Seq<Body>, start: State, routes: Routes) -> bool {
    &&& is_nearest(bodies, start, Certainty::Known, routes.known)
    &&& is_nearest(bodies, start, Certainty::Unknown, routes.unknown)
}

/// Whether a place is a real one, with a real way there and a real loss at its end
#[verifier::opaque]
pub(super) open spec fn is_place(bodies: Seq<Body>, roots: Seq<usize>, place: Place) -> bool {
    exists|state: State| #[trigger]
        is_chain(bodies, roots, place.chain@, state) && is_place_at(bodies, state, place)
}

pub(super) open spec fn is_place_at(bodies: Seq<Body>, state: State, place: Place) -> bool {
    &&& bodies[state.body as int].owner == Owner::Local
    &&& match place.exit {
        None => state.moment == Moment::Normal && place.loss
            < bodies[state.body as int].losses@.len(),
        Some((transfer, way)) => {
            &&& transfer < bodies[state.body as int].transfers@.len()
            &&& bodies[after(bodies[state.body as int].transfers@[transfer as int], state).body as int].owner
                != Owner::Local
            &&& exists|kind: Certainty, route: Route| #[trigger]
                is_route(bodies, after(bodies[state.body as int].transfers@[transfer as int], state), kind, route)
                    && route.bodies@ == way@ && route.loss == place.loss
        },
    }
}

// ---- the search ----

impl<T> Table<T> {
    pub(super) open spec fn size(self) -> nat
        recommends
            self.normal@.len() == self.unwinding@.len(),
    {
        if self.normal@.len() == self.unwinding@.len() {
            self.normal@.len()
        } else {
            0
        }
    }

    pub(super) open spec fn at(self, state: State) -> T {
        match state.moment {
            Moment::Normal => self.normal@[state.body as int],
            Moment::Unwinding => self.unwinding@[state.body as int],
        }
    }
}

pub(super) open spec fn iterates<T>(items: Seq<&T>, list: Seq<T>) -> bool {
    super::super::proof::iterates(items, list)
}

pub(super) open spec fn are_inside(bodies: Seq<Body>, states: Seq<State>) -> bool {
    forall|i: int| 0 <= i < states.len() ==> (#[trigger] states[i]).body < bodies.len()
}

pub(super) open spec fn is_visited(arrivals: Seq<Arrival>, state: State) -> bool {
    exists|i: int| 0 <= i < arrivals.len() && (#[trigger] arrivals[i]).state == state
}

/// Whether the arrivals form trees of real calls that grow from the starts
#[verifier::opaque]
pub(super) open spec fn is_search(
    bodies: Seq<Body>,
    starts: Seq<State>,
    area: Area,
    arrivals: Seq<Arrival>,
) -> bool {
    &&& forall|i: int| 0 <= i < arrivals.len() ==> (#[trigger] arrivals[i]).state.body < bodies.len()
    &&& forall|i: int, j: int|
        0 <= i < j < arrivals.len() ==> (#[trigger] arrivals[i]).state != (#[trigger] arrivals[j]).state
    &&& forall|i: int| 0 <= i < arrivals.len() ==> is_arrival(bodies, starts, area, arrivals, #[trigger] arrivals[i], i)
}

pub(super) open spec fn is_arrival(
    bodies: Seq<Body>,
    starts: Seq<State>,
    area: Area,
    arrivals: Seq<Arrival>,
    arrival: Arrival,
    i: int,
) -> bool {
    match arrival.from {
        None => starts.contains(arrival.state),
        Some(caller) => caller < i && moves(bodies, area, arrivals[caller as int].state, arrival.state),
    }
}

/// Whether the first arrivals already led to everything behind them
#[verifier::opaque]
pub(super) open spec fn is_complete(
    bodies: Seq<Body>,
    area: Area,
    arrivals: Seq<Arrival>,
    done: int,
) -> bool {
    forall|i: int, to: State|
        0 <= i < done && #[trigger] moves(bodies, area, (#[trigger] arrivals[i]).state, to)
            ==> is_visited(arrivals, to)
}

pub(super) open spec fn marks(is_seen: Table<bool>, arrivals: Seq<Arrival>) -> bool {
    forall|state: State|
        state.body < is_seen.size() ==> #[trigger] is_seen.at(state) == is_visited(arrivals, state)
}

/// Whether nothing that was there has changed or moved
pub(super) open spec fn extends(before: Seq<Arrival>, after: Seq<Arrival>) -> bool {
    &&& before.len() <= after.len()
    &&& forall|i: int| 0 <= i < before.len() ==> #[trigger] after[i] == before[i]
    &&& forall|state: State| #[trigger] is_visited(before, state) ==> is_visited(after, state)
}

/// Before the first arrival, there is nothing to show
pub(super) proof fn lemma_no_arrivals(bodies: Seq<Body>, starts: Seq<State>, area: Area, arrivals: Seq<Arrival>)
    requires
        arrivals.len() == 0,
    ensures
        is_search(bodies, starts, area, arrivals),
{
    reveal(is_search);
}

pub(super) proof fn lemma_nothing_done(bodies: Seq<Body>, area: Area, arrivals: Seq<Arrival>)
    ensures
        is_complete(bodies, area, arrivals, 0),
{
    reveal(is_complete);
}

/// What one arrival says about itself
pub(super) proof fn lemma_arrival(
    bodies: Seq<Body>,
    starts: Seq<State>,
    area: Area,
    arrivals: Seq<Arrival>,
    i: int,
)
    requires
        is_search(bodies, starts, area, arrivals),
        0 <= i < arrivals.len(),
    ensures
        arrivals[i].state.body < bodies.len(),
        is_arrival(bodies, starts, area, arrivals, arrivals[i], i),
{
    reveal(is_search);
}

pub(super) proof fn lemma_still_complete(
    bodies: Seq<Body>,
    area: Area,
    before: Seq<Arrival>,
    after: Seq<Arrival>,
    done: int,
)
    requires
        extends(before, after),
        0 <= done <= before.len(),
        is_complete(bodies, area, before, done),
    ensures
        is_complete(bodies, area, after, done),
{
    reveal(is_complete);
    assert forall|i: int, to: State|
        0 <= i < done && #[trigger] moves(bodies, area, (#[trigger] after[i]).state, to) implies
        is_visited(after, to) by {
        assert(after[i] == before[i]);
        assert(moves(bodies, area, before[i].state, to));
        assert(is_visited(before, to));
    }
}

pub(super) proof fn lemma_arrival_added(
    bodies: Seq<Body>,
    starts: Seq<State>,
    area: Area,
    before: Seq<Arrival>,
    after: Seq<Arrival>,
)
    requires
        after.len() == before.len() + 1,
        after == before.push(after.last()),
        is_search(bodies, starts, area, before),
        after.last().state.body < bodies.len(),
        !is_visited(before, after.last().state),
        is_arrival(bodies, starts, area, before, after.last(), before.len() as int),
        after.last().from matches Some(caller) ==> caller < before.len(),
    ensures
        is_search(bodies, starts, area, after),
        forall|state: State| #[trigger]
            is_visited(after, state) <==> is_visited(before, state) || state == after.last().state,
{
    reveal(is_search);
    assert forall|i: int| 0 <= i < before.len() implies #[trigger] after[i] == before[i] by {}
    assert forall|i: int| 0 <= i < after.len() implies is_arrival(
        bodies,
        starts,
        area,
        after,
        #[trigger] after[i],
        i,
    ) by {
        if i < before.len() {
            assert(is_arrival(bodies, starts, area, before, before[i], i));
        }
    }
    assert forall|state: State| is_visited(before, state) || state == after.last().state implies
        #[trigger] is_visited(after, state) by {
        if is_visited(before, state) {
            let i = choose|i: int| 0 <= i < before.len() && (#[trigger] before[i]).state == state;
            assert(after[i].state == state);
        } else {
            assert(after[before.len() as int].state == state);
        }
    }
    assert forall|state: State| #[trigger] is_visited(after, state) implies is_visited(before, state)
        || state == after.last().state by {
        let i = choose|i: int| 0 <= i < after.len() && (#[trigger] after[i]).state == state;
        if i < before.len() {
            assert(before[i].state == state);
        }
    }
}

pub(super) proof fn lemma_position_complete(
    bodies: Seq<Body>,
    area: Area,
    arrivals: Seq<Arrival>,
    done: int,
)
    requires
        0 <= done < arrivals.len(),
        is_complete(bodies, area, arrivals, done),
        ({
            let state = arrivals[done].state;
            let transfers = bodies[state.body as int].transfers@;
            forall|k: int|
                0 <= k < transfers.len() && is_in_area(bodies, area, after(#[trigger] transfers[k], state))
                    ==> is_visited(arrivals, after(transfers[k], state))
        }),
    ensures
        is_complete(bodies, area, arrivals, done + 1),
{
    reveal(is_complete);
    assert forall|i: int, to: State|
        0 <= i < done + 1 && #[trigger] moves(bodies, area, (#[trigger] arrivals[i]).state, to) implies
        is_visited(arrivals, to) by {
        if i == done {
            let state = arrivals[done].state;
            let transfers = bodies[state.body as int].transfers@;
            let k = choose|k: int| 0 <= k < transfers.len() && after(#[trigger] transfers[k], state) == to;
            assert(is_visited(arrivals, after(transfers[k], state)));
        }
    }
}

/// Each function is visited at most once in each moment
pub(super) proof fn lemma_arrivals_are_few(
    bodies: Seq<Body>,
    starts: Seq<State>,
    area: Area,
    arrivals: Seq<Arrival>,
)
    requires
        is_search(bodies, starts, area, arrivals),
    ensures
        arrivals.len() <= 2 * bodies.len(),
{
    reveal(is_search);
    let number = |state: State| 2 * state.body as int + if state.moment == Moment::Normal { 0int } else { 1int };
    let numbers = Seq::new(arrivals.len(), |i: int| number(arrivals[i].state));
    assert forall|i: int, j: int| 0 <= i < numbers.len() && 0 <= j < numbers.len() && i != j implies
        numbers[i] != numbers[j] by {
        if i < j {
            assert(arrivals[i].state != arrivals[j].state);
        } else {
            assert(arrivals[j].state != arrivals[i].state);
        }
    }
    assert(numbers.no_duplicates());
    numbers.unique_seq_to_set();
    let all = vstd::set_lib::set_int_range(0, 2 * bodies.len() as int);
    vstd::set_lib::lemma_int_range(0, 2 * bodies.len() as int);
    assert(numbers.to_set().subset_of(all)) by {
        broadcast use vstd::set::group_set_lemmas;

        assert forall|n: int| numbers.to_set().contains(n) implies #[trigger] all.contains(n) by {
            let i = choose|i: int| 0 <= i < numbers.len() && numbers[i] == n;
            assert(arrivals[i].state.body < bodies.len());
        }
    }
    vstd::set_lib::lemma_len_subset(numbers.to_set(), all);
}

proof fn lemma_path_is_visited(
    bodies: Seq<Body>,
    area: Area,
    arrivals: Seq<Arrival>,
    path: Seq<State>,
    i: int,
)
    requires
        is_complete(bodies, area, arrivals, arrivals.len() as int),
        is_path(bodies, area, path),
        is_visited(arrivals, path[0]),
        0 <= i < path.len(),
    ensures
        is_visited(arrivals, path[i]),
    decreases i,
{
    reveal(is_complete);
    if i > 0 {
        lemma_path_is_visited(bodies, area, arrivals, path, i - 1);
        assert(moves_next(bodies, area, path, i - 1));
        let k = choose|k: int| 0 <= k < arrivals.len() && (#[trigger] arrivals[k]).state == path[i - 1];
        assert(moves(bodies, area, arrivals[k].state, path[i]));
    }
}

// ---- ways ----

/// Whether the states of a way were collected from its end, next to the names of their functions
pub(super) open spec fn is_trail(
    bodies: Seq<Body>,
    area: Area,
    trail: Seq<State>,
    backwards: Seq<usize>,
) -> bool {
    &&& trail.len() > 0
    &&& trail.len() == backwards.len()
    &&& forall|i: int| 0 <= i < trail.len() ==> #[trigger] backwards[i] == trail[i].body
    &&& forall|i: int| 0 <= i < trail.len() - 1 ==> moves(bodies, area, trail[i + 1], #[trigger] trail[i])
}

pub(super) proof fn lemma_trail_leads(
    bodies: Seq<Body>,
    starts: Seq<State>,
    area: Area,
    trail: Seq<State>,
    way: Seq<usize>,
)
    requires
        starts.contains(trail.last()),
        exists|backwards: Seq<usize>| #[trigger]
            is_trail(bodies, area, trail, backwards) && way == backwards.reverse(),
    ensures
        leads(bodies, starts, area, way, trail[0]),
{
    let backwards = choose|backwards: Seq<usize>| #[trigger]
        is_trail(bodies, area, trail, backwards) && way == backwards.reverse();
    let path = trail.reverse();
    let count = trail.len() as int;
    assert forall|i: int| 0 <= i < path.len() - 1 implies #[trigger] moves_next(bodies, area, path, i) by {
        assert(path[i] == trail[count - 1 - i]);
        assert(path[i + 1] == trail[count - 2 - i]);
        assert(moves(bodies, area, trail[count - 2 - i + 1], trail[count - 2 - i]));
    }
    assert(path.last() == trail[0]);
    assert(path[0] == trail.last());
    assert forall|i: int| 0 <= i < way.len() implies #[trigger] way[i] == path[i].body by {
        assert(backwards[count - 1 - i] == trail[count - 1 - i].body);
    }
    assert(is_way(bodies, starts, area, way, trail[0], path));
}

pub(super) open spec fn are_starts(roots: Seq<usize>, starts: Seq<State>) -> bool {
    starts.len() == roots.len() && forall|i: int| 0 <= i < starts.len() ==> #[trigger] starts[i] == root_state(roots, i)
}

pub(super) proof fn lemma_chain(
    bodies: Seq<Body>,
    roots: Seq<usize>,
    starts: Seq<State>,
    chain: Seq<usize>,
    end: State,
)
    requires
        are_starts(roots, starts),
        leads(bodies, starts, Area::Everywhere, chain, end),
    ensures
        is_chain(bodies, roots, chain, end),
{
    let path = choose|path: Seq<State>| #[trigger] is_way(bodies, starts, Area::Everywhere, chain, end, path);
    let i = choose|i: int| 0 <= i < starts.len() && starts[i] == path[0];
    assert(starts[i] == root_state(roots, i));
    assert(is_named(chain, path));
}

pub(super) proof fn lemma_route_found(
    bodies: Seq<Body>,
    start: State,
    kind: Certainty,
    starts: Seq<State>,
    end: State,
    route: Route,
)
    requires
        starts =~= seq![start],
        leads(bodies, starts, Area::Outside, route.bodies@, end),
        end.moment == Moment::Normal,
        route.loss < bodies[end.body as int].losses@.len(),
        bodies[end.body as int].losses@[route.loss as int].reason.kind() == kind,
    ensures
        is_route(bodies, start, kind, route),
{
    assert(starts == seq![start]);
    assert(leads(bodies, seq![start], Area::Outside, route.bodies@, end));
}

pub(super) proof fn lemma_no_route(
    bodies: Seq<Body>,
    start: State,
    kind: Certainty,
    arrivals: Seq<Arrival>,
)
    requires
        is_complete(bodies, Area::Outside, arrivals, arrivals.len() as int),
        is_visited(arrivals, start),
        forall|i: int| 0 <= i < arrivals.len() ==> !loses_here(bodies, (#[trigger] arrivals[i]).state, kind),
    ensures
        !loses_behind(bodies, start, kind),
{
    if loses_behind(bodies, start, kind) {
        let to = choose|to: State| #[trigger]
            reaches(bodies, Area::Outside, start, to) && loses_here(bodies, to, kind);
        let path = choose|path: Seq<State>| #[trigger]
            is_path(bodies, Area::Outside, path) && path[0] == start && path.last() == to;
        lemma_path_is_visited(bodies, Area::Outside, arrivals, path, path.len() - 1);
    }
}

impl Atlas {
    #[verifier::opaque]
    pub(super) open spec fn is_right(self, bodies: Seq<Body>) -> bool {
        &&& self.indices.size() == bodies.len()
        &&& forall|state: State|
            state.body < bodies.len() ==> (#[trigger] self.indices.at(state) matches Some(index)
                ==> index < self.routes@.len() && are_routes(bodies, state, self.routes@[index as int]))
    }
}

/// An atlas without routes is right
pub(super) proof fn lemma_empty_atlas(atlas: Atlas, bodies: Seq<Body>)
    requires
        atlas.indices.size() == bodies.len(),
        forall|state: State| state.body < bodies.len() ==> #[trigger] atlas.indices.at(state) is None,
    ensures
        atlas.is_right(bodies),
{
    reveal(Atlas::is_right);
}

/// What a known position says
pub(super) proof fn lemma_known_route(atlas: Atlas, bodies: Seq<Body>, state: State)
    requires
        atlas.is_right(bodies),
        state.body < bodies.len(),
    ensures
        atlas.indices.size() == bodies.len(),
        atlas.indices.at(state) matches Some(index) ==> index < atlas.routes@.len() && are_routes(
            bodies,
            state,
            atlas.routes@[index as int],
        ),
{
    reveal(Atlas::is_right);
}

pub(super) proof fn lemma_route_noted(before: Atlas, after: Atlas, bodies: Seq<Body>, state: State, routes: Routes)
    requires
        before.is_right(bodies),
        state.body < bodies.len(),
        are_routes(bodies, state, routes),
        after.routes@ == before.routes@.push(routes),
        after.indices.size() == before.indices.size(),
        forall|other: State| other.body < bodies.len() ==> #[trigger] after.indices.at(other) == if other == state {
            Some(before.routes@.len() as usize)
        } else {
            before.indices.at(other)
        },
        before.routes@.len() <= usize::MAX,
    ensures
        after.is_right(bodies),
{
    reveal(Atlas::is_right);
}

// ---- the places ----

/// Whether a call out of the crate leads to a loss
pub(super) open spec fn is_lossy_exit(bodies: Seq<Body>, state: State, k: int) -> bool {
    let next = after(bodies[state.body as int].transfers@[k], state);
    &&& bodies[next.body as int].owner != Owner::Local
    &&& loses_behind(bodies, next, Certainty::Known) || loses_behind(bodies, next, Certainty::Unknown)
}

pub(super) open spec fn has_lossy_exit(bodies: Seq<Body>, state: State) -> bool {
    exists|k: int| 0 <= k < bodies[state.body as int].transfers@.len() && #[trigger] is_lossy_exit(bodies, state, k)
}

/// Whether a call out of the crate leads to this kind of loss
pub(super) open spec fn is_exit_to(bodies: Seq<Body>, state: State, k: int, kind: Certainty) -> bool {
    let next = after(bodies[state.body as int].transfers@[k], state);
    bodies[next.body as int].owner != Owner::Local && loses_behind(bodies, next, kind)
}

/// Whether a place names a call out of the crate together with this kind of loss
pub(super) open spec fn is_exit_place(bodies: Seq<Body>, place: Place, k: int, kind: Certainty) -> bool {
    place.exit matches Some((transfer, way)) && transfer == k && way@.len() > 0
        && bodies[way@.last() as int].losses@[place.loss as int].reason.kind() == kind
}

pub(super) open spec fn is_exit_shown(bodies: Seq<Body>, places: Seq<Place>, k: int, kind: Certainty) -> bool {
    exists|i: int| 0 <= i < places.len() && #[trigger] is_exit_place(bodies, places[i], k, kind)
}

/// Whether the first calls have a place for each kind of loss, so that neither kind hides the other
pub(super) open spec fn are_exits_shown(bodies: Seq<Body>, state: State, places: Seq<Place>, end: int) -> bool {
    forall|k: int, kind: Certainty|
        0 <= k < end && #[trigger] is_exit_to(bodies, state, k, kind) ==> is_exit_shown(bodies, places, k, kind)
}

/// Whether a function of the crate has to be named by a finding
pub(super) open spec fn shows_loss(bodies: Seq<Body>, state: State) -> bool {
    bodies[state.body as int].owner == Owner::Local && (loses(bodies, state) || has_lossy_exit(bodies, state))
}

pub(super) proof fn lemma_own_place(
    bodies: Seq<Body>,
    roots: Seq<usize>,
    chain: Seq<usize>,
    state: State,
    place: Place,
)
    requires
        is_chain(bodies, roots, chain, state),
        place.chain@ =~= chain,
        is_place_at(bodies, state, place),
    ensures
        is_place(bodies, roots, place),
{
    reveal(is_place);
    assert(is_chain(bodies, roots, place.chain@, state));
}

pub(super) proof fn lemma_exit(bodies: Seq<Body>, state: State, k: int, routes: Routes)
    requires
        are_routes(bodies, after(bodies[state.body as int].transfers@[k], state), routes),
    ensures
        is_lossy_exit(bodies, state, k) ==> routes.known is Some || routes.unknown is Some,
{
}

pub(super) proof fn lemma_exit_place(
    bodies: Seq<Body>,
    roots: Seq<usize>,
    chain: Seq<usize>,
    state: State,
    kind: Certainty,
    route: Route,
    place: Place,
)
    requires
        is_chain(bodies, roots, chain, state),
        bodies[state.body as int].owner == Owner::Local,
        place.chain@ =~= chain,
        place.exit matches Some((transfer, way)) && way@ == route.bodies@ && transfer
            < bodies[state.body as int].transfers@.len() && ({
            let next = after(bodies[state.body as int].transfers@[transfer as int], state);
            bodies[next.body as int].owner != Owner::Local && is_route(bodies, next, kind, route)
        }),
        place.loss == route.loss,
    ensures
        is_place(bodies, roots, place),
        place.exit matches Some((transfer, way)) ==> is_exit_place(bodies, place, transfer as int, kind),
{
    assert(is_place_at(bodies, state, place));
    lemma_own_place(bodies, roots, chain, state, place);
}

/// One more call has its places, and the earlier ones keep theirs
pub(super) proof fn lemma_exit_shown(
    bodies: Seq<Body>,
    state: State,
    k: int,
    before: Seq<Place>,
    after: Seq<Place>,
)
    requires
        are_exits_shown(bodies, state, before, k),
        before.len() <= after.len(),
        forall|i: int| 0 <= i < before.len() ==> after[i] == #[trigger] before[i],
        is_exit_to(bodies, state, k, Certainty::Known) ==> is_exit_shown(bodies, after, k, Certainty::Known),
        is_exit_to(bodies, state, k, Certainty::Unknown) ==> is_exit_shown(bodies, after, k, Certainty::Unknown),
    ensures
        are_exits_shown(bodies, state, after, k + 1),
{
    assert forall|j: int, kind: Certainty|
        0 <= j < k + 1 && #[trigger] is_exit_to(bodies, state, j, kind) implies is_exit_shown(bodies, after, j, kind) by {
        if j < k {
            let i = choose|i: int| 0 <= i < before.len() && #[trigger] is_exit_place(bodies, before[i], j, kind);
            assert(is_exit_place(bodies, after[i], j, kind));
        } else {
            match kind {
                Certainty::Known => {},
                Certainty::Unknown => {},
            }
        }
    }
}

/// The functions of a place exist, so a finding can name them
pub(super) proof fn lemma_place_inside(bodies: Seq<Body>, roots: Seq<usize>, place: Place)
    requires
        is_closed(bodies),
        are_local(bodies, roots),
        is_place(bodies, roots, place),
    ensures
        place.chain@.len() > 0,
        forall|i: int| 0 <= i < place.chain@.len() ==> #[trigger] place.chain@[i] < bodies.len(),
        match place.exit {
            None => place.loss < bodies[place.chain@.last() as int].losses@.len(),
            Some((transfer, way)) => {
                &&& transfer < bodies[place.chain@.last() as int].transfers@.len()
                &&& way@.len() > 0
                &&& forall|i: int| 0 <= i < way@.len() ==> #[trigger] way@[i] < bodies.len()
                &&& place.loss < bodies[way@.last() as int].losses@.len()
            },
        },
{
    reveal(is_place);
    let state = choose|state: State| #[trigger]
        is_chain(bodies, roots, place.chain@, state) && is_place_at(bodies, state, place);
    let (path, r) = choose|path: Seq<State>, r: int| #[trigger]
        is_path(bodies, Area::Everywhere, path) && 0 <= r < roots.len() && path[0] == #[trigger]
        root_state(roots, r) && path.last() == state && is_named(place.chain@, path);
    assert(roots[r] < bodies.len());
    assert forall|i: int| 0 <= i < place.chain@.len() implies #[trigger] place.chain@[i] < bodies.len() by {
        lemma_path_stays_inside(bodies, Area::Everywhere, path, i);
    }
    if let Some((transfer, way)) = place.exit {
        let next = after(bodies[state.body as int].transfers@[transfer as int], state);
        lemma_path_stays_inside(bodies, Area::Everywhere, path, path.len() - 1);
        assert(next.body < bodies.len());
        let (kind, route) = choose|kind: Certainty, route: Route| #[trigger]
            is_route(bodies, next, kind, route) && route.bodies@ == way@ && route.loss == place.loss;
        let end = choose|end: State| #[trigger]
            leads(bodies, seq![next], Area::Outside, route.bodies@, end) && end.moment == Moment::Normal
                && route.loss < bodies[end.body as int].losses@.len()
                && bodies[end.body as int].losses@[route.loss as int].reason.kind() == kind;
        let behind = choose|path: Seq<State>| #[trigger]
            is_way(bodies, seq![next], Area::Outside, route.bodies@, end, path);
        assert(behind[0] == next);
        assert forall|i: int| 0 <= i < way@.len() implies #[trigger] way@[i] < bodies.len() by {
            lemma_path_stays_inside(bodies, Area::Outside, behind, i);
        }
    }
}

proof fn lemma_path_stays_inside(bodies: Seq<Body>, area: Area, path: Seq<State>, i: int)
    requires
        is_closed(bodies),
        is_path(bodies, area, path),
        path[0].body < bodies.len(),
        0 <= i < path.len(),
    ensures
        path[i].body < bodies.len(),
    decreases i,
{
    if i > 0 {
        lemma_path_stays_inside(bodies, area, path, i - 1);
        assert(moves_next(bodies, area, path, i - 1));
    }
}

/// A path outside the crate is also a path
proof fn lemma_joined(
    bodies: Seq<Body>,
    first: Seq<State>,
    second: Seq<State>,
) -> (joined: Seq<State>)
    requires
        is_path(bodies, Area::Everywhere, first),
        is_path(bodies, Area::Outside, second),
        moves(bodies, Area::Everywhere, first.last(), second[0]),
    ensures
        is_path(bodies, Area::Everywhere, joined),
        joined[0] == first[0],
        joined.last() == second.last(),
{
    let joined = first + second;
    let count = first.len() as int;
    assert forall|i: int| 0 <= i < joined.len() - 1 implies #[trigger]
        moves_next(bodies, Area::Everywhere, joined, i) by {
        if i < count - 1 {
            assert(moves_next(bodies, Area::Everywhere, first, i));
        } else if i >= count {
            assert(moves_next(bodies, Area::Outside, second, i - count));
        }
    }
    joined
}

/// A finding is never invented
pub(super) proof fn lemma_place_loses(bodies: Seq<Body>, roots: Seq<usize>, place: Place)
    requires
        is_place(bodies, roots, place),
    ensures
        can_lose(bodies, roots),
{
    reveal(is_place);
    let state = choose|state: State| #[trigger]
        is_chain(bodies, roots, place.chain@, state) && is_place_at(bodies, state, place);
    let (path, r) = choose|path: Seq<State>, r: int| #[trigger]
        is_path(bodies, Area::Everywhere, path) && 0 <= r < roots.len() && path[0] == #[trigger]
        root_state(roots, r) && path.last() == state && is_named(place.chain@, path);
    match place.exit {
        None => {
            assert(reaches(bodies, Area::Everywhere, root_state(roots, r), state));
        },
        Some((transfer, way)) => {
            let next = after(bodies[state.body as int].transfers@[transfer as int], state);
            let (kind, route) = choose|kind: Certainty, route: Route| #[trigger]
                is_route(bodies, next, kind, route) && route.bodies@ == way@ && route.loss == place.loss;
            let end = choose|end: State| #[trigger]
                leads(bodies, seq![next], Area::Outside, route.bodies@, end) && end.moment
                    == Moment::Normal && route.loss < bodies[end.body as int].losses@.len()
                    && bodies[end.body as int].losses@[route.loss as int].reason.kind() == kind;
            let behind = choose|path: Seq<State>| #[trigger]
                is_way(bodies, seq![next], Area::Outside, route.bodies@, end, path);
            assert(behind[0] == next);
            assert(moves(bodies, Area::Everywhere, state, next));
            let joined = lemma_joined(bodies, path, behind);
            assert(is_path(bodies, Area::Everywhere, joined));
            assert(reaches(bodies, Area::Everywhere, root_state(roots, r), end));
        },
    }
}

/// The last function of the crate on a way to a loss is the one that a finding names
proof fn lemma_last_local(bodies: Seq<Body>, path: Seq<State>, last: int)
    requires
        is_path(bodies, Area::Everywhere, path),
        loses(bodies, path.last()),
        0 <= last < path.len(),
        bodies[path[last].body as int].owner == Owner::Local,
        forall|i: int| last < i < path.len() ==> bodies[(#[trigger] path[i]).body as int].owner != Owner::Local,
    ensures
        shows_loss(bodies, path[last]),
{
    if last < path.len() - 1 {
        let end = path.last();
        let behind = path.subrange(last + 1, path.len() as int);
        assert forall|i: int| 0 <= i < behind.len() - 1 implies #[trigger]
            moves_next(bodies, Area::Outside, behind, i) by {
            assert(moves_next(bodies, Area::Everywhere, path, last + 1 + i));
            assert(behind[i + 1] == path[last + 2 + i]);
        }
        assert(is_path(bodies, Area::Outside, behind));
        assert(behind[0] == path[last + 1]);
        assert(behind.last() == end);
        assert(reaches(bodies, Area::Outside, path[last + 1], end));
        let kind = bodies[end.body as int].losses@[0].reason.kind();
        assert(loses_here(bodies, end, kind));
        assert(loses_behind(bodies, path[last + 1], kind));
        assert(moves_next(bodies, Area::Everywhere, path, last));
        let transfers = bodies[path[last].body as int].transfers@;
        let k = choose|k: int|
            0 <= k < transfers.len() && after(#[trigger] transfers[k], path[last]) == path[last + 1];
        assert(is_lossy_exit(bodies, path[last], k));
    }
}

proof fn lemma_find_last_local(bodies: Seq<Body>, path: Seq<State>, end: int) -> (last: int)
    requires
        0 <= end < path.len(),
        bodies[path[0].body as int].owner == Owner::Local,
    ensures
        0 <= last <= end,
        bodies[path[last].body as int].owner == Owner::Local,
        forall|i: int| last < i <= end ==> bodies[(#[trigger] path[i]).body as int].owner != Owner::Local,
    decreases end,
{
    if bodies[path[end].body as int].owner == Owner::Local {
        end
    } else {
        lemma_find_last_local(bodies, path, end - 1)
    }
}

/// Without a place, no function of the crate leads to a loss
pub(super) proof fn lemma_nothing_missing(
    bodies: Seq<Body>,
    roots: Seq<usize>,
    starts: Seq<State>,
    arrivals: Seq<Arrival>,
    count: int,
)
    requires
        are_local(bodies, roots),
        are_starts(roots, starts),
        is_complete(bodies, Area::Everywhere, arrivals, arrivals.len() as int),
        forall|i: int| 0 <= i < starts.len() ==> is_visited(arrivals, #[trigger] starts[i]),
        forall|i: int|
            0 <= i < arrivals.len() && shows_loss(bodies, (#[trigger] arrivals[i]).state) ==> count > 0,
    ensures
        can_lose(bodies, roots) ==> count > 0,
{
    if can_lose(bodies, roots) {
        let (r, to) = choose|r: int, to: State|
            0 <= r < roots.len() && #[trigger] reaches(bodies, Area::Everywhere, root_state(roots, r), to)
                && loses(bodies, to);
        let path = choose|path: Seq<State>| #[trigger]
            is_path(bodies, Area::Everywhere, path) && path[0] == root_state(roots, r) && path.last() == to;
        assert(starts[r] == root_state(roots, r));
        assert(bodies[roots[r] as int].owner == Owner::Local);
        let last = lemma_find_last_local(bodies, path, path.len() - 1);
        lemma_last_local(bodies, path, last);
        lemma_path_is_visited(bodies, Area::Everywhere, arrivals, path, last);
        let k = choose|k: int| 0 <= k < arrivals.len() && (#[trigger] arrivals[k]).state == path[last];
        assert(shows_loss(bodies, arrivals[k].state));
    }
}

impl Known {
    /// Whether every place has a finding in a list of this length
    pub(super) open spec fn points_into(self, length: int) -> bool {
        &&& vstd::std_specs::btree::btree_map_inv(&self.by_place)
        &&& forall|id: usize| #[trigger] self.by_place@.contains_key(id) ==> self.by_place@[id] < length
    }
}

} // verus!
