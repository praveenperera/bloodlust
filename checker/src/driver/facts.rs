//! Project the walk onto local definitions, without resolving any calls here

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use bloodlust_checker::{
    facts::{BodyFacts, BodyKey, FactsBuild, FactsReport, Gap, GapReason, Place, PlaceFact},
    graph::{self, Fact, Graph, NodeId, Site, Source, SourceLocation, UnknownReason},
    policy::{AllocationPolicy, RootPath},
    report::{Assumption, BuildIdentity, CheckScope, RULES_VERSION},
};
use rustc_hir::{CoroutineKind, CoroutineSource, def::DefKind, def_id::LocalDefId};
use rustc_middle::ty::{InstanceKind, TypeVisitableExt};

use super::super::{DriverError, marker};
use super::{Context, Walker, printed};

struct Definition {
    path: RootPath,
    closures: Vec<u32>,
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
    generic: bool,
}

#[derive(Default)]
struct Inventory {
    definitions: HashMap<LocalDefId, Definition>,
    entries: BTreeMap<BodyKey, Entry>,
    gaps: Vec<Gap>,
}

impl Walker<'_> {
    pub(in crate::driver) fn facts(
        mut self,
        build: BuildIdentity,
    ) -> Result<FactsReport, DriverError> {
        self.assumptions
            .extend([Assumption::UnseenWaits, Assumption::UnlistedVariation]);
        let mut inventory = Inventory::default();
        for id in self.tcx.hir_body_owners() {
            if matches!(
                self.tcx.def_kind(id),
                DefKind::Fn | DefKind::AssocFn | DefKind::Closure
            ) {
                self.register(&mut inventory, id);
            }
        }
        self.expand_all()?;
        self.instances(&mut inventory);
        let analysis = self.finish()?;
        let graph = &analysis.graph;
        let summaries = graph::summaries(graph);
        let Inventory {
            mut entries,
            mut gaps,
            ..
        } = inventory;

        // a limit in a dependency also has to leave a named gap
        let mut stopped = HashSet::new();
        for (index, node) in graph.nodes().iter().enumerate() {
            if node.sources().iter().any(|source| matches!(source.fact, Fact::Unknown(u) if u.reason == UnknownReason::ExpansionCap)) {
                stopped.insert(index);
                gaps.push(Gap {
                    name: node.label.clone(),
                    source: None,
                    reason: GapReason::ExpansionCap,
                });
            }
        }
        entries.retain(|_, entry| !stopped.contains(&entry.id.index()));
        let positions: HashMap<_, _> = entries
            .values()
            .enumerate()
            .map(|(i, entry)| (entry.id, i))
            .collect();
        let counts = analysis
            .input
            .counts_for(graph, entries.values().map(|entry| entry.id))?;
        let bodies = entries
            .into_iter()
            .zip(counts)
            .map(|((key, entry), counts)| {
                let scope = if entry.generic {
                    CheckScope::Generic {
                        through_caller: analysis
                            .callers
                            .get(&key.path)
                            .cloned()
                            .unwrap_or_default(),
                    }
                } else {
                    CheckScope::Concrete {}
                };
                let (places, runs) = evidence(graph, &positions, entry.id);
                BodyFacts {
                    key,
                    source: entry.source,
                    scope,
                    counts,
                    inferred: summaries[entry.id.index()].clone(),
                    places,
                    runs,
                }
            })
            .collect();
        let identity = FactsBuild {
            package: build.package,
            target: build.target,
            compiler_commit: build.compiler_commit,
            host: build.host,
            features: build.features,
            profile: build.profile,
            rules_version: RULES_VERSION,
        };
        Ok(FactsReport::new(
            build.run_id,
            identity,
            bodies,
            gaps,
            analysis.assumptions,
        )?)
    }

    fn register(&mut self, inventory: &mut Inventory, id: LocalDefId) {
        let tcx = self.tcx;
        let source = self.location(tcx.def_span(id));
        let mut owner = id.to_def_id();
        let gap = |reason| Gap {
            name: tcx.def_path_str(id),
            source: source.clone(),
            reason,
        };
        let mut closures = Vec::new();
        if tcx.def_kind(id) == DefKind::Closure {
            // the outer function or async closure already names its generated coroutine
            if matches!(
                tcx.coroutine_kind(id),
                Some(CoroutineKind::Desugared(
                    _,
                    CoroutineSource::Fn | CoroutineSource::Closure
                ))
            ) {
                return;
            }
            if tcx.is_coroutine(owner) || tcx.type_of(id).skip_binder().is_coroutine_closure() {
                inventory.gaps.push(gap(GapReason::Async));
                return;
            }
            while tcx.def_kind(owner) == DefKind::Closure {
                closures.push(tcx.def_key(owner).disambiguated_data.disambiguator);
                owner = tcx.parent(owner);
            }
            closures.reverse();
        }
        let Ok(path) = marker::root_path(tcx, owner.expect_local()) else {
            inventory.gaps.push(gap(GapReason::UnsupportedForm));
            return;
        };
        if closures.is_empty() {
            let form = marker::root_form(tcx, id, AllocationPolicy::Unlimited);
            if matches!(form, marker::RootForm::Unsupported(_)) {
                let reason = if tcx.asyncness(id).is_async() {
                    GapReason::Async
                } else {
                    GapReason::UnsupportedForm
                };
                inventory.gaps.push(gap(reason));
                return;
            }
            if self.nodes.len() >= self.limits.instances {
                inventory.gaps.push(gap(GapReason::ExpansionCap));
                return;
            }
            let node = self.start(owner, &path, form).expect("supported function");
            let key = BodyKey {
                path: path.clone(),
                closures: vec![],
                arguments: vec![],
            };
            inventory.entries.insert(
                key,
                Entry {
                    id: node,
                    source: source.clone(),
                    generic: form == marker::RootForm::Generic,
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
    }

    fn instances(&self, inventory: &mut Inventory) {
        let mut reached = HashSet::new();
        // the same body may also run with call-specific inputs, such as a known vtable
        let mut nodes: Vec<_> = self.nodes.iter().collect();
        nodes.sort_unstable_by_key(|(_, id)| id.index());
        for (call, &node) in nodes {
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
                            .map(printed)
                            .or_else(|| arg.as_const().map(|value| value.to_string()))
                    })
                    .collect()
            };
            if closure || !arguments.is_empty() {
                inventory
                    .entries
                    .entry(definition.key(arguments))
                    .or_insert_with(|| Entry {
                        id: node,
                        source: definition.source.clone(),
                        generic: generic && matches!(call.context, Context::Generic(..)),
                    });
            }
        }
        for id in self.tcx.hir_body_owners() {
            if let Some(definition) = inventory.definitions.get(&id)
                && !definition.closures.is_empty()
                && !reached.contains(&id)
            {
                inventory.gaps.push(Gap {
                    name: self.tcx.def_path_str(id),
                    source: definition.source.clone(),
                    reason: GapReason::UnusedClosure,
                });
            }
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

// stop at the next reported body, including a callback back into the local crate
fn evidence(
    graph: &Graph,
    positions: &HashMap<NodeId, usize>,
    root: NodeId,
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
                if let std::collections::hash_map::Entry::Vacant(slot) = parent.entry(next.callee) {
                    slot.insert(Some(id));
                    queue.push_back(next.callee);
                }
            }
        }
    }
    (places, runs)
}
