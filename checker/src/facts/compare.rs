//! Compare like builds and share one explanation across the bodies it affects
//!
//! Paths and type arguments identify bodies across runs. Moving a line alone changes no fact.
//! The report has no control flow or call multiplicities. A change in a count alone can
//! therefore have no more precise explanation than the body whose count changed.
//! Within the run that lost a bound, follow the count witness to its location and reason.
//! A helper can already have carried that witness before the caller lost its bound.
//! If the operation belongs to a function without a matching entry, or is itself a call that
//! the checker cannot follow, the place is at the call and names that function.
//! The operation can already have existed and now hide work. A position in a file named
//! by a local definition or place is local. Only generated code without a position and
//! positions outside those files (such as hidden dependency code) use the reason alone.
//! There, or when several operations share one displayed site, the first match can be
//! ambiguous.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroU32,
};

use super::{
    BodyFacts, BodyKey, FactsBuild, FactsReport, GapReason, Place, PlaceFact, stored::claims,
};
use crate::{
    graph::UnknownReason,
    quantities::Count,
    report::{Assumption, CheckScope},
};

/// Part of the build that must match before comparison
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum BuildField {
    /// Selected Cargo package
    Package,
    /// Kind and name of the target
    Target,
    /// Compiler revision
    Compiler,
    /// Host triple
    Host,
    /// Enabled features
    Features,
    /// Cargo profile
    Profile,
    /// Operation classification rules
    Rules,
}

/// The baseline needs a fresh judgment under the new build
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("judge again under the same build (changed fields: {0:?})")]
pub struct JudgeAgain(BTreeSet<BuildField>);

impl JudgeAgain {
    /// All mismatches in build order
    pub fn fields(&self) -> &BTreeSet<BuildField> {
        &self.0
    }
}

pub(super) fn same_build(a: &FactsBuild, b: &FactsBuild) -> Result<(), JudgeAgain> {
    let mut fields = BTreeSet::new();
    for (field, differs) in [
        (BuildField::Package, a.package != b.package),
        (BuildField::Target, a.target != b.target),
        (BuildField::Compiler, a.compiler_commit != b.compiler_commit),
        (BuildField::Host, a.host != b.host),
        (BuildField::Features, a.features != b.features),
        (BuildField::Profile, a.profile != b.profile),
        (BuildField::Rules, a.rules_version != b.rules_version),
    ] {
        if differs {
            fields.insert(field);
        }
    }
    if fields.is_empty() {
        Ok(())
    } else {
        Err(JudgeAgain(fields))
    }
}

/// Count without its diagnostic path
///
/// A representable number is below every other result. Overflow still has a
/// finite bound, so it is below repetition. Unknown is incomparable with both.
/// Equal unknowns say only that neither run supplied a bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    /// Inclusive maximum
    Finite(u64),
    /// A loop or recursion can repeat the operation
    Repeated,
    /// The bound exceeds the counter
    Overflow,
    /// Incomplete analysis
    Unknown,
}

impl From<&Count> for Bound {
    fn from(count: &Count) -> Self {
        match count {
            Count::Finite { maximum } => Self::Finite(*maximum),
            Count::Repeated { .. } => Self::Repeated,
            Count::Overflow {} => Self::Overflow,
            Count::Unknown { .. } => Self::Unknown,
        }
    }
}

impl PartialOrd for Bound {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Finite(a), Self::Finite(b)) => a.partial_cmp(b),
            (Self::Finite(_), _) => Some(Ordering::Less),
            (_, Self::Finite(_)) => Some(Ordering::Greater),
            (Self::Overflow, Self::Repeated) => Some(Ordering::Less),
            (Self::Repeated, Self::Overflow) => Some(Ordering::Greater),
            _ if self == other => Some(Ordering::Equal),
            _ => None,
        }
    }
}

/// Work counted on every prefix of execution
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Metric {
    /// Requests for heap storage
    Allocations,
    /// Logical buffer copies
    Copies,
}

impl Metric {
    fn count(self, body: &BodyFacts) -> &Count {
        match self {
            Self::Allocations => &body.counts.allocations,
            Self::Copies => &body.counts.copies,
        }
    }

    pub(super) fn bound(self, body: &BodyFacts) -> Bound {
        self.count(body).into()
    }

    fn place(self) -> PlaceFact {
        match self {
            Self::Allocations => PlaceFact::Allocation {},
            Self::Copies => PlaceFact::Copy {},
        }
    }
}

/// Change between two reports in which neither gave this body facts
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GapChange {
    /// New gap
    Added(GapReason),
    /// No longer present
    Removed(GapReason),
    /// Different reason, in baseline and current order
    Reason(GapReason, GapReason),
}

/// Difference for a single body
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change<'a> {
    /// Newly analyzed body
    New,
    /// No longer present
    Gone,
    /// Still present without a judgment
    Gap(GapReason),
    /// Previously without a judgment, now analyzed
    Resolved(GapReason),
    /// A gap appeared, disappeared or changed reason
    GapChanged(GapChange),
    /// Newly reachable fact
    Added(PlaceFact),
    /// Previously reachable fact
    Lost(PlaceFact),
    /// Changed limit, in baseline and current order
    Bound(Metric, Bound, Bound),
    /// Changed work left to a generic caller, in baseline and current order
    Scope(&'a CheckScope, &'a CheckScope),
}

/// Report containing the changed operation, call or assumption
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    /// A removal
    Before,
    /// An addition
    After,
}

/// First visible change or count witness on a shortest affected path
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause<'a> {
    /// Body appeared, disappeared, became a gap or changed its caller boundary
    Body(&'a BodyKey),
    /// An unrepresentable path has no affected key, so both states are recorded here
    UnkeyedGap(&'a str, GapChange),
    /// Operation by its index in the body's own places, including a previously
    /// present operation that now prevents establishing a count
    Place(Side, &'a BodyKey, usize),
    /// Call from one body to another
    Edge(Side, &'a BodyKey, &'a BodyKey),
    /// No visible place or edge explains the count. Follow unchanged calls with
    /// the same change direction and kind of evidence to their terminal bodies.
    /// Use the smallest terminal key, including across and within recursive groups.
    CountOnly(&'a BodyKey, Metric),
}

/// Each cause once, with the changes to every affected body
pub type Differences<'a> = BTreeMap<Cause<'a>, BTreeMap<&'a BodyKey, Vec<Change<'a>>>>;

/// All changes between comparable reports
#[derive(Debug, PartialEq, Eq)]
pub struct Comparison<'a> {
    /// Assumptions removed from or added to the target, without attribution to bodies
    pub assumptions: BTreeMap<Assumption, Side>,
    /// Changes to bodies and gaps, grouped by cause
    pub changes: Differences<'a>,
}

impl BodyKey {
    /// Whether this is the function as written, excluding closures and instances
    pub fn is_definition(&self) -> bool {
        self.arguments.is_empty() && self.closures.is_empty()
    }
}

type Index<'a> = BTreeMap<&'a BodyKey, usize>;

fn index(report: &FactsReport) -> Index<'_> {
    report
        .bodies()
        .iter()
        .enumerate()
        .map(|(i, body)| (&body.key, i))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Identity<'a> {
    Key(&'a BodyKey),
    Name(&'a str),
}

fn gaps(report: &FactsReport) -> BTreeMap<Identity<'_>, GapReason> {
    report
        .gaps()
        .iter()
        .map(|gap| {
            (
                gap.key
                    .as_ref()
                    .map_or(Identity::Name(&gap.name), Identity::Key),
                gap.reason,
            )
        })
        .collect()
}

/// Group changes by their nearest visible cause, ignoring moved lines and run identifiers
///
/// # Errors
///
/// Returns every field that makes the builds incomparable
pub fn compare<'a>(
    before: &'a FactsReport,
    after: &'a FactsReport,
) -> Result<Comparison<'a>, JudgeAgain> {
    same_build(before.build(), after.build())?;
    let old = index(before);
    let new = index(after);
    let mut result = Differences::new();
    let old_gaps = gaps(before);
    let new_gaps = gaps(after);
    for body in before.bodies() {
        let key = &body.key;
        let change = if let Some(&i) = new.get(key) {
            let current = &after.bodies()[i];
            if body.scope == current.scope {
                continue;
            }
            Change::Scope(&body.scope, &current.scope)
        } else if let Some(&reason) = new_gaps.get(&Identity::Key(key)) {
            Change::Gap(reason)
        } else {
            Change::Gone
        };
        result
            .entry(Cause::Body(key))
            .or_default()
            .insert(key, vec![change]);
    }
    for key in new.keys().filter(|key| !old.contains_key(*key)) {
        let change = old_gaps
            .get(&Identity::Key(key))
            .copied()
            .map_or(Change::New, Change::Resolved);
        result
            .entry(Cause::Body(key))
            .or_default()
            .insert(key, vec![change]);
    }
    for &id in old_gaps.keys().chain(new_gaps.keys()) {
        let a = old_gaps.get(&id).copied();
        let b = new_gaps.get(&id).copied();
        let change = match (a, b) {
            (None, Some(b)) => GapChange::Added(b),
            (Some(a), None) => GapChange::Removed(a),
            (Some(a), Some(b)) if a != b => GapChange::Reason(a, b),
            _ => continue,
        };
        match id {
            Identity::Key(key) if old.contains_key(key) || new.contains_key(key) => {}
            Identity::Key(key) => {
                result
                    .entry(Cause::Body(key))
                    .or_default()
                    .insert(key, vec![Change::GapChanged(change)]);
            }
            Identity::Name(name) => {
                result.entry(Cause::UnkeyedGap(name, change)).or_default();
            }
        }
    }
    trace(Side::After, after, before, &old, &mut result);
    trace(Side::Before, before, after, &new, &mut result);
    let mut assumptions = BTreeMap::new();
    for (side, here, there) in [(Side::Before, before, after), (Side::After, after, before)] {
        for &assumption in here.assumptions().difference(there.assumptions()) {
            assumptions.insert(assumption, side);
        }
    }
    Ok(Comparison {
        assumptions,
        changes: result,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Trace<'a> {
    Fact(PlaceFact),
    Count(Metric),
    Unknown(Metric, Witness<'a>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Witness<'a> {
    Local(UnknownReason, &'a str, NonZeroU32, NonZeroU32),
    Hidden(UnknownReason),
}

impl<'a> Trace<'a> {
    fn count(metric: Metric, body: &'a BodyFacts, files: &BTreeSet<&str>) -> Self {
        let Count::Unknown { reason, at } = metric.count(body) else {
            return Self::Count(metric);
        };
        let witness = match &at.site {
            Some(site) if files.contains(site.file.as_str()) => {
                Witness::Local(*reason, &site.file, site.line, site.column)
            }
            _ => Witness::Hidden(*reason),
        };
        Self::Unknown(metric, witness)
    }

    fn relevant(self, body: &'a BodyFacts, files: &BTreeSet<&str>) -> bool {
        match self {
            Self::Fact(fact) => claims(&body.inferred).contains(&fact),
            Self::Count(metric) => metric.bound(body) != Bound::Finite(0),
            Self::Unknown(metric, _) => self == Self::count(metric, body, files),
        }
    }

    fn matches(self, place: &Place) -> bool {
        match self {
            Self::Fact(expected) => place.fact == expected,
            Self::Count(metric) => place.fact == metric.place(),
            Self::Unknown(_, witness) => {
                let PlaceFact::Unknown { unknown } = place.fact else {
                    return false;
                };
                match witness {
                    Witness::Hidden(reason) => unknown.reason == reason,
                    Witness::Local(reason, file, line, column) => {
                        unknown.reason == reason
                            && place.source.as_ref().is_some_and(|site| {
                                (site.file.as_str(), site.line, site.column) == (file, line, column)
                            })
                    }
                }
            }
        }
    }
}

fn first_place(trace: Trace<'_>, body: &BodyFacts, other: &BodyFacts) -> Option<usize> {
    // the witness identifies the operation even if it moved, was already present,
    // or precedes another occurrence with exactly the same static facts
    if let Trace::Unknown(metric, Witness::Local(expected, ..)) = trace {
        let exact = body.places.iter().position(|p| trace.matches(p));
        let Count::Unknown { at, .. } = metric.count(body) else {
            return exact;
        };
        // a callee without a matching entry reports its operations at the call
        return exact.or_else(|| {
            body.places.iter().position(|p| {
                (p.through.last() == Some(&at.function) || p.operation == at.function)
                    && matches!(p.fact, PlaceFact::Unknown { unknown } if unknown.reason == expected)
            })
        });
    }

    // without a local witness, pair identical operations in source order
    fn identity(p: &Place) -> (PlaceFact, &str, &Option<crate::policy::RuleId>, &[String]) {
        (p.fact, &p.operation, &p.rule, &p.through)
    }
    let mut remaining = BTreeMap::new();
    for p in other.places.iter().filter(|p| trace.matches(p)) {
        *remaining.entry(identity(p)).or_insert(0_usize) += 1;
    }
    for (index, p) in body
        .places
        .iter()
        .enumerate()
        .filter(|(_, p)| trace.matches(p))
    {
        if let Some(n) = remaining.get_mut(&identity(p))
            && *n > 0
        {
            *n -= 1;
            continue;
        }
        return Some(index);
    }
    None
}

// a shared witness can pass through functions with no change of their own
enum Role<'a> {
    Changed(Change<'a>),
    CarriesWitness,
}

// work in the report where a fact exists or a bound got worse. The two sides
// can number the same bodies differently, so only match them by key
fn trace<'a>(
    side: Side,
    report: &'a FactsReport,
    other: &'a FactsReport,
    peers: &Index<'_>,
    result: &mut Differences<'a>,
) {
    let bodies = report.bodies();
    let files: BTreeSet<_> = bodies
        .iter()
        .flat_map(|body| {
            body.source
                .iter()
                .chain(body.places.iter().filter_map(|p| p.source.as_ref()))
        })
        .chain(report.gaps().iter().filter_map(|gap| gap.source.as_ref()))
        .map(|site| site.file.as_str())
        .collect();
    let mut routes = BTreeMap::<Trace, BTreeMap<usize, Role>>::new();
    for (i, body) in bodies.iter().enumerate() {
        let Some(&j) = peers.get(&body.key) else {
            continue;
        };
        let peer = &other.bodies()[j];
        for &fact in claims(&body.inferred).difference(&claims(&peer.inferred)) {
            let change = match side {
                Side::After => Change::Added(fact),
                Side::Before => Change::Lost(fact),
            };
            routes
                .entry(Trace::Fact(fact))
                .or_default()
                .insert(i, Role::Changed(change));
        }
        for metric in [Metric::Allocations, Metric::Copies] {
            let (here, there) = (metric.bound(body), metric.bound(peer));
            let trace = Trace::count(metric, body, &files);
            let role = if here > there || (here == Bound::Unknown && there != Bound::Unknown) {
                let (old, new) = match side {
                    Side::After => (there, here),
                    Side::Before => (here, there),
                };
                Role::Changed(Change::Bound(metric, old, new))
            } else if matches!(trace, Trace::Unknown(_, Witness::Local(..))) {
                Role::CarriesWitness
            } else {
                continue;
            };
            routes.entry(trace).or_default().insert(i, role);
        }
    }
    // a different witness per body must not require clearing a whole graph per site
    let mut callers = vec![Vec::new(); bodies.len()];
    let mut found = vec![None; bodies.len()];
    let mut pending = VecDeque::new();
    let mut visiting = vec![false; bodies.len()];
    for (what, route) in routes {
        if !route.values().any(|role| matches!(role, Role::Changed(_))) {
            continue;
        }
        for &i in route.keys() {
            let body = &bodies[i];
            let peer = &other.bodies()[peers[&body.key]];
            if let Some(place) = first_place(what, body, peer) {
                found[i] = Some(Cause::Place(side, &body.key, place));
            } else {
                for &next in &body.runs {
                    let callee = &bodies[next];
                    if peers
                        .get(&callee.key)
                        .is_some_and(|j| peer.runs.contains(j))
                    {
                        if route.contains_key(&next) {
                            callers[next].push(i);
                        }
                    } else if what.relevant(callee, &files) {
                        found[i] = Some(Cause::Edge(side, &body.key, &callee.key));
                        break;
                    }
                }
            }
            if found[i].is_some() {
                pending.push_back(i);
            }
        }
        // one reverse breadth-first walk for all callers, even through recursion
        while let Some(i) = pending.pop_front() {
            for &caller in &callers[i] {
                if found[caller].is_none() {
                    found[caller] = found[i];
                    pending.push_back(caller);
                }
            }
        }
        if let Trace::Count(metric) | Trace::Unknown(metric, _) = what {
            share_counts(
                metric,
                bodies,
                route.keys().copied(),
                &callers,
                &mut found,
                &mut visiting,
            );
        }
        for (i, role) in route {
            callers[i].clear();
            let cause = found[i]
                .take()
                .expect("changed claims have evidence and counts have a cause");
            let Role::Changed(change) = role else {
                continue;
            };
            let key = &bodies[i].key;
            result
                .entry(cause)
                .or_default()
                .entry(key)
                .or_default()
                .push(change);
        }
    }
}

// Kosaraju's first pass on the reverse edges puts callees before callers
// in reverse finish order. Use an explicit stack for long chains of helpers
fn share_counts<'a>(
    metric: Metric,
    bodies: &'a [BodyFacts],
    affected: impl Iterator<Item = usize>,
    callers: &[Vec<usize>],
    found: &mut [Option<Cause<'a>>],
    pending: &mut [bool],
) {
    let mut order = Vec::new();
    let mut stack = Vec::new();
    for start in affected {
        if found[start].is_some() || pending[start] {
            continue;
        }
        pending[start] = true;
        stack.push((start, callers[start].iter()));
        while let Some((i, incoming)) = stack.last_mut() {
            if let Some(&caller) = incoming.next() {
                if found[caller].is_none() && !pending[caller] {
                    pending[caller] = true;
                    stack.push((caller, callers[caller].iter()));
                }
            } else {
                order.push(*i);
                stack.pop();
            }
        }
    }

    // each pass through the loop assigns one strongly connected component.
    // A new edge to another affected body would already be a visible cause
    let mut group = Vec::new();
    for start in order.into_iter().rev() {
        if !pending[start] {
            continue;
        }
        pending[start] = false;
        group.push(start);
        let mut exits = None;
        let mut first = &bodies[start].key;
        let mut cursor = 0;
        while cursor < group.len() {
            let body = &bodies[group[cursor]];
            first = first.min(&body.key);
            for &callee in &body.runs {
                if pending[callee] {
                    pending[callee] = false;
                    group.push(callee);
                } else if let Some(Cause::CountOnly(key, _)) = found[callee] {
                    exits = Some(exits.map_or(key, |previous: &BodyKey| previous.min(key)));
                }
            }
            cursor += 1;
        }
        let cause = Cause::CountOnly(exits.unwrap_or(first), metric);
        for i in group.drain(..) {
            found[i] = Some(cause);
        }
    }
}
