//! Follows values that must be finished through all functions of a crate
//!
//! The driver describes each function once: what it calls, and where it can lose such a value. A
//! loss only counts while the thread runs normally, because a value that is dropped by a panic has
//! nobody left to finish it. The analysis therefore visits each function up to twice, once for each
//! [`Moment`]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
#[cfg(verus_only)]
use vstd::{prelude::*, std_specs::iter::IteratorSpec};

use super::{GraphError, NodeId, Owner, PlaceId, Site, SourceLocation, UnknownReason};
use crate::{
    policy::Followed,
    report::{DiagnosticCode, LostValue},
};

#[cfg(verus_only)]
pub mod proof;

#[cfg(verus_only)]
verus! {
    broadcast use vstd::std_specs::btree::group_btree_axioms;
}

/// What the thread is doing while a function runs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(verus_only, verus_verify)]
pub enum Moment {
    /// Nothing is unwinding
    Normal,
    /// A panic is on its way through the stack
    Unwinding,
}

/// How a call changes the [`Moment`]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(verus_only, verus_verify)]
pub enum Passage {
    /// The callee runs in the moment of its caller, also inside `catch_unwind`
    Same,
    /// The call is only reached by unwinding
    Cleanup,
    /// The callee starts on a new thread, where nothing is unwinding yet
    Thread,
}

#[cfg_attr(verus_only, verus_verify)]
impl Passage {
    /// Returns the moment in which the callee starts
    #[cfg_attr(verus_only, verus_spec(moment => ensures moment == proof::entered(self, from)))]
    pub fn enter(self, from: Moment) -> Moment {
        match self {
            Self::Same => from,
            Self::Cleanup => Moment::Unwinding,
            Self::Thread => Moment::Normal,
        }
    }
}

/// How ownership can end without the end that the type asks for
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Escape {
    /// `forget` or `ManuallyDrop`
    Forgotten,
    /// `Box::leak` and its relatives
    Leaked,
    /// A raw pointer or a transmuted value, which no longer has a destructor
    RawOwnership,
    /// A trait object, whose type no longer says that it must be finished
    TypeErasure,
    /// `Rc` or `Arc`, where a cycle keeps the value forever
    SharedOwnership,
    /// A static, which is never dropped
    Static,
}

/// What can happen to a value that must be finished
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum LossReason {
    /// It is dropped
    Dropped,
    /// It goes where no destructor can notice it
    Escaped(Escape),
    /// The checker cannot follow it
    Unknown(UnknownReason),
}

#[cfg_attr(verus_only, verus_verify)]
impl LossReason {
    /// Returns the diagnostic code of the finding
    pub const fn code(self) -> DiagnosticCode {
        match self {
            Self::Dropped | Self::Escaped(_) => DiagnosticCode::LostObligation,
            Self::Unknown(reason) => reason.code(),
        }
    }

    #[cfg_attr(verus_only, verus_spec(certainty => ensures certainty == self.kind()))]
    const fn certainty(self) -> Certainty {
        match self {
            Self::Dropped | Self::Escaped(_) => Certainty::Known,
            Self::Unknown(_) => Certainty::Unknown,
        }
    }
}

/// Kinds of loss that never hide each other
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(verus_only, verus_verify)]
enum Certainty {
    Known,
    Unknown,
}

/// Place where a function can lose a value
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Loss {
    /// What happens to the value
    pub reason: LossReason,
    /// Operation as shown to a user, such as `core::mem::forget`
    pub operation: String,
    /// Where it happens, or `None` in generated code without a source position
    pub site: Option<Site>,
    /// Where the value entered this function, when the driver could trace it
    pub origin: Option<SourceLocation>,
}

/// Call that can receive or produce a value that must be finished
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Transfer {
    /// Called function
    pub callee: NodeId,
    /// How the call changes the moment
    pub passage: Passage,
    /// Call site, or `None` in generated code without a source position
    pub site: Option<Site>,
    /// Where the value entered this function, when the driver could trace it
    pub origin: Option<SourceLocation>,
}

/// Function with everything it can do to a value that must be finished
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Body {
    /// Owner of the source, which decides whether a finding can point into it
    pub owner: Owner,
    /// Name for people only
    pub label: String,
    /// Calls in visit order
    pub transfers: Vec<Transfer>,
    /// Losses in visit order
    pub losses: Vec<Loss>,
}

/// Collects a [`Custody`], and refuses an incomplete one
#[derive(Debug, Default)]
#[cfg_attr(verus_only, verus_verify)]
pub struct CustodyBuilder {
    bodies: Vec<Body>,
    is_described: Vec<bool>,
    roots: Vec<NodeId>,
}

impl CustodyBuilder {
    /// Adds a function that is described later
    pub fn intern(&mut self, label: String, owner: Owner) -> NodeId {
        self.bodies.push(Body {
            owner,
            label,
            transfers: Vec::new(),
            losses: Vec::new(),
        });
        self.is_described.push(false);

        NodeId(self.bodies.len() - 1)
    }

    /// Adds a function of the checked crate, which can be called from anywhere
    pub fn add_root(&mut self, body: NodeId) {
        self.roots.push(body);
    }

    /// Describes a function
    ///
    /// # Errors
    ///
    /// Fails on a foreign handle and on a second description
    pub fn describe(
        &mut self,
        body: NodeId,
        transfers: Vec<Transfer>,
        losses: Vec<Loss>,
    ) -> Result<(), GraphError> {
        let Some(is_described) = self.is_described.get_mut(body.0) else {
            return Err(GraphError::ForeignNode(body.0));
        };
        let slot = &mut self.bodies[body.0];
        if std::mem::replace(is_described, true) {
            return Err(GraphError::DescribedTwice(slot.label.clone()));
        }
        slot.transfers = transfers;
        slot.losses = losses;

        Ok(())
    }

    /// Checks the whole graph
    ///
    /// # Errors
    ///
    /// Fails on an undescribed function, a foreign handle or a root outside the checked crate
    pub fn finish(self) -> Result<Custody, GraphError> {
        if let Some(missing) = self.is_described.iter().position(|described| !described) {
            return Err(GraphError::Undescribed(self.bodies[missing].label.clone()));
        }

        Custody::new(self.bodies, self.roots)
    }
}

/// Every function that can hold a value that must be finished
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Custody {
    bodies: Vec<Body>,
    roots: Vec<usize>,
}

impl Custody {
    fn new(bodies: Vec<Body>, entries: Vec<NodeId>) -> Result<Self, GraphError> {
        for body in &bodies {
            for transfer in &body.transfers {
                if transfer.callee.0 >= bodies.len() {
                    return Err(GraphError::ForeignNode(transfer.callee.0));
                }
            }
        }
        let mut roots = Vec::new();
        for entry in &entries {
            if entry.0 >= bodies.len() || bodies[entry.0].owner != Owner::Local {
                return Err(GraphError::ForeignNode(entry.0));
            }
            roots.push(entry.0);
        }

        Ok(Self { bodies, roots })
    }

    /// Returns every function in interning order
    pub fn bodies(&self) -> &[Body] {
        &self.bodies
    }

    /// Returns the functions of the checked crate, each of which starts in [`Moment::Normal`]
    pub fn roots(&self) -> impl Iterator<Item = &Body> {
        self.roots.iter().map(|&root| &self.bodies[root])
    }
}

/// Function together with the moment in which it runs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
struct State {
    body: usize,
    moment: Moment,
}

/// One entry for each [`State`]
#[cfg_attr(verus_only, verus_verify)]
struct Table<T> {
    normal: Vec<T>,
    unwinding: Vec<T>,
}

#[cfg_attr(verus_only, verus_verify)]
impl<T: Copy> Table<T> {
    #[cfg_attr(verus_only, verus_spec(table => ensures
        table.size() == bodies,
        forall|state: State| state.body < bodies ==> #[trigger] table.at(state) == value,))]
    fn new(value: T, bodies: usize) -> Self {
        let mut normal = Vec::new();
        let mut unwinding = Vec::new();
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            normal@.len() == iter.index(),
            unwinding@.len() == iter.index(),
            forall|i: int| 0 <= i < normal@.len() ==> #[trigger] normal@[i] == value,
            forall|i: int| 0 <= i < unwinding@.len() ==> #[trigger] unwinding@[i] == value,
        ))]
        for _ in 0..bodies {
            normal.push(value);
            unwinding.push(value);
        }

        Self { normal, unwinding }
    }

    #[cfg_attr(verus_only, verus_spec(value =>
        requires state.body < self.size(),
        ensures value == self.at(state),))]
    fn get(&self, state: State) -> T {
        match state.moment {
            Moment::Normal => self.normal[state.body],
            Moment::Unwinding => self.unwinding[state.body],
        }
    }

    #[cfg_attr(verus_only, verus_spec(
        requires state.body < old(self).size(),
        ensures
            final(self).size() == old(self).size(),
            forall|other: State| other.body < old(self).size() ==>
                #[trigger] final(self).at(other) == if other == state { value } else { old(self).at(other) },))]
    fn set(&mut self, state: State, value: T) {
        match state.moment {
            Moment::Normal => self.normal[state.body] = value,
            Moment::Unwinding => self.unwinding[state.body] = value,
        }
    }
}

/// Which calls a search follows
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(verus_only, verus_verify)]
enum Area {
    /// Every call
    Everywhere,
    /// Only calls that stay outside the checked crate, whose own functions are judged on their own
    Outside,
}

/// First arrival at a state, which is on a shortest path
#[cfg_attr(verus_only, verus_verify)]
struct Arrival {
    state: State,
    /// Position of the caller in the list of arrivals, or `None` at a start
    from: Option<usize>,
}

/// Notes the first arrival at a state, and ignores every later one
#[cfg_attr(verus_only, verus_spec(
    with Ghost(bodies): Ghost<Seq<Body>>, Ghost(starts): Ghost<Seq<State>>, Ghost(area): Ghost<Area>
    requires
        old(is_seen).size() == bodies.len(),
        state.body < bodies.len(),
        proof::is_search(bodies, starts, area, old(arrivals)@),
        proof::marks(*old(is_seen), old(arrivals)@),
        from matches Some(caller) ==> caller < old(arrivals)@.len(),
        proof::is_arrival(bodies, starts, area, old(arrivals)@, Arrival { state, from }, old(arrivals)@.len() as int),
    ensures
        final(is_seen).size() == bodies.len(),
        proof::is_search(bodies, starts, area, final(arrivals)@),
        proof::marks(*final(is_seen), final(arrivals)@),
        proof::is_visited(final(arrivals)@, state),
        proof::extends(old(arrivals)@, final(arrivals)@),))]
fn arrive(
    is_seen: &mut Table<bool>,
    arrivals: &mut Vec<Arrival>,
    state: State,
    from: Option<usize>,
) {
    if is_seen.get(state) {
        return;
    }
    is_seen.set(state, true);
    arrivals.push(Arrival { state, from });
    #[cfg(verus_only)]
    proof! { proof::lemma_arrival_added(bodies, starts, area, old(arrivals)@, arrivals@); }
}

/// Visits everything that the starts can reach, in breadth-first order
#[cfg_attr(verus_only, verus_spec(arrivals =>
    requires
        proof::is_closed(bodies@),
        proof::are_inside(bodies@, starts@),
    ensures
        proof::is_search(bodies@, starts@, area, arrivals@),
        proof::is_complete(bodies@, area, arrivals@, arrivals@.len() as int),
        forall|i: int| 0 <= i < starts@.len() ==> proof::is_visited(arrivals@, #[trigger] starts@[i]),))]
fn search(bodies: &[Body], starts: &[State], area: Area) -> Vec<Arrival> {
    let mut is_seen = Table::new(false, bodies.len());
    let mut arrivals = Vec::<Arrival>::new();
    #[cfg(verus_only)]
    proof! { proof::lemma_no_arrivals(bodies@, starts@, area, arrivals@); }
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        proof::iterates(iter.seq(), starts@),
        proof::is_closed(bodies@),
        proof::are_inside(bodies@, starts@),
        is_seen.size() == bodies@.len(),
        proof::is_search(bodies@, starts@, area, arrivals@),
        proof::marks(is_seen, arrivals@),
        forall|i: int| 0 <= i < iter.index() ==> proof::is_visited(arrivals@, #[trigger] starts@[i]),
    ))]
    for state in starts {
        #[cfg(verus_only)]
        proof! { assert(*state == starts@[iter.index() as int]); }
        #[cfg_attr(verus_only, verus_spec(with Ghost(bodies@), Ghost(starts@), Ghost(area)))]
        arrive(&mut is_seen, &mut arrivals, *state, None);
    }

    let mut position = 0;
    #[cfg(verus_only)]
    proof! { proof::lemma_nothing_done(bodies@, area, arrivals@); }
    #[cfg_attr(verus_only, verus_spec(
        invariant
            proof::is_closed(bodies@),
            proof::are_inside(bodies@, starts@),
            is_seen.size() == bodies@.len(),
            position <= arrivals@.len(),
            proof::is_search(bodies@, starts@, area, arrivals@),
            proof::is_complete(bodies@, area, arrivals@, position as int),
            proof::marks(is_seen, arrivals@),
            forall|i: int| 0 <= i < starts@.len() ==> proof::is_visited(arrivals@, #[trigger] starts@[i]),
        ensures position == arrivals@.len(),
        decreases 2 * bodies@.len() - position,
    ))]
    while position < arrivals.len() {
        #[cfg(verus_only)]
        proof! {
            proof::lemma_arrivals_are_few(bodies@, starts@, area, arrivals@);
            proof::lemma_arrival(bodies@, starts@, area, arrivals@, position as int);
        }
        let state = arrivals[position].state;
        let transfers = &bodies[state.body].transfers;
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            proof::is_closed(bodies@),
            proof::are_inside(bodies@, starts@),
            is_seen.size() == bodies@.len(),
            position < arrivals@.len(),
            state == arrivals@[position as int].state,
            state.body < bodies@.len(),
            transfers@ == bodies@[state.body as int].transfers@,
            proof::iterates(iter.seq(), transfers@),
            proof::is_search(bodies@, starts@, area, arrivals@),
            proof::is_complete(bodies@, area, arrivals@, position as int),
            proof::marks(is_seen, arrivals@),
            forall|i: int| 0 <= i < starts@.len() ==> proof::is_visited(arrivals@, #[trigger] starts@[i]),
            forall|k: int| 0 <= k < iter.index()
                && proof::is_in_area(bodies@, area, proof::after(#[trigger] transfers@[k], state))
                ==> proof::is_visited(arrivals@, proof::after(transfers@[k], state)),
        ))]
        for transfer in transfers {
            let next = State {
                body: transfer.callee.0,
                moment: transfer.passage.enter(state.moment),
            };
            #[cfg(verus_only)]
            proof_decl! {
                let ghost before = arrivals@;
                assert(*transfer == transfers@[iter.index() as int]);
                assert(next == proof::after(*transfer, state));
            }
            if area == Area::Everywhere || bodies[next.body].owner != Owner::Local {
                #[cfg(verus_only)]
                proof! { assert(proof::moves(bodies@, area, state, next)); }
                #[cfg_attr(verus_only, verus_spec(with Ghost(bodies@), Ghost(starts@), Ghost(area)))]
                arrive(&mut is_seen, &mut arrivals, next, Some(position));
                #[cfg(verus_only)]
                proof! { proof::lemma_still_complete(bodies@, area, before, arrivals@, position as int); }
            }
        }
        #[cfg(verus_only)]
        proof! { proof::lemma_position_complete(bodies@, area, arrivals@, position as int); }
        position += 1;
    }

    arrivals
}

/// Lists the functions from a start to one arrival
#[cfg_attr(verus_only, verus_spec(way =>
    with Ghost(bodies): Ghost<Seq<Body>>, Ghost(starts): Ghost<Seq<State>>, Ghost(area): Ghost<Area>
    requires
        end < arrivals@.len(),
        proof::is_search(bodies, starts, area, arrivals@),
    ensures proof::leads(bodies, starts, area, way@, arrivals@[end as int].state),))]
fn way(arrivals: &[Arrival], end: usize) -> Vec<usize> {
    let mut backwards = vec![arrivals[end].state.body];
    let mut position = end;
    #[cfg(verus_only)]
    proof_decl! {
        let ghost mut trail = seq![arrivals@[end as int].state];
        proof::lemma_arrival(bodies, starts, area, arrivals@, end as int);
    }
    #[cfg_attr(verus_only, verus_spec(
        invariant
            position < arrivals@.len(),
            proof::is_search(bodies, starts, area, arrivals@),
            proof::is_trail(bodies, area, trail, backwards@),
            trail[0] == arrivals@[end as int].state,
            trail.last() == arrivals@[position as int].state,
            proof::is_arrival(bodies, starts, area, arrivals@, arrivals@[position as int], position as int),
        ensures starts.contains(trail.last()),
        decreases position,
    ))]
    while let Some(caller) = arrivals[position].from {
        #[cfg(verus_only)]
        proof! {
            assert(proof::moves(bodies, area, arrivals@[caller as int].state, arrivals@[position as int].state));
            trail = trail.push(arrivals@[caller as int].state);
            proof::lemma_arrival(bodies, starts, area, arrivals@, caller as int);
        }
        backwards.push(arrivals[caller].state.body);
        position = caller;
    }
    backwards.reverse();
    #[cfg(verus_only)]
    proof! { proof::lemma_trail_leads(bodies, starts, area, trail, backwards@); }

    backwards
}

/// Way from a call out of the checked crate to the nearest loss behind it
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
struct Route {
    bodies: Vec<usize>,
    loss: usize,
}

/// Finds the nearest loss that a state outside the checked crate leads to
#[cfg_attr(verus_only, verus_spec(route =>
    requires
        proof::is_closed(bodies@),
        start.body < bodies@.len(),
        bodies@[start.body as int].owner != Owner::Local,
    ensures proof::is_nearest(bodies@, start, certainty, route),))]
fn route(bodies: &[Body], start: State, certainty: Certainty) -> Option<Route> {
    let starts = [start];
    #[cfg(verus_only)]
    proof! { assert(starts@[0] == start); }
    let arrivals = search(bodies, &starts, Area::Outside);
    let mut position = 0;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            starts@ =~= seq![start],
            position <= arrivals@.len(),
            proof::is_search(bodies@, starts@, Area::Outside, arrivals@),
            forall|i: int| 0 <= i < position ==>
                !proof::loses_here(bodies@, (#[trigger] arrivals@[i]).state, certainty),
        decreases arrivals@.len() - position,
    ))]
    while position < arrivals.len() {
        #[cfg(verus_only)]
        proof! { proof::lemma_arrival(bodies@, starts@, Area::Outside, arrivals@, position as int); }
        let state = arrivals[position].state;
        let loss = match state.moment {
            Moment::Normal => first_loss(&bodies[state.body].losses, certainty),
            Moment::Unwinding => None,
        };
        if let Some(loss) = loss {
            #[cfg_attr(verus_only, verus_spec(with Ghost(bodies@), Ghost(starts@), Ghost(Area::Outside)))]
            let way = way(&arrivals, position);
            let route = Route { bodies: way, loss };
            #[cfg(verus_only)]
            proof! { proof::lemma_route_found(bodies@, start, certainty, starts@, state, route); }
            return Some(route);
        }
        position += 1;
    }
    #[cfg(verus_only)]
    proof! { proof::lemma_no_route(bodies@, start, certainty, arrivals@); }

    None
}

#[cfg_attr(verus_only, verus_spec(found => ensures match found {
    Some(loss) => loss < losses@.len() && losses@[loss as int].reason.kind() == certainty,
    None => forall|i: int| 0 <= i < losses@.len() ==> (#[trigger] losses@[i]).reason.kind() != certainty,
}))]
fn first_loss(losses: &[Loss], certainty: Certainty) -> Option<usize> {
    let mut position = 0;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            position <= losses@.len(),
            forall|i: int| 0 <= i < position ==> (#[trigger] losses@[i]).reason.kind() != certainty,
        decreases losses@.len() - position,
    ))]
    while position < losses.len() {
        if losses[position].reason.certainty() == certainty {
            return Some(position);
        }
        position += 1;
    }

    None
}

/// Nearest losses behind one state, where neither kind hides the other
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
struct Routes {
    known: Option<Route>,
    unknown: Option<Route>,
}

/// Routes of every state that some call out of the crate leads to
#[cfg_attr(verus_only, verus_verify)]
struct Atlas {
    indices: Table<Option<usize>>,
    routes: Vec<Routes>,
}

#[cfg_attr(verus_only, verus_verify)]
impl Atlas {
    /// Returns the position of the routes, and searches once for each state
    #[cfg_attr(verus_only, verus_spec(index =>
        requires
            proof::is_closed(bodies@),
            old(self).is_right(bodies@),
            start.body < bodies@.len(),
            bodies@[start.body as int].owner != Owner::Local,
        ensures
            final(self).is_right(bodies@),
            index < final(self).routes@.len(),
            proof::are_routes(bodies@, start, final(self).routes@[index as int]),))]
    fn index(&mut self, bodies: &[Body], start: State) -> usize {
        #[cfg(verus_only)]
        proof! { proof::lemma_known_route(*self, bodies@, start); }
        if let Some(index) = self.indices.get(start) {
            return index;
        }
        let index = self.routes.len();
        let routes = Routes {
            known: route(bodies, start, Certainty::Known),
            unknown: route(bodies, start, Certainty::Unknown),
        };
        #[cfg(verus_only)]
        proof_decl! { let ghost found = routes; }
        self.routes.push(routes);
        self.indices.set(start, Some(index));
        #[cfg(verus_only)]
        proof! { proof::lemma_route_noted(*old(self), *self, bodies@, start, found); }

        index
    }
}

/// Place in the checked crate where a value can be lost
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
struct Place {
    /// Functions from a root to the one that a finding points into
    chain: Vec<usize>,
    /// The call that leads out of the checked crate, with the way to the loss behind it
    exit: Option<(usize, Vec<usize>)>,
    /// Position of the loss in the last function
    loss: usize,
}

/// Finds every place that can lose a value during normal execution
#[cfg_attr(verus_only, verus_spec(places =>
    requires
        proof::is_closed(bodies@),
        proof::are_local(bodies@, roots@),
    ensures
        forall|i: int| 0 <= i < places@.len() ==> proof::is_place(bodies@, roots@, #[trigger] places@[i]),
        places@.len() == 0 <==> !proof::can_lose(bodies@, roots@),))]
fn places(bodies: &[Body], roots: &[usize]) -> Vec<Place> {
    let mut starts = Vec::<State>::new();
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        proof::iterates(iter.seq(), roots@),
        starts@.len() == iter.index(),
        forall|i: int| 0 <= i < starts@.len() ==>
            #[trigger] starts@[i] == (State { body: roots@[i], moment: Moment::Normal }),
    ))]
    for &body in roots {
        starts.push(State {
            body,
            moment: Moment::Normal,
        });
    }
    let arrivals = search(bodies, &starts, Area::Everywhere);

    let mut places = Vec::<Place>::new();
    let mut atlas = Atlas {
        indices: Table::new(None, bodies.len()),
        routes: Vec::new(),
    };
    #[cfg(verus_only)]
    proof! { proof::lemma_empty_atlas(atlas, bodies@); }
    let mut position = 0;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            proof::is_closed(bodies@),
            proof::are_local(bodies@, roots@),
            proof::are_starts(roots@, starts@),
            position <= arrivals@.len(),
            proof::is_search(bodies@, starts@, Area::Everywhere, arrivals@),
            atlas.is_right(bodies@),
            forall|i: int| 0 <= i < places@.len() ==> proof::is_place(bodies@, roots@, #[trigger] places@[i]),
            forall|i: int| 0 <= i < position && proof::shows_loss(bodies@, (#[trigger] arrivals@[i]).state)
                ==> places@.len() > 0,
        decreases arrivals@.len() - position,
    ))]
    while position < arrivals.len() {
        #[cfg(verus_only)]
        proof! { proof::lemma_arrival(bodies@, starts@, Area::Everywhere, arrivals@, position as int); }
        let state = arrivals[position].state;
        if bodies[state.body].owner == Owner::Local {
            #[cfg_attr(verus_only, verus_spec(with Ghost(bodies@), Ghost(starts@), Ghost(Area::Everywhere)))]
            let chain = way(&arrivals, position);
            #[cfg(verus_only)]
            proof! { proof::lemma_chain(bodies@, roots@, starts@, chain@, state); }
            if state.moment == Moment::Normal {
                add_losses(bodies, roots, state, &chain, &mut places);
            }
            add_exits(bodies, roots, state, &chain, &mut atlas, &mut places);
        }
        position += 1;
    }
    #[cfg(verus_only)]
    proof! {
        proof::lemma_nothing_missing(bodies@, roots@, starts@, arrivals@, places@.len() as int);
        if places@.len() > 0 {
            proof::lemma_place_loses(bodies@, roots@, places@[0]);
        }
    }

    places
}

/// Adds the losses that a function of the crate contains itself
#[cfg_attr(verus_only, verus_spec(
    requires
        state.body < bodies@.len(),
        bodies@[state.body as int].owner == Owner::Local,
        state.moment == Moment::Normal,
        proof::is_chain(bodies@, roots@, chain@, state),
        forall|i: int| 0 <= i < old(places)@.len() ==> proof::is_place(bodies@, roots@, #[trigger] old(places)@[i]),
    ensures
        final(places)@.len() == old(places)@.len() + bodies@[state.body as int].losses@.len(),
        forall|i: int| 0 <= i < final(places)@.len() ==> proof::is_place(bodies@, roots@, #[trigger] final(places)@[i]),))]
#[cfg_attr(
    not(verus_only),
    expect(unused_variables, reason = "the roots only occur in the proof")
)]
fn add_losses(
    bodies: &[Body],
    roots: &[usize],
    state: State,
    chain: &[usize],
    places: &mut Vec<Place>,
) {
    let count = bodies[state.body].losses.len();
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        state.body < bodies@.len(),
        bodies@[state.body as int].owner == Owner::Local,
        state.moment == Moment::Normal,
        proof::is_chain(bodies@, roots@, chain@, state),
        count == bodies@[state.body as int].losses@.len(),
        places@.len() == old(places)@.len() + iter.index(),
        forall|i: int| 0 <= i < places@.len() ==> proof::is_place(bodies@, roots@, #[trigger] places@[i]),
    ))]
    for loss in 0..count {
        let place = Place {
            chain: copy(chain),
            exit: None,
            loss,
        };
        #[cfg(verus_only)]
        proof! { proof::lemma_own_place(bodies@, roots@, chain@, state, place); }
        places.push(place);
    }
}

/// Adds the calls out of the crate that lead to a loss
#[cfg_attr(verus_only, verus_spec(
    requires
        proof::is_closed(bodies@),
        state.body < bodies@.len(),
        bodies@[state.body as int].owner == Owner::Local,
        proof::is_chain(bodies@, roots@, chain@, state),
        old(atlas).is_right(bodies@),
        forall|i: int| 0 <= i < old(places)@.len() ==> proof::is_place(bodies@, roots@, #[trigger] old(places)@[i]),
    ensures
        final(atlas).is_right(bodies@),
        final(places)@.len() >= old(places)@.len(),
        forall|i: int| 0 <= i < final(places)@.len() ==> proof::is_place(bodies@, roots@, #[trigger] final(places)@[i]),
        proof::has_lossy_exit(bodies@, state) ==> final(places)@.len() > 0,
        proof::are_exits_shown(bodies@, state, final(places)@, bodies@[state.body as int].transfers@.len() as int),))]
#[cfg_attr(
    not(verus_only),
    expect(unused_variables, reason = "the roots only occur in the proof")
)]
fn add_exits(
    bodies: &[Body],
    roots: &[usize],
    state: State,
    chain: &[usize],
    atlas: &mut Atlas,
    places: &mut Vec<Place>,
) {
    let transfers = &bodies[state.body].transfers;
    let mut index = 0;
    #[cfg_attr(verus_only, verus_spec(
        invariant
            proof::is_closed(bodies@),
            state.body < bodies@.len(),
            bodies@[state.body as int].owner == Owner::Local,
            transfers@ == bodies@[state.body as int].transfers@,
            index <= transfers@.len(),
            proof::is_chain(bodies@, roots@, chain@, state),
            atlas.is_right(bodies@),
            places@.len() >= old(places)@.len(),
            forall|i: int| 0 <= i < places@.len() ==> proof::is_place(bodies@, roots@, #[trigger] places@[i]),
            forall|k: int| 0 <= k < index && #[trigger] proof::is_lossy_exit(bodies@, state, k)
                ==> places@.len() > 0,
            proof::are_exits_shown(bodies@, state, places@, index as int),
        decreases transfers@.len() - index,
    ))]
    while index < transfers.len() {
        #[cfg(verus_only)]
        proof_decl! { let ghost before = places@; }
        let transfer = &transfers[index];
        if bodies[transfer.callee.0].owner != Owner::Local {
            let start = State {
                body: transfer.callee.0,
                moment: transfer.passage.enter(state.moment),
            };
            let at = atlas.index(bodies, start);
            let routes = &atlas.routes[at];
            #[cfg(verus_only)]
            proof! { proof::lemma_exit(bodies@, state, index as int, *routes); }
            if let Some(route) = &routes.known {
                let place = exit(chain, index, route);
                #[cfg(verus_only)]
                proof! { proof::lemma_exit_place(bodies@, roots@, chain@, state, Certainty::Known, *route, place); }
                places.push(place);
                #[cfg(verus_only)]
                proof! { assert(proof::is_exit_place(bodies@, places@[before.len() as int], index as int, Certainty::Known)); }
            }
            if let Some(route) = &routes.unknown {
                let place = exit(chain, index, route);
                #[cfg(verus_only)]
                proof! { proof::lemma_exit_place(bodies@, roots@, chain@, state, Certainty::Unknown, *route, place); }
                places.push(place);
                #[cfg(verus_only)]
                proof! { assert(proof::is_exit_place(bodies@, places@.last(), index as int, Certainty::Unknown)); }
            }
            #[cfg(verus_only)]
            proof! {
                assert(routes.known is Some ==> proof::is_exit_place(bodies@, places@[before.len() as int], index as int, Certainty::Known));
                proof::lemma_exit_shown(bodies@, state, index as int, before, places@);
            }
        }
        index += 1;
    }
}

#[cfg_attr(verus_only, verus_spec(place => ensures
    place.chain@ == chain@,
    place.exit matches Some((at, way)) && at == transfer && way@ == route.bodies@,
    place.loss == route.loss,))]
fn exit(chain: &[usize], transfer: usize, route: &Route) -> Place {
    Place {
        chain: copy(chain),
        exit: Some((transfer, copy(&route.bodies))),
        loss: route.loss,
    }
}

#[cfg_attr(verus_only, verus_spec(copy => ensures copy@ == way@,))]
fn copy(way: &[usize]) -> Vec<usize> {
    let mut copy = Vec::with_capacity(way.len());
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        proof::iterates(iter.seq(), way@),
        copy@ =~= way@.take(iter.index() as int),
    ))]
    for &body in way {
        copy.push(body);
    }

    copy
}

/// Findings that point at the same place, for one kind of loss
#[cfg_attr(verus_only, verus_verify)]
struct Known {
    /// Position of the finding for each place
    by_place: BTreeMap<usize, usize>,
}

#[cfg_attr(verus_only, verus_verify)]
impl Custody {
    /// Lists the places where the checked crate can lose a value during normal execution
    ///
    /// The list is empty exactly when no way from a function of the crate leads to a loss. A place
    /// that several uses of a generic function share is listed once for each kind of loss, with a
    /// shortest way. Each type has its own graph so one loss cannot hide a loss of another type
    #[cfg_attr(verus_only, verus_spec(findings =>
        requires self.is_whole(),
        ensures
            findings@.len() == 0 <==> !proof::can_lose(self.all_bodies(), self.all_roots()),
            forall|i: int| 0 <= i < findings@.len() ==> (#[trigger] findings@[i]).subject == subject,))]
    pub fn findings(&self, subject: Followed) -> Vec<LostValue> {
        let places = places(&self.bodies, &self.roots);
        let mut findings = Vec::<LostValue>::new();
        let mut known = Known {
            by_place: BTreeMap::new(),
        };
        let mut unknown = Known {
            by_place: BTreeMap::new(),
        };
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            self.is_whole(),
            proof::iterates(iter.seq(), places@),
            forall|i: int| 0 <= i < places@.len() ==> proof::is_place(self.bodies@, self.roots@, #[trigger] places@[i]),
            known.points_into(findings@.len() as int),
            unknown.points_into(findings@.len() as int),
            findings@.len() == 0 <==> iter.index() == 0,
            forall|i: int| 0 <= i < findings@.len() ==> (#[trigger] findings@[i]).subject == subject,
        ))]
        for place in &places {
            #[cfg(verus_only)]
            proof! { assert(*place == places@[iter.index() as int]); }
            let (id, finding) = self.explain(place, subject);
            let earlier = match finding.reason.certainty() {
                Certainty::Known => &mut known,
                Certainty::Unknown => &mut unknown,
            };
            earlier.add(id, finding, &mut findings);
        }

        findings
    }

    #[cfg_attr(verus_only, verus_spec(result => requires
        self.is_whole(),
        proof::is_place(self.bodies@, self.roots@, *place),
        ensures result.1.subject == subject,))]
    fn explain(&self, place: &Place, subject: Followed) -> (Option<PlaceId>, LostValue) {
        #[cfg(verus_only)]
        proof! { proof::lemma_place_inside(self.bodies@, self.roots@, *place); }
        let last = place.chain.len() - 1;
        let function = &self.bodies[place.chain[last]];
        let (loss, site, origin, steps) = match &place.exit {
            None => {
                let loss = &function.losses[place.loss];
                (loss, &loss.site, &loss.origin, Vec::new())
            }
            Some((transfer, way)) => {
                let transfer = &function.transfers[*transfer];
                let end = &self.bodies[way[way.len() - 1]];
                let steps = names(&self.bodies, way, way.len());
                (
                    &end.losses[place.loss],
                    &transfer.site,
                    &transfer.origin,
                    steps,
                )
            }
        };

        let finding = LostValue {
            subject,
            reason: loss.reason,
            function: function.label.clone(),
            site: super::location(site.as_ref()),
            operation: loss.operation.clone(),
            origin: origin.clone(),
            callers: names(&self.bodies, &place.chain, last),
            steps,
        };
        let id = place_id(site.as_ref());

        (id, finding)
    }
}

#[cfg_attr(verus_only, verus_verify)]
impl Known {
    /// Adds a finding, or keeps the one with the shorter way when the place has one already
    #[cfg_attr(verus_only, verus_spec(
        requires
            old(self).points_into(old(findings)@.len() as int),
            forall|i: int| 0 <= i < old(findings)@.len() ==> (#[trigger] old(findings)@[i]).subject == finding.subject,
        ensures
            forall|i: int| 0 <= i < final(findings)@.len() ==> (#[trigger] final(findings)@[i]).subject == finding.subject,
            final(self).points_into(final(findings)@.len() as int),
            final(findings)@.len() >= old(findings)@.len(),
            final(findings)@.len() > 0,))]
    fn add(&mut self, id: Option<PlaceId>, finding: LostValue, findings: &mut Vec<LostValue>) {
        if let Some(id) = id {
            if let Some(&index) = self.by_place.get(&id.0) {
                if length(&finding) < length(&findings[index]) {
                    findings[index] = finding;
                }
                return;
            }
            self.by_place.insert(id.0, findings.len());
        }
        findings.push(finding);
    }
}

#[cfg_attr(verus_only, verus_verify)]
fn length(finding: &LostValue) -> usize {
    finding.callers.len().saturating_add(finding.steps.len())
}

#[cfg_attr(verus_only, verus_verify)]
fn place_id(site: Option<&Site>) -> Option<PlaceId> {
    Some(site?.id)
}

/// Names the first functions of a way
#[cfg_attr(verus_only, verus_spec(names =>
    requires
        end <= way@.len(),
        forall|i: int| 0 <= i < way@.len() ==> #[trigger] way@[i] < bodies@.len(),
    ensures names@.len() == end,))]
fn names(bodies: &[Body], way: &[usize], end: usize) -> Vec<String> {
    let mut names = Vec::new();
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        end <= way@.len(),
        forall|i: int| 0 <= i < way@.len() ==> #[trigger] way@[i] < bodies@.len(),
        names@.len() == iter.index(),
    ))]
    for position in 0..end {
        names.push(bodies[way[position]].label.clone());
    }

    names
}
