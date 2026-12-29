//! Project the walk onto local definitions, without resolving any calls here

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use bloodlust_checker::{
    facts::{
        BodyFacts, BodyKey, Closure, FactsBuild, FactsError, FactsReport, Gap, GapReason, Place,
        PlaceFact,
        suggest::{Judgments, matches_filter, proposals},
    },
    graph::{self, Fact, Graph, NodeId, Root, Site, Source, SourceLocation, UnknownReason},
    policy::{AllocationPolicy, RootPath},
    quantities::Count,
    report::{Assumption, BuildIdentity, CheckScope, DriverReport, RULES_VERSION},
};
use rustc_hir::{
    CoroutineKind, CoroutineSource,
    def::DefKind,
    def_id::{DefId, LocalDefId},
};
use rustc_middle::ty::{ExistentialPredicate, InstanceKind, Ty, TyCtxt, TyKind, TypeVisitableExt};

use super::super::{Callers, DriverError, extract::Solved, graph_size, marker};
use super::{Context, Invocation, Walker, printed};

struct Definition {
    path: RootPath,
    closures: Vec<Closure>,
    source: Option<SourceLocation>,
}

impl Definition {
    fn key(&self, arguments: Vec<String>) -> BodyKey {
        BodyKey {
            path: self.path.clone(),
            closures: self.closures.clone(),
            arguments,
        }
    }
}

struct Entry {
    id: NodeId,
    source: Option<SourceLocation>,
    other_inputs: Vec<NodeId>,
    callers: BTreeSet<RootPath>,
}

impl Entry {
    fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::once(self.id).chain(self.other_inputs.iter().copied())
    }
}

// only one invocation runs at a time. Keep a missing bound and its witness
fn include(bound: &mut Count, alternative: Count) {
    fn rank(count: &Count) -> (u8, u64) {
        match count {
            Count::Finite { maximum } => (0, *maximum),
            Count::Overflow {} => (1, 0),
            Count::Repeated { .. } => (2, 0),
            Count::Unknown { .. } => (3, 0),
        }
    }
    if rank(&alternative) > rank(bound) {
        *bound = alternative;
    }
}

#[derive(Default)]
struct Inventory {
    names: HashSet<BodyKey>,
    definitions: HashMap<LocalDefId, Definition>,
    entries: BTreeMap<BodyKey, Entry>,
    gaps: Vec<Gap>,
}

impl Inventory {
    // reserve even an unreached closure before grouping calls by key
    fn claim(&mut self, key: &BodyKey) -> Result<(), FactsError> {
        if self.names.insert(key.clone()) {
            Ok(())
        } else {
            Err(FactsError::Order(key.path.clone()))
        }
    }
}

pub(in crate::driver) struct Collected<'tcx> {
    tcx: TyCtxt<'tcx>,
    build: BuildIdentity,
    pub(in crate::driver) report: FactsReport,
    graph: Graph,
    solved: Solved,
    callers: Callers,
    definitions: BTreeMap<RootPath, (LocalDefId, NodeId)>,
}

impl Collected<'_> {
    pub(in crate::driver) fn judge(
        self,
        filters: &BTreeSet<RootPath>,
    ) -> Result<(FactsReport, Judgments), DriverError> {
        let tcx = self.tcx;
        let declared: BTreeSet<_> = marker::discover(tcx)?
            .into_iter()
            .map(|item| item.path)
            .collect();
        let generated: BTreeSet<_> = self
            .definitions
            .iter()
            .filter(|(path, (id, _))| {
                !declared.contains(*path) && tcx.def_span(*id).from_expansion()
            })
            .map(|(path, _)| path.clone())
            .collect();
        let selected = |path: &RootPath| {
            !declared.contains(path)
                && !generated.contains(path)
                && (filters.is_empty() || filters.iter().any(|filter| matches_filter(path, filter)))
        };
        let mut unsupported = BTreeMap::new();
        let mut roots = Vec::new();
        for proposal in proposals(&self.report, selected).flatten() {
            let path = proposal.path().clone();
            let (id, entry) = self.definitions[&path];
            let contract = proposal.contract().clone();
            if let marker::RootForm::Unsupported(reason) =
                marker::root_form(tcx, id, contract.allocation)
            {
                unsupported.insert(path, reason.to_owned());
                continue;
            }
            roots.push(Root {
                path,
                entry,
                contract,
            });
        }
        let graph = self.graph.with_roots(roots)?;
        let checked = DriverReport::new(
            self.build,
            self.solved.reports(&graph, &self.callers)?,
            self.report.assumptions().clone(),
            graph_size(&graph),
            None,
        )?;
        Ok((
            self.report,
            Judgments {
                declared,
                generated,
                unsupported,
                checked,
            },
        ))
    }
}

impl<'tcx> Walker<'tcx> {
    pub(in crate::driver) fn facts(
        mut self,
        build: BuildIdentity,
    ) -> Result<Collected<'tcx>, DriverError> {
        self.assumptions
            .extend([Assumption::UnseenWaits, Assumption::UnlistedVariation]);
        let mut inventory = Inventory::default();
        for id in self.tcx.hir_body_owners() {
            if matches!(
                self.tcx.def_kind(id),
                DefKind::Fn | DefKind::AssocFn | DefKind::Closure
            ) {
                self.register(&mut inventory, id)?;
            }
        }
        self.expand_all()?;
        self.instances(&mut inventory);
        let helpers: HashMap<_, _> = self
            .nodes
            .iter()
            .filter_map(|(call, &helper)| Some((self.ordinary(call)?, helper)))
            .collect();
        let tcx = self.tcx;
        let analysis = self.finish()?;
        let graph = &analysis.graph;
        let summaries = graph::summaries(graph);
        let Inventory {
            mut entries,
            mut gaps,
            definitions,
            ..
        } = inventory;

        // a cut can hide a path to any callback, including one passed across modules
        if gaps.iter().any(|g| g.reason == GapReason::ExpansionCap)
            || summaries.iter().any(|s| {
                s.unknowns
                    .iter()
                    .any(|u| u.reason == UnknownReason::ExpansionCap)
            })
        {
            for gap in &mut gaps {
                if gap.reason == GapReason::NotFollowed {
                    gap.reason = GapReason::ExpansionCap;
                }
            }
        }
        entries.retain(|key, entry| {
            if entry.nodes().any(|id| {
                graph.nodes()[id.index()].sources().iter().any(|source| {
                    matches!(source.fact, Fact::Unknown(u) if u.reason == UnknownReason::ExpansionCap)
                })
            }) {
                gaps.push(Gap {
                    key: Some(key.clone()),
                    name: graph.nodes()[entry.id.index()].label.clone(),
                    source: entry.source.clone(),
                    reason: GapReason::ExpansionCap,
                });
                return false;
            }
            true
        });
        let more = extended(graph, &helpers);
        let mut positions = HashMap::new();
        for (index, entry) in entries.values().enumerate() {
            // an edge to a union would give the caller facts from other calls
            if !entry.other_inputs.is_empty() {
                continue;
            }
            positions.insert(entry.id, index);
            // the extra walk of a helper can find more, which then belongs to its caller
            if let Some(&helper) = helpers.get(&entry.id)
                && summaries[helper.index()] == summaries[entry.id.index()]
                && !more[helper.index()]
            {
                positions.insert(helper, index);
            }
        }
        let solved = analysis.input.solve(graph)?;
        let definitions = definitions
            .into_iter()
            .filter_map(|(id, definition)| {
                if !definition.closures.is_empty() {
                    return None;
                }
                let entry = entries.get(&definition.key(vec![]))?;
                Some((definition.path, (id, entry.id)))
            })
            .collect();
        let bodies = entries
            .into_iter()
            .map(|(key, entry)| {
                let scope = if entry.callers.is_empty() {
                    CheckScope::Concrete {}
                } else {
                    CheckScope::Generic {
                        through_caller: entry
                            .callers
                            .iter()
                            .flat_map(|root| analysis.callers[root].iter().cloned())
                            .collect(),
                    }
                };
                let mut inferred = summaries[entry.id.index()].clone();
                let mut counts = solved.counts_for(graph, entry.id);
                for id in &entry.other_inputs {
                    let other = &summaries[id.index()];
                    inferred.effects = inferred.effects.union(other.effects);
                    inferred.may_allocate |= other.may_allocate;
                    inferred.may_wait |= other.may_wait;
                    inferred.may_vary |= other.may_vary;
                    inferred.unknowns.extend(&other.unknowns);
                    let next = solved.counts_for(graph, *id);
                    include(&mut counts.allocations, next.allocations);
                    include(&mut counts.copies, next.copies);
                }
                let (places, runs) = evidence(graph, &positions, entry.nodes());
                BodyFacts {
                    key,
                    source: entry.source,
                    scope,
                    counts,
                    inferred,
                    places,
                    runs,
                }
            })
            .collect();
        let identity = FactsBuild {
            package: build.package.clone(),
            target: build.target.clone(),
            compiler_commit: build.compiler_commit.clone(),
            host: build.host.clone(),
            features: build.features.clone(),
            profile: build.profile,
            rules_version: RULES_VERSION,
        };
        let report = FactsReport::new(
            build.run_id.clone(),
            identity,
            bodies,
            gaps,
            analysis.assumptions,
        )?;
        Ok(Collected {
            tcx,
            build,
            report,
            graph: analysis.graph,
            solved,
            callers: analysis.callers,
            definitions,
        })
    }

    fn register(&mut self, inventory: &mut Inventory, id: LocalDefId) -> Result<(), FactsError> {
        let tcx = self.tcx;
        let source = self.location(tcx.def_span(id));
        let mut owner = id.to_def_id();
        let gap = |key, reason| Gap {
            key,
            name: tcx.def_path_str(id),
            source: source.clone(),
            reason,
        };
        let mut closures = Vec::new();
        let closure = tcx.def_kind(id) == DefKind::Closure;
        if closure {
            // the outer function or async closure already names its generated coroutine
            if matches!(
                tcx.coroutine_kind(id),
                Some(CoroutineKind::Desugared(
                    _,
                    CoroutineSource::Fn | CoroutineSource::Closure
                ))
            ) {
                return Ok(());
            }
            let number = |id| tcx.def_key(id).disambiguated_data.disambiguator;
            while tcx.def_kind(owner) == DefKind::Closure {
                let closure = number(owner);
                owner = tcx.parent(owner);
                let mut constants = Vec::new();
                while tcx.def_kind(owner) == DefKind::AnonConst {
                    // no closure can leave an array length, a discriminant or a const argument.
                    // The type of a `const` block is still a parameter here
                    if tcx.type_of(owner).skip_binder().is_primitive() {
                        return Ok(());
                    }
                    constants.push(number(owner));
                    owner = tcx.parent(owner);
                }
                constants.reverse();
                closures.push(Closure {
                    constants,
                    number: closure,
                });
            }
            closures.reverse();
        }
        let Ok(path) = marker::root_path(tcx, owner.expect_local()) else {
            inventory.gaps.push(gap(None, GapReason::UnsupportedForm));
            return Ok(());
        };
        let key = BodyKey {
            path: path.clone(),
            closures: closures.clone(),
            arguments: vec![],
        };
        inventory.claim(&key)?;
        if closure
            && (tcx.is_coroutine(id.to_def_id())
                || tcx.type_of(id).skip_binder().is_coroutine_closure())
        {
            inventory.gaps.push(gap(Some(key), GapReason::Async));
            return Ok(());
        }
        if !closure {
            let form = marker::root_form(tcx, id, AllocationPolicy::Unlimited);
            if matches!(form, marker::RootForm::Unsupported(_)) {
                let reason = if tcx.asyncness(id).is_async() {
                    GapReason::Async
                } else {
                    GapReason::UnsupportedForm
                };
                inventory.gaps.push(gap(Some(key), reason));
                return Ok(());
            }
            if self.nodes.len() >= self.limits.instances {
                inventory.gaps.push(gap(Some(key), GapReason::ExpansionCap));
                return Ok(());
            }
            let node = self.start(owner, &path, form).expect("supported function");
            inventory.entries.insert(
                key,
                Entry {
                    id: node,
                    source: source.clone(),
                    other_inputs: vec![],
                    callers: (form == marker::RootForm::Generic)
                        .then(|| path.clone())
                        .into_iter()
                        .collect(),
                },
            );
        }
        inventory.definitions.insert(
            id,
            Definition {
                path,
                closures,
                source,
            },
        );
        Ok(())
    }

    /// Finds the walk without callbacks of generic callers, if this is the walk with them
    fn ordinary(&self, call: &Invocation<'tcx>) -> Option<NodeId> {
        if call.context != Context::Helper {
            return None;
        }
        self.nodes
            .get(&Invocation {
                context: Context::Concrete,
                ..*call
            })
            .copied()
    }

    fn instances(&self, inventory: &mut Inventory) {
        let mut reached = HashSet::new();
        // the same body may also run with call-specific inputs, such as a known vtable
        let mut nodes: Vec<_> = self.nodes.iter().collect();
        nodes.sort_unstable_by_key(|(_, id)| id.index());
        for (call, &node) in nodes {
            if self.ordinary(call).is_some() {
                continue;
            }
            let InstanceKind::Item(def) = call.instance.def else {
                continue;
            };
            let Some(local) = def.as_local() else {
                continue;
            };
            let Some(definition) = inventory.definitions.get(&local) else {
                continue;
            };
            let closure = !definition.closures.is_empty();
            let generic = call.instance.has_non_region_param();
            if generic && !closure {
                // a partial substitution belongs to the caller, not to the definition
                continue;
            }
            let args = call.instance.args;
            let closure_args;
            let parameters = if closure {
                reached.insert(local);
                closure_args = args.as_closure();
                closure_args.parent_args()
            } else {
                args.as_slice()
            };
            let arguments = if generic {
                vec![]
            } else {
                parameters
                    .iter()
                    .filter_map(|arg| {
                        arg.as_type()
                            .map(|ty| argument(self.tcx, ty))
                            .or_else(|| arg.as_const().map(|value| value.to_string()))
                    })
                    .collect()
            };
            if closure || !arguments.is_empty() {
                let entry = inventory
                    .entries
                    .entry(definition.key(arguments))
                    .and_modify(|e| e.other_inputs.push(node))
                    .or_insert_with(|| Entry {
                        id: node,
                        source: definition.source.clone(),
                        other_inputs: vec![],
                        callers: BTreeSet::new(),
                    });
                if generic && let Context::Generic(root, _) = call.context {
                    entry.callers.insert(self.callers[&root].path.clone());
                }
            }
        }
        for id in self.tcx.hir_body_owners() {
            if let Some(definition) = inventory.definitions.get(&id)
                && !definition.closures.is_empty()
                && !reached.contains(&id)
            {
                inventory.gaps.push(Gap {
                    key: Some(definition.key(vec![])),
                    name: self.tcx.def_path_str(id),
                    source: definition.source.clone(),
                    reason: GapReason::NotFollowed,
                });
            }
        }
    }
}

/// Prints a type argument so that different definitions stay different
///
/// The compiler leaves out what separates items in function bodies, such as `now` in
/// `mod clock` and in `fn clock`. A type that mentions one also lists all its local definitions
fn argument<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> String {
    let mut definitions = Vec::new();
    mentioned(ty, &mut definitions);
    let text = printed(ty);
    let local: Vec<_> = definitions.iter().filter_map(|id| id.as_local()).collect();
    if !local.iter().any(|&id| marker::is_in_body(tcx, id)) {
        return text;
    }
    let paths: Vec<_> = local
        .into_iter()
        .map(|id| marker::definition_path(tcx, id))
        .collect();
    format!("{text} ({})", paths.join(", "))
}

fn mentioned<'tcx>(ty: Ty<'tcx>, found: &mut Vec<DefId>) {
    let mut parts = ty.walk();
    while let Some(part) = parts.next() {
        let Some(ty) = part.as_type() else {
            continue;
        };
        // the captured types of a closure are not part of its name
        let parents = match *ty.kind() {
            TyKind::Closure(id, args) => {
                found.push(id);
                args.as_closure().parent_args().to_vec()
            }
            TyKind::CoroutineClosure(id, args) => {
                found.push(id);
                args.as_coroutine_closure().parent_args().to_vec()
            }
            TyKind::Coroutine(id, args) => {
                found.push(id);
                args.as_coroutine().parent_args().to_vec()
            }
            TyKind::Adt(definition, _) => {
                found.push(definition.did());
                continue;
            }
            TyKind::FnDef(id, _) | TyKind::Foreign(id) => {
                found.push(id);
                continue;
            }
            TyKind::Dynamic(predicates, ..) => {
                found.extend(predicates.iter().map(|p| match p.skip_binder() {
                    ExistentialPredicate::Trait(bound) => bound.def_id,
                    ExistentialPredicate::Projection(bound) => bound.def_id,
                    ExistentialPredicate::AutoTrait(id) => id,
                }));
                continue;
            }
            _ => continue,
        };
        parts.skip_current_subtree();
        for ty in parents.iter().filter_map(|arg| arg.as_type()) {
            mentioned(ty, found);
        }
    }
}

fn place_fact(fact: Fact) -> Option<PlaceFact> {
    Some(match fact {
        Fact::Service(service) => PlaceFact::Service { service },
        Fact::MayAllocate => PlaceFact::Allocation {},
        Fact::MayWait => PlaceFact::Wait {},
        Fact::MayVary => PlaceFact::Variation {},
        Fact::MayCopy => PlaceFact::Copy {},
        Fact::Unknown(unknown) => PlaceFact::Unknown { unknown },
        Fact::MayExhaust | Fact::NewBudget => return None,
    })
}

/// Finds the extra walks that lead to more than the ordinary ones, given by ordinary node
fn extended(graph: &Graph, helpers: &HashMap<NodeId, NodeId>) -> Vec<bool> {
    let nodes = graph.nodes();
    let places: Vec<BTreeSet<_>> = nodes
        .iter()
        .map(|node| {
            let places = node.sources().into_iter().filter_map(|source| {
                let site = source.site.map(|site| site.id);
                Some((place_fact(source.fact)?, source.operation, site))
            });
            places.collect()
        })
        .collect();
    let listed = leading_to(graph, places.iter().map(|p| !p.is_empty()).collect());
    let calls = |id: NodeId| {
        let edges = nodes[id.index()].edges().iter();
        edges.filter(|edge| listed[edge.callee.index()])
    };
    let mut more = vec![false; nodes.len()];
    for (&ordinary, &helper) in helpers {
        let expected: BTreeSet<_> = calls(ordinary)
            .map(|edge| {
                let callee = helpers.get(&edge.callee).unwrap_or(&edge.callee);
                (*callee, edge.site.as_ref().map(|site| site.id))
            })
            .collect();
        let found = calls(helper)
            .map(|edge| (edge.callee, edge.site.as_ref().map(|site| site.id)))
            .collect();
        more[helper.index()] =
            places[ordinary.index()] != places[helper.index()] || expected != found;
    }
    leading_to(graph, more)
}

/// Adds every node with a path to one of the given ones
fn leading_to(graph: &Graph, mut found: Vec<bool>) -> Vec<bool> {
    let mut callers = vec![Vec::new(); found.len()];
    for (index, node) in graph.nodes().iter().enumerate() {
        for edge in node.edges() {
            callers[edge.callee.index()].push(index);
        }
    }
    let mut pending: Vec<_> = (0..found.len()).filter(|&index| found[index]).collect();
    while let Some(index) = pending.pop() {
        for &caller in &callers[index] {
            if !std::mem::replace(&mut found[caller], true) {
                pending.push(caller);
            }
        }
    }
    found
}

// stop at the next reported body, including a callback back into the local crate
fn evidence(
    graph: &Graph,
    positions: &HashMap<NodeId, usize>,
    roots: impl Iterator<Item = NodeId>,
) -> (Vec<Place>, BTreeSet<usize>) {
    let mut runs = BTreeSet::new();
    let mut places = Vec::new();
    let mut seen = BTreeSet::new();
    let mut add = |source: Source<'_>, at: Option<&Site>, through: &dyn Fn() -> Vec<String>| {
        let Some(fact) = place_fact(source.fact) else {
            return;
        };
        if let Some(site) = at
            && !seen.insert((site.id, fact))
        {
            return;
        }
        places.push(Place {
            fact,
            operation: source.operation.clone(),
            rule: source.rule.cloned(),
            source: at.map(|site| site.location.clone()),
            through: through(),
        });
    };
    for root in roots {
        let body = &graph.nodes()[root.index()];
        for source in body.sources() {
            add(source, source.site, &Vec::new);
        }
        for edge in body.edges() {
            let mut queue = VecDeque::from([edge.callee]);
            let mut parent = HashMap::from([(edge.callee, None)]);
            while let Some(id) = queue.pop_front() {
                if let Some(&position) = positions.get(&id) {
                    runs.insert(position);
                    continue;
                }
                let node = &graph.nodes()[id.index()];
                for source in node.sources() {
                    add(source, edge.site.as_ref(), &|| {
                        let mut names = Vec::new();
                        let mut current = Some(id);
                        while let Some(at) = current {
                            let label = &graph.nodes()[at.index()].label;
                            if at != id || label != source.operation {
                                names.push(label.clone());
                            }
                            current = parent[&at];
                        }
                        names.reverse();
                        names
                    });
                }
                for next in node.edges() {
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        parent.entry(next.callee)
                    {
                        slot.insert(Some(id));
                        queue.push_back(next.callee);
                    }
                }
            }
        }
    }
    (places, runs)
}

#[cfg(test)]
mod tests {
    use super::{BodyKey, Closure, Inventory};

    #[test]
    fn repeated_definition_is_an_error_before_grouping_calls() {
        let mut inventory = Inventory::default();
        let key = BodyKey {
            path: "crate::clock::now".parse().unwrap(),
            closures: vec![Closure {
                constants: vec![],
                number: 0,
            }],
            arguments: vec![],
        };
        inventory.claim(&key).unwrap();
        let error = inventory.claim(&key).unwrap_err();
        assert!(error.to_string().contains("crate::clock::now"));
    }
}
