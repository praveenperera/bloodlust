//! Verdicts and witnesses of the graph analysis, compared with an independent reference
//!
//! [`check`] judges every graph of this file twice. The reference in [`oracle`] never propagates
//! anything. It walks from one root at a time and reads its rules from the documentation

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    num::NonZeroU32,
};

use bloodlust_checker::{
    graph::{
        Edge, EdgeKind, EdgePath, Fact, Graph, GraphBuilder, Node, NodeBody, NodeId, Observation,
        Owner, PlaceId, ReviewedLeaf, Root, Site, SourceLocation, Unknown, UnknownDimension,
        UnknownReason, Variation, Waiting, analyze, explain,
    },
    policy::{
        AllocationLimits, AllocationPolicy, Conditions, Contract, PanicMode, Predicates, RuleId,
        Service, ServiceSet,
    },
    quantities::{Count, Counts, Position, Quantities},
    report::{
        DiagnosticCode, DriverReport, Evidence, GraphSize, LimitPlaces, ReportError, RootReport,
        Verdict, Violation, Witness,
    },
    work::{Coverage, Work},
};
use serde_json::{Value, from_str, from_value, to_value};

const GOLDEN: &str = include_str!("golden/driver-report-v5.json");

const POINTER_CALL: Unknown = Unknown {
    reason: UnknownReason::FunctionPointer,
    dimension: UnknownDimension::All,
};

#[path = "graph_analysis/duties.rs"]
mod duties;

/// Slow but obvious second implementation of the analysis
mod oracle {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    pub struct Expected {
        pub services: BTreeSet<Service>,
        pub may_allocate: bool,
        pub may_wait: bool,
        pub may_vary: bool,
        pub unknowns: BTreeSet<Unknown>,
        pub rule_hits: BTreeMap<String, u64>,
        pub findings: BTreeMap<Violation, Evidence>,
        pub exhaustion: Option<Evidence>,
        pub requests: Option<Evidence>,
        pub copies: Option<Evidence>,
        pub budgets: Option<Evidence>,
    }

    #[derive(Debug, Default, PartialEq, Eq)]
    pub struct Evidence {
        pub sources: u64,
        pub lengths: Vec<usize>,
    }

    #[derive(Debug)]
    struct ExpectedPlace {
        site: Option<SourceLocation>,
        length: usize,
        names: BTreeSet<String>,
    }

    /// Enumerates each edit independently, walking forwards again from every library call
    fn places(graph: &Graph, entry: usize, fact: Fact) -> Vec<ExpectedPlace> {
        let mut places = Vec::<ExpectedPlace>::new();
        let mut by_id = BTreeMap::<PlaceId, usize>::new();
        let mut add = |site: Option<&Site>, name: &str, length| {
            let index = match site {
                Some(site) => *by_id.entry(site.id).or_insert(places.len()),
                None => places.len(),
            };
            if index == places.len() {
                places.push(ExpectedPlace {
                    site: site.map(|site| site.location.clone()),
                    length,
                    names: BTreeSet::new(),
                });
            }
            let place = &mut places[index];
            if length < place.length {
                place.length = length;
                place.names.clear();
            }
            if length == place.length {
                place.names.insert(name.to_owned());
            }
        };

        for (index, prefix) in distances(graph, entry, false) {
            let node = &graph.nodes()[index];
            if node.owner != Owner::Local {
                continue;
            }
            let observations = match &node.body {
                NodeBody::Analyzed { observations, .. } => observations.as_slice(),
                NodeBody::Opaque { known, .. } => known,
                NodeBody::Reviewed(_) => &[],
            };
            for (i, (found, end)) in facts(node).into_iter().enumerate() {
                if found == fact {
                    add(
                        observations.get(i).and_then(|o| o.site.as_ref()),
                        &end.operation,
                        prefix,
                    );
                }
            }
            for edge in edges(node) {
                let callee = edge.callee.index();
                if graph.nodes()[callee].owner == Owner::Local {
                    continue;
                }
                let suffix = distances(graph, callee, true)
                    .into_iter()
                    .filter(|(n, _)| {
                        facts(&graph.nodes()[*n])
                            .iter()
                            .any(|(found, _)| *found == fact)
                    })
                    .map(|(_, distance)| distance)
                    .min();
                if let Some(length) = suffix {
                    add(
                        edge.site.as_ref(),
                        &graph.nodes()[callee].label,
                        prefix + 1 + length,
                    );
                }
            }
        }
        places
    }

    pub fn check_places(graph: &Graph, entry: usize, fact: Fact, evidence: &super::Evidence) {
        let mut remaining = places(graph, entry, fact);
        assert_eq!(evidence.sources().get(), remaining.len() as u64);
        for witness in evidence.witnesses() {
            let (name, site) = witness.at_place();
            let matched = remaining
                .iter()
                .position(|p| {
                    p.site.as_ref() == site
                        && p.names.contains(name)
                        && p.length == witness.steps.len()
                })
                .unwrap_or_else(|| {
                    panic!("unexpected place {witness:#?}, remaining {remaining:#?}")
                });
            remaining.swap_remove(matched);
        }
        assert!(remaining.is_empty(), "{remaining:#?}");
    }

    pub fn judge(graph: &Graph, root: &Root) -> Expected {
        let mut services = BTreeSet::new();
        let mut may_allocate = false;
        let mut may_wait = false;
        let mut may_vary = false;
        let mut unknowns = BTreeSet::new();
        let mut rule_hits = BTreeMap::new();
        let mut evidence = BTreeMap::<Violation, Evidence>::new();
        let mut exhaustion = None::<Evidence>;
        let mut requests = None::<Evidence>;
        let mut copies = None::<Evidence>;
        let mut budgets = None::<Evidence>;

        for (node, _) in distances(graph, root.entry.index(), false) {
            let node = &graph.nodes()[node];
            for (fact, _) in facts(node) {
                let violation = match fact {
                    Fact::MayExhaust => {
                        exhaustion.get_or_insert_default();
                        continue;
                    }
                    // only a contract with the clause needs to know where these are
                    Fact::MayCopy => {
                        if root.contract.copies.is_some() {
                            copies.get_or_insert_default();
                        }
                        continue;
                    }
                    Fact::NewBudget => {
                        if root.contract.steps {
                            budgets.get_or_insert_default();
                        }
                        continue;
                    }
                    Fact::Service(service) => {
                        services.insert(service);
                        Violation::ForbiddenService { service }
                    }
                    Fact::MayAllocate => {
                        may_allocate = true;
                        if has_static_limit(&root.contract) {
                            requests.get_or_insert_default();
                        }
                        Violation::PotentialAllocation {}
                    }
                    Fact::MayWait => {
                        may_wait = true;
                        Violation::PotentialWait {}
                    }
                    Fact::MayVary => {
                        may_vary = true;
                        Violation::PotentialVariation {}
                    }
                    Fact::Unknown(unknown) => {
                        unknowns.insert(unknown);
                        Violation::Unknown { unknown }
                    }
                };
                evidence.entry(violation).or_default();
            }
            for rule in rules(node) {
                *rule_hits.entry(rule.to_string()).or_default() += 1;
            }
        }

        evidence.retain(|violation, _| is_violated(&root.contract, *violation));
        for (fact, entry) in evidence
            .iter_mut()
            .map(|(v, e)| (fact(*v), e))
            .chain(exhaustion.iter_mut().map(|e| (Fact::MayExhaust, e)))
            .chain(requests.iter_mut().map(|e| (Fact::MayAllocate, e)))
            .chain(copies.iter_mut().map(|e| (Fact::MayCopy, e)))
            .chain(budgets.iter_mut().map(|e| (Fact::NewBudget, e)))
        {
            let places = places(graph, root.entry.index(), fact);
            entry.sources = places.len() as u64;
            entry.lengths = places.iter().map(|p| p.length).collect();
            entry.lengths.sort_unstable();
        }

        Expected {
            services,
            may_allocate,
            may_wait,
            may_vary,
            unknowns,
            rule_hits,
            findings: evidence,
            exhaustion,
            requests,
            copies,
            budgets,
        }
    }

    /// Finds reachable nodes by depth-first search and lowers distances until none improves
    fn distances(graph: &Graph, entry: usize, external_only: bool) -> BTreeMap<usize, usize> {
        let mut distances = BTreeMap::from([(entry, 0)]);
        let mut stack = vec![entry];
        while let Some(node) = stack.pop() {
            let next = distances[&node] + 1;
            for edge in edges(&graph.nodes()[node]) {
                let callee = edge.callee.index();
                if external_only && graph.nodes()[callee].owner == Owner::Local {
                    continue;
                }
                if distances.get(&callee).is_none_or(|known| next < *known) {
                    distances.insert(callee, next);
                    stack.push(callee);
                }
            }
        }

        distances
    }

    /// Whether only a count can establish the request limit
    fn has_static_limit(contract: &Contract) -> bool {
        matches!(contract.allocation, AllocationPolicy::Requests(1..))
    }

    fn is_violated(contract: &Contract, violation: Violation) -> bool {
        let is_zero = match contract.allocation {
            AllocationPolicy::Unlimited => false,
            AllocationPolicy::GuardedNone | AllocationPolicy::None => true,
            AllocationPolicy::Requests(limit) => limit == 0,
            AllocationPolicy::Guarded(limits) => {
                limits.allocations() == Some(0) || limits.bytes() == Some(0)
            }
        };

        match violation {
            Violation::ForbiddenService { service } => !contract.effects.contains(service),
            Violation::PotentialAllocation {} => is_zero,
            Violation::PotentialWait {} => contract.no_block,
            Violation::PotentialVariation {} => contract.deterministic,
            Violation::Unknown { unknown } => match unknown.dimension {
                UnknownDimension::Effects | UnknownDimension::All => true,
                UnknownDimension::Allocation => is_zero || has_static_limit(contract),
                UnknownDimension::Waiting => contract.no_block,
                UnknownDimension::Variation => contract.deterministic,
            },
        }
    }

    pub fn edges(node: &Node) -> &[Edge] {
        if let NodeBody::Analyzed { edges, .. } = &node.body {
            edges
        } else {
            &[]
        }
    }

    /// Lists the facts of a node with the rest of a witness that ends there
    pub fn facts(node: &Node) -> Vec<(Fact, Witness)> {
        let at_node = |rule: Option<&RuleId>| Witness {
            place: 0,
            steps: Vec::new(),
            operation: node.label.clone(),
            rule: rule.cloned(),
            site: None,
        };
        let observed = |observations: &[Observation]| {
            observations
                .iter()
                .map(|observation| {
                    let end = Witness {
                        place: 0,
                        steps: Vec::new(),
                        operation: observation.operation.clone(),
                        rule: observation.rule.clone(),
                        site: observation.site.as_ref().map(|s| s.location.clone()),
                    };
                    (observation.fact, end)
                })
                .collect::<Vec<_>>()
        };

        match &node.body {
            NodeBody::Analyzed { observations, .. } => observed(observations),
            NodeBody::Reviewed(leaf) => {
                let mut facts = Vec::new();
                for service in Service::ALL {
                    if leaf.services.contains(service) {
                        facts.push((Fact::Service(service), at_node(Some(&leaf.rule))));
                    }
                }
                if leaf.may_allocate {
                    facts.push((Fact::MayAllocate, at_node(Some(&leaf.rule))));
                }
                if leaf.may_exhaust {
                    facts.push((Fact::MayExhaust, at_node(Some(&leaf.rule))));
                }
                match leaf.waiting {
                    Waiting::Never => {}
                    Waiting::Possible => {
                        facts.push((Fact::MayWait, at_node(Some(&leaf.rule))));
                    }
                    Waiting::Unreviewed => {
                        let missing =
                            unknown(UnknownReason::OpaqueDependency, UnknownDimension::Waiting);
                        facts.push((Fact::Unknown(missing), at_node(Some(&leaf.rule))));
                    }
                }
                match leaf.variation {
                    Variation::Never => {}
                    Variation::Possible => {
                        facts.push((Fact::MayVary, at_node(Some(&leaf.rule))));
                    }
                    Variation::Unreviewed => {
                        let missing =
                            unknown(UnknownReason::OpaqueDependency, UnknownDimension::Variation);
                        facts.push((Fact::Unknown(missing), at_node(Some(&leaf.rule))));
                    }
                }
                facts
            }
            NodeBody::Opaque { known, missing } => {
                let mut facts = observed(known);
                facts.push((Fact::Unknown(*missing), at_node(None)));
                facts
            }
        }
    }

    fn rules(node: &Node) -> Vec<&RuleId> {
        match &node.body {
            NodeBody::Analyzed { observations, .. }
            | NodeBody::Opaque {
                known: observations,
                ..
            } => observations
                .iter()
                .filter_map(|observation| observation.rule.as_ref())
                .collect(),
            NodeBody::Reviewed(leaf) => vec![&leaf.rule],
        }
    }

    /// Returns the fact that breaks a contract
    pub fn fact(violation: Violation) -> Fact {
        match violation {
            Violation::ForbiddenService { service } => Fact::Service(service),
            Violation::PotentialAllocation {} => Fact::MayAllocate,
            Violation::PotentialWait {} => Fact::MayWait,
            Violation::PotentialVariation {} => Fact::MayVary,
            Violation::Unknown { unknown } => Fact::Unknown(unknown),
        }
    }

    /// Returns whether the witness follows real edges to a real source of the fact
    pub fn is_real(graph: &Graph, entry: NodeId, fact: Fact, witness: &Witness) -> bool {
        let mut ends = BTreeSet::from([entry.index()]);
        for (index, step) in witness.steps.iter().enumerate() {
            ends = ends
                .into_iter()
                .filter(|&node| {
                    index < witness.place
                        || (graph.nodes()[node].owner == Owner::Local) == (index == witness.place)
                })
                .flat_map(|node| edges(&graph.nodes()[node]))
                .filter(|edge| {
                    graph.nodes()[edge.callee.index()].label == step.callee
                        && graph.nodes()[edge.callee.index()].owner == step.owner
                        && edge.kind == step.kind
                        && edge.path == step.path
                        && edge.site.as_ref().map(|site| &site.location) == step.site.as_ref()
                })
                .map(|edge| edge.callee.index())
                .collect();
        }

        let mut end = witness.clone();
        end.steps.clear();
        end.place = 0;

        ends.into_iter()
            .filter(|&node| {
                (graph.nodes()[node].owner == Owner::Local)
                    == (witness.place == witness.steps.len())
            })
            .any(|node| facts(&graph.nodes()[node]).contains(&(fact, end.clone())))
    }
}

/// Judges a graph and fails unless the reference agrees and the report survives serialization
fn check(graph: &Graph) -> Vec<RootReport> {
    let reports = analyze(graph);
    assert_eq!(reports.len(), graph.roots().len(), "one report per root");
    assert_eq!(reports, analyze(graph), "the result is deterministic");

    for (root, report) in graph.roots().iter().zip(&reports) {
        assert_eq!(report.path(), &root.path);
        assert_eq!(report.declared(), &root.contract);

        let found = oracle::Expected {
            services: report.inferred().effects.iter().collect(),
            may_allocate: report.inferred().may_allocate,
            may_wait: report.inferred().may_wait,
            may_vary: report.inferred().may_vary,
            unknowns: report.inferred().unknowns.clone(),
            rule_hits: report
                .rule_hits()
                .iter()
                .map(|(rule, hits)| (rule.to_string(), hits.get()))
                .collect(),
            findings: report
                .findings()
                .iter()
                .map(|finding| (finding.violation(), summary(finding.evidence())))
                .collect(),
            exhaustion: report.exhaustion().map(summary),
            requests: report.limit_places().requests.as_ref().map(summary),
            copies: report.limit_places().copies.as_ref().map(summary),
            budgets: report.limit_places().budgets.as_ref().map(summary),
        };
        assert_eq!(found, oracle::judge(graph, root), "{graph:#?}");
        assert!(
            report
                .findings()
                .is_sorted_by_key(|finding| finding.violation()),
            "findings have a stable order"
        );
        let findings = report.findings().iter();
        let explained = findings
            .map(|finding| (oracle::fact(finding.violation()), finding.evidence()))
            .chain(report.exhaustion().map(|found| (Fact::MayExhaust, found)))
            .chain(
                report
                    .limit_places()
                    .requests
                    .iter()
                    .map(|found| (Fact::MayAllocate, found)),
            )
            .chain(
                report
                    .limit_places()
                    .copies
                    .iter()
                    .map(|found| (Fact::MayCopy, found)),
            )
            .chain(
                report
                    .limit_places()
                    .budgets
                    .iter()
                    .map(|found| (Fact::NewBudget, found)),
            );
        for (fact, evidence) in explained {
            oracle::check_places(graph, root.entry.index(), fact, evidence);
            for witness in evidence.witnesses() {
                assert!(
                    oracle::is_real(graph, root.entry, fact, witness),
                    "{witness:#?} does not exist in {graph:#?}"
                );
            }
        }
    }

    let edges = graph.nodes().iter().map(|node| oracle::edges(node).len());
    let size = GraphSize {
        instances: graph.nodes().len() as u64,
        edges: edges.sum::<usize>() as u64,
    };
    let reports = reports
        .into_iter()
        .map(|report| {
            let declared = report.declared();
            let has_limit = matches!(declared.allocation, AllocationPolicy::Requests(1..));
            if has_limit || declared.copies.is_some() || declared.steps {
                counted(report)
            } else {
                report
            }
        })
        .collect::<Vec<_>>();
    let driver = driver_report(reports.clone(), size);
    let text = serde_json::to_string(&driver).unwrap();
    assert_eq!(from_str::<DriverReport>(&text).unwrap(), driver);

    reports
}

/// Attaches counts in which each place requests or copies once, and checks what the report keeps of the places
fn counted(report: RootReport) -> RootReport {
    let places = report.limit_places().clone();
    // without counts the places prove no finding, so the stored form leaves them out
    let text = serde_json::to_string(&report).unwrap();
    let stored = from_str::<RootReport>(&text).unwrap();
    assert_eq!(stored.limit_places(), &LimitPlaces::default());
    assert_eq!(stored.findings(), report.findings());
    assert_eq!(stored.declared(), report.declared());
    assert_eq!(stored.verdict(), Verdict::Fail);
    let sources = |found: &Option<Evidence>| found.as_ref().map_or(0, |e| e.sources().get());
    let requests = sources(&places.requests);
    let copies = sources(&places.copies);
    let count = |maximum| Count::Finite { maximum };
    let counts = Counts {
        allocations: count(requests),
        copies: count(copies),
        relocations: count(0),
    };
    let at = Position {
        function: report.path().to_string(),
        site: None,
    };
    let declared = report.declared();
    let bounds = |created| Quantities::Checked {
        prefixes: Box::new(counts.clone()),
        returns: Some(Box::new(counts.clone())),
        operations: vec![],
        steps: declared.steps.then(|| {
            Box::new(Work {
                coverage: Coverage::Acyclic {},
                created: if created {
                    vec![vec![at.clone()]]
                } else {
                    vec![]
                },
                library: vec![],
            })
        }),
    };

    let is_beyond = declared.copies.is_some_and(|limit| copies > limit);
    let is_over = matches!(declared.allocation, AllocationPolicy::Requests(limit) if limit > 0 && requests > limit);
    let has_budget = places.budgets.is_some();
    // the counts cannot claim a cause that no place explains
    if declared.steps && !has_budget {
        let error = report.clone().with_bounds(bounds(true)).unwrap_err();
        assert!(matches!(error, ReportError::MissingPlaces(_)), "{error}");
    }
    let counted = report.clone().with_bounds(bounds(has_budget)).unwrap();
    assert_eq!(
        counted.limit_places().requests,
        places.requests.filter(|_| is_over)
    );
    assert_eq!(
        counted.limit_places().copies,
        places.copies.filter(|_| is_beyond)
    );
    assert_eq!(counted.limit_places().budgets, places.budgets);
    assert_eq!(
        counted.verdict() == Verdict::Pass,
        report.findings().is_empty() && !is_over && !is_beyond && !has_budget
    );

    counted
}

/// Wraps judged roots in the build identity of the golden report
fn driver_report(roots: Vec<RootReport>, size: GraphSize) -> DriverReport {
    let golden: DriverReport = from_str(GOLDEN).unwrap();

    DriverReport::new(
        golden.build().clone(),
        roots,
        golden.assumptions().clone(),
        size,
        None,
    )
    .unwrap()
}

fn summary(evidence: &Evidence) -> oracle::Evidence {
    oracle::Evidence {
        sources: evidence.sources().get(),
        lengths: {
            let mut lengths = lengths(evidence.witnesses());
            lengths.sort_unstable();
            lengths
        },
    }
}

fn lengths(witnesses: &[Witness]) -> Vec<usize> {
    witnesses
        .iter()
        .map(|witness| witness.steps.len())
        .collect()
}

fn codes(report: &RootReport) -> Vec<DiagnosticCode> {
    report
        .findings()
        .iter()
        .map(|finding| finding.violation().code())
        .collect()
}

fn callees(witness: &Witness) -> Vec<&str> {
    witness
        .steps
        .iter()
        .map(|step| step.callee.as_str())
        .collect()
}

fn operations(witnesses: &[Witness]) -> Vec<&str> {
    witnesses
        .iter()
        .map(|witness| witness.operation.as_str())
        .collect()
}

fn site(line: u32, column: u32) -> Site {
    Site {
        id: PlaceId(line as usize * 100 + column as usize),
        location: SourceLocation {
            file: "src/main.rs".to_owned(),
            line: NonZeroU32::new(line).unwrap(),
            column: NonZeroU32::new(column).unwrap(),
        },
    }
}

fn rule(name: &str) -> RuleId {
    name.parse().unwrap()
}

fn call(callee: NodeId) -> Edge {
    Edge {
        callee,
        kind: EdgeKind::Call,
        path: EdgePath::Normal,
        site: None,
    }
}

fn observe(fact: Fact, operation: &str) -> Observation {
    Observation {
        fact,
        rule: None,
        operation: operation.to_owned(),
        site: None,
    }
}

fn clock(operation: &str) -> Observation {
    Observation {
        rule: Some(rule("clock::instant-now")),
        ..observe(Fact::Service(Service::Clock), operation)
    }
}

fn unknown(reason: UnknownReason, dimension: UnknownDimension) -> Unknown {
    Unknown { reason, dimension }
}

fn contract(effects: &[Service], allocation: AllocationPolicy) -> Contract {
    Contract {
        conditions: Default::default(),
        copies: None,
        steps: false,
        no_block: false,
        deterministic: false,
        stack: None,
        no_panic: None,
        effects: effects.iter().copied().collect(),
        allocation,
    }
}

fn limited(allocations: Option<u64>, bytes: Option<u64>) -> AllocationPolicy {
    AllocationPolicy::Guarded(AllocationLimits::new(allocations, bytes).unwrap())
}

/// Collects nodes and roots without the error handling that these graphs never need
#[derive(Default)]
struct Sketch(GraphBuilder);

impl Sketch {
    fn node(&mut self, label: &str) -> NodeId {
        self.0.intern(label, Owner::Local)
    }

    fn describe(&mut self, node: NodeId, body: NodeBody) {
        self.0.describe(node, body).unwrap();
    }

    fn analyzed(&mut self, node: NodeId, observations: Vec<Observation>, edges: Vec<Edge>) {
        self.describe(
            node,
            NodeBody::Analyzed {
                observations,
                edges,
            },
        );
    }

    fn calls(&mut self, node: NodeId, callees: &[NodeId]) {
        self.analyzed(
            node,
            Vec::new(),
            callees.iter().copied().map(call).collect(),
        );
    }

    fn root(&mut self, path: &str, contract: Contract, entry: NodeId) {
        self.0.add_root(Root {
            path: path.parse().unwrap(),
            contract,
            entry,
        });
    }

    fn check(self) -> Vec<RootReport> {
        check(&self.0.finish().unwrap())
    }
}

#[test]
fn a_chain_reports_every_step_of_the_path() {
    let mut sketch = Sketch::default();
    let [draw, shade, load, read] =
        ["draw", "lighting::shade", "settings::load", "std::fs::read"].map(|l| sketch.node(l));
    let steps = [
        (EdgeKind::Call, EdgePath::Normal, Some(site(3, 5))),
        (EdgeKind::TailCall, EdgePath::Normal, None),
        (EdgeKind::Drop, EdgePath::Cleanup, Some(site(9, 1))),
    ];
    for ((caller, callee), (kind, path, site)) in [(draw, shade), (shade, load), (load, read)]
        .into_iter()
        .zip(steps.clone())
    {
        let edge = Edge {
            callee,
            kind,
            path,
            site,
        };
        sketch.analyzed(caller, Vec::new(), vec![edge]);
    }
    sketch.describe(
        read,
        NodeBody::Reviewed(ReviewedLeaf {
            rule: rule("fs::read"),
            services: [Service::Fs].into_iter().collect(),
            may_allocate: true,
            may_exhaust: true,
            waiting: Waiting::Possible,
            variation: Variation::Never,
        }),
    );
    sketch.root(
        "crate::draw",
        contract(&[], AllocationPolicy::GuardedNone),
        draw,
    );

    let reports = sketch.check();
    assert_eq!(reports[0].verdict(), Verdict::Fail);
    assert_eq!(
        codes(&reports[0]),
        [
            DiagnosticCode::ForbiddenService,
            DiagnosticCode::PotentialAllocation
        ]
    );
    // two facts of one review are one use of its rule
    assert_eq!(reports[0].rule_hits()[&rule("fs::read")].get(), 1);
    for finding in reports[0].findings() {
        assert_eq!(finding.sources().get(), 1);
        let [witness] = finding.witnesses() else {
            panic!("expected one witness");
        };
        assert_eq!(
            callees(witness),
            ["lighting::shade", "settings::load", "std::fs::read"]
        );
        let found = witness
            .steps
            .iter()
            .map(|step| (step.kind, step.path, step.site.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            steps
                .clone()
                .map(|(kind, path, site)| (kind, path, site.map(|s| s.location)))
        );
        assert_eq!(witness.operation, "std::fs::read");
        assert_eq!(witness.rule, Some(rule("fs::read")));
        assert_eq!(witness.site, None);
    }
}

#[test]
fn a_fact_in_the_root_body_has_an_empty_path() {
    let mut sketch = Sketch::default();
    let draw = sketch.node("draw");
    let reads = vec![clock("first read"), clock("second read")];
    sketch.analyzed(draw, reads, Vec::new());
    sketch.root(
        "crate::draw",
        contract(&[], AllocationPolicy::GuardedNone),
        draw,
    );

    let reports = sketch.check();
    let [finding] = reports[0].findings() else {
        panic!("expected one finding");
    };
    assert_eq!(finding.sources().get(), 2);
    assert_eq!(lengths(finding.witnesses()), [0, 0]);
    assert_eq!(
        operations(finding.witnesses()),
        ["first read", "second read"]
    );
}

#[test]
fn cycles_end_with_and_without_a_sink() {
    for has_sink in [false, true] {
        let mut sketch = Sketch::default();
        let [draw, even, odd, own] = ["draw", "even", "odd", "own"].map(|l| sketch.node(l));
        sketch.calls(draw, &[draw, even]);
        sketch.calls(even, &[odd]);
        sketch.calls(odd, &[even, own]);
        let sink = has_sink.then(|| clock("now"));
        sketch.analyzed(own, sink.into_iter().collect(), vec![call(own), call(draw)]);
        for (path, entry) in [("crate::draw", draw), ("crate::odd", odd)] {
            sketch.root(path, contract(&[], AllocationPolicy::GuardedNone), entry);
        }

        let reports = sketch.check();
        if has_sink {
            let paths = reports
                .iter()
                .map(|report| callees(&report.findings()[0].witnesses()[0]))
                .collect::<Vec<_>>();
            assert_eq!(paths, [vec!["even", "odd", "own"], vec!["own"]]);
            assert_eq!(reports[0].findings()[0].sources().get(), 1);
        } else {
            for report in &reports {
                assert_eq!(report.verdict(), Verdict::Pass);
                assert_eq!(report.inferred().effects, ServiceSet::EMPTY);
            }
        }
    }
}

#[test]
fn a_diamond_counts_a_source_once_and_takes_the_shortest_path() {
    let mut sketch = Sketch::default();
    let [draw, long, middle, left, right, sink] =
        ["draw", "long", "middle", "left", "right", "sink"].map(|l| sketch.node(l));
    // the long way comes first, so taking the first path found would be wrong
    sketch.calls(draw, &[long, left, right]);
    sketch.calls(long, &[middle]);
    sketch.calls(middle, &[sink]);
    sketch.calls(left, &[sink, sink]);
    sketch.calls(right, &[sink]);
    sketch.analyzed(sink, vec![clock("now")], Vec::new());
    sketch.root(
        "crate::draw",
        contract(&[], AllocationPolicy::GuardedNone),
        draw,
    );

    let reports = sketch.check();
    let [finding] = reports[0].findings() else {
        panic!("expected one finding");
    };
    assert_eq!(finding.sources().get(), 1);
    assert_eq!(finding.witnesses().len(), 1);
    assert_eq!(callees(&finding.witnesses()[0]), ["left", "sink"]);
    assert_eq!(reports[0].rule_hits()[&rule("clock::instant-now")].get(), 1);
}

#[test]
fn many_sources_keep_the_exact_count_and_the_nearest_examples() {
    let mut sketch = Sketch::default();
    let draw = sketch.node("draw");
    let far = sketch.node("far");
    let farther = sketch.node("farther");
    let near = [0, 1].map(|n| sketch.node(&format!("near{n}")));
    sketch.calls(draw, &[far, near[0], near[1]]);
    sketch.calls(far, &[farther]);
    let reads = (0..5).map(|n| clock(&format!("far read {n}"))).collect();
    sketch.analyzed(farther, reads, Vec::new());
    for (n, node) in near.into_iter().enumerate() {
        sketch.analyzed(node, vec![clock(&format!("near read {n}"))], Vec::new());
    }
    sketch.root(
        "crate::draw",
        contract(&[], AllocationPolicy::GuardedNone),
        draw,
    );

    let reports = sketch.check();
    let finding = &reports[0].findings()[0];
    assert_eq!(finding.sources().get(), 7);
    assert_eq!(lengths(finding.witnesses()), [1, 1, 2, 2, 2, 2, 2]);
    assert_eq!(
        operations(finding.witnesses()),
        [
            "near read 0",
            "near read 1",
            "far read 0",
            "far read 1",
            "far read 2",
            "far read 3",
            "far read 4"
        ]
    );
    assert_eq!(reports[0].rule_hits()[&rule("clock::instant-now")].get(), 7);
}

#[test]
fn a_back_edge_cannot_blame_the_library_for_a_callback() {
    let mut sketch = Sketch::default();
    let [root, callback] = ["root", "callback"].map(|n| sketch.node(n));
    let [apply, cycle, clock] =
        ["apply", "cycle", "clock"].map(|n| sketch.0.intern(n, Owner::Dependency));
    sketch.calls(root, &[apply, apply]);
    sketch.calls(apply, &[cycle, callback]);
    sketch.calls(cycle, &[apply]);
    sketch.analyzed(
        callback,
        vec![],
        vec![Edge {
            site: Some(site(8, 5)),
            ..call(clock)
        }],
    );
    sketch.analyzed(
        clock,
        vec![observe(Fact::Service(Service::Clock), "now")],
        vec![],
    );
    sketch.root(
        "crate::root",
        contract(&[], AllocationPolicy::GuardedNone),
        root,
    );

    let reports = sketch.check();
    let evidence = reports[0].findings()[0].evidence();
    assert_eq!(evidence.sources().get(), 1);
    let witness = &evidence.witnesses()[0];
    assert_eq!(callees(witness), ["apply", "callback", "clock"]);
    assert_eq!(witness.place, 2);
    assert_eq!(witness.at_place(), ("clock", Some(&site(8, 5).location)));
}

#[test]
fn repeated_places_take_the_shortest_complete_route() {
    let mut sketch = Sketch::default();
    let [root, a, b] = ["root", "helper<A>", "helper<B>"].map(|n| sketch.node(n));
    let [far, near, now] = ["far", "near", "now"].map(|n| sketch.0.intern(n, Owner::Dependency));
    sketch.calls(root, &[a, b]);
    let invoke = |callee| Edge {
        site: Some(site(12, 2)),
        ..call(callee)
    };
    sketch.analyzed(a, vec![], vec![invoke(far)]);
    sketch.analyzed(b, vec![], vec![invoke(near), invoke(near)]);
    sketch.calls(far, &[far, near]);
    sketch.calls(near, &[far, now]);
    sketch.analyzed(now, vec![clock("read")], vec![]);
    sketch.root(
        "crate::root",
        contract(&[], AllocationPolicy::GuardedNone),
        root,
    );

    let reports = sketch.check();
    let finding = &reports[0].findings()[0];
    assert_eq!(finding.sources().get(), 1);
    assert_eq!(
        callees(&finding.witnesses()[0]),
        ["helper<B>", "near", "now"]
    );
}

#[test]
fn a_normal_drop_wins_a_tie_in_either_order() {
    for reverse in [false, true] {
        let mut sketch = Sketch::default();
        let root = sketch.node("draw");
        let sink = sketch.0.intern("drop of Guard", Owner::Dependency);
        let mut edges = [EdgePath::Cleanup, EdgePath::Normal].map(|path| Edge {
            callee: sink,
            kind: EdgeKind::Drop,
            path,
            site: Some(site(13, 1)),
        });
        if reverse {
            edges.reverse();
        }
        sketch.analyzed(root, vec![], edges.into());
        sketch.analyzed(sink, vec![clock("now")], vec![]);
        sketch.root(
            "crate::draw",
            contract(&[], AllocationPolicy::GuardedNone),
            root,
        );
        let reports = sketch.check();
        let finding = &reports[0].findings()[0];
        assert_eq!(finding.sources().get(), 1);
        assert_eq!(finding.witnesses()[0].steps[0].path, EdgePath::Normal);
    }
}

#[test]
fn distinct_calls_to_one_operation_all_have_paths() {
    let mut sketch = Sketch::default();
    let root = sketch.node("root");
    let sink = sketch.0.intern("dependency", Owner::Dependency);
    let edges = (1..=40)
        .map(|line| Edge {
            site: Some(site(line, 1)),
            ..call(sink)
        })
        .collect();
    sketch.analyzed(root, vec![], edges);
    sketch.analyzed(
        sink,
        vec![
            clock("read"),
            clock("read again"),
            observe(Fact::MayExhaust, "abort"),
        ],
        vec![],
    );
    sketch.root(
        "crate::root",
        contract(&[], AllocationPolicy::GuardedNone),
        root,
    );
    let reports = sketch.check();
    for evidence in [
        reports[0].findings()[0].evidence(),
        reports[0].exhaustion().unwrap(),
    ] {
        let wire = to_value(evidence).unwrap();
        assert_eq!(wire["sources"], 40);
        assert_eq!(wire["omitted"], 0);
        assert_eq!(wire["witnesses"][15]["steps"][0]["site"]["line"], 16);
        assert_eq!(wire["witnesses"][39]["steps"][0]["site"]["line"], 40);
    }
}

#[test]
fn unreachable_sinks_do_not_affect_a_root() {
    let mut sketch = Sketch::default();
    let [draw, shade, caller, sink] = ["draw", "shade", "caller", "sink"].map(|l| sketch.node(l));
    sketch.calls(draw, &[shade]);
    sketch.calls(shade, &[]);
    // this caller reaches the helper of the root, which must not lead facts back down
    sketch.calls(caller, &[shade, sink]);
    sketch.describe(
        sink,
        NodeBody::Opaque {
            known: vec![clock("now"), observe(Fact::MayAllocate, "grow")],
            missing: POINTER_CALL,
        },
    );
    sketch.root(
        "crate::draw",
        contract(&[], AllocationPolicy::GuardedNone),
        draw,
    );

    let reports = sketch.check();
    assert_eq!(reports[0].verdict(), Verdict::Pass);
    assert_eq!(reports[0].inferred(), &Default::default());
    assert!(reports[0].rule_hits().is_empty());
}

#[test]
fn roots_with_a_shared_helper_are_judged_separately() {
    let mut sketch = Sketch::default();
    let helper = sketch.node("helper");
    let extra = sketch.node("extra");
    let facts = vec![clock("now"), observe(Fact::MayAllocate, "grow")];
    sketch.analyzed(helper, facts, Vec::new());
    let file = observe(Fact::Service(Service::Fs), "read");
    sketch.analyzed(extra, vec![file], Vec::new());

    let policies = [
        (
            contract(&[], AllocationPolicy::GuardedNone),
            vec!["BL101", "BL102"],
        ),
        (
            contract(&[Service::Clock], AllocationPolicy::GuardedNone),
            vec!["BL102"],
        ),
        (
            contract(&[Service::Clock], limited(Some(4), Some(4096))),
            vec![],
        ),
        (
            contract(&[Service::Clock], limited(Some(4), Some(0))),
            vec!["BL102"],
        ),
        (
            contract(&[Service::Clock], AllocationPolicy::Unlimited),
            vec![],
        ),
        (
            contract(&[Service::Fs], AllocationPolicy::Unlimited),
            vec!["BL101"],
        ),
    ];
    for (n, (contract, _)) in policies.iter().enumerate() {
        let entry = sketch.node("entry");
        sketch.calls(entry, &[helper]);
        sketch.root(&format!("crate::root{n}"), contract.clone(), entry);
    }
    let both = sketch.node("entry");
    sketch.calls(both, &[helper, extra]);
    let policy = contract(&[Service::Clock], AllocationPolicy::Unlimited);
    sketch.root("crate::both", policy, both);

    let reports = sketch.check();
    let (last, others) = reports.split_last().unwrap();
    for (report, (_, expected)) in others.iter().zip(&policies) {
        let found = codes(report)
            .into_iter()
            .map(DiagnosticCode::as_str)
            .collect::<Vec<_>>();
        assert_eq!(&found, expected, "{}", report.path());
        assert!(report.inferred().may_allocate);
        assert!(!report.inferred().effects.contains(Service::Fs));
    }
    assert_eq!(
        last.findings()[0].violation(),
        Violation::ForbiddenService {
            service: Service::Fs
        }
    );
}

#[test]
fn nodes_with_the_same_label_stay_distinct() {
    let mut sketch = Sketch::default();
    // two instances of one generic, where only the second reads the clock
    let [clean, dirty] = [(); 2].map(|()| sketch.node("sample"));
    let [first, second] = [(); 2].map(|()| sketch.node("draw"));
    sketch.calls(clean, &[]);
    sketch.analyzed(dirty, vec![clock("now")], Vec::new());
    sketch.calls(first, &[clean]);
    sketch.calls(second, &[clean, dirty]);
    let policy = contract(&[], AllocationPolicy::GuardedNone);
    sketch.root("crate::first", policy.clone(), first);
    sketch.root("crate::second", policy, second);

    let reports = sketch.check();
    assert_eq!(reports[0].verdict(), Verdict::Pass);
    assert_eq!(codes(&reports[1]), [DiagnosticCode::ForbiddenService]);
    assert_eq!(
        callees(&reports[1].findings()[0].witnesses()[0]),
        ["sample"]
    );
}

#[test]
fn known_violations_and_missing_facts_are_all_reported() {
    let mut sketch = Sketch::default();
    let [draw, foreign] = ["draw", "read_file"].map(|l| sketch.node(l));
    let assembly = unknown(UnknownReason::InlineAssembly, UnknownDimension::Effects);
    let body = vec![
        observe(Fact::Unknown(assembly), "asm!"),
        observe(Fact::Unknown(POINTER_CALL), "call through fn()"),
        observe(Fact::MayAllocate, "grow"),
        clock("now"),
    ];
    sketch.analyzed(draw, body, vec![call(foreign)]);
    let raw = unknown(UnknownReason::RawFfi, UnknownDimension::All);
    sketch.describe(
        foreign,
        NodeBody::Opaque {
            known: vec![observe(Fact::Service(Service::Fs), "read_file")],
            missing: raw,
        },
    );
    sketch.root(
        "crate::draw",
        contract(&[], AllocationPolicy::GuardedNone),
        draw,
    );

    let reports = sketch.check();
    let violations = reports[0]
        .findings()
        .iter()
        .map(|finding| finding.violation())
        .collect::<Vec<_>>();
    assert_eq!(
        violations,
        [
            Violation::ForbiddenService {
                service: Service::Fs
            },
            Violation::ForbiddenService {
                service: Service::Clock
            },
            Violation::PotentialAllocation {},
            Violation::Unknown {
                unknown: POINTER_CALL
            },
            Violation::Unknown { unknown: raw },
            Violation::Unknown { unknown: assembly },
        ]
    );
    assert_eq!(
        codes(&reports[0])[3..],
        [
            DiagnosticCode::UnresolvedCall,
            DiagnosticCode::UnresolvedCall,
            DiagnosticCode::UnsupportedForm
        ]
    );
}

#[test]
fn a_missing_allocation_fact_only_matters_when_the_checker_enforces_the_limit() {
    let missing = unknown(
        UnknownReason::UnmodeledIntrinsic,
        UnknownDimension::Allocation,
    );
    let cases = [
        (AllocationPolicy::Unlimited, Verdict::Pass),
        (limited(Some(1), None), Verdict::Pass),
        (limited(None, Some(64)), Verdict::Pass),
        (limited(Some(1), Some(64)), Verdict::Pass),
        (limited(Some(0), None), Verdict::Fail),
        (limited(None, Some(0)), Verdict::Fail),
        (limited(Some(1), Some(0)), Verdict::Fail),
        (AllocationPolicy::GuardedNone, Verdict::Fail),
        (AllocationPolicy::None, Verdict::Fail),
        (AllocationPolicy::Requests(0), Verdict::Fail),
        (AllocationPolicy::Requests(1), Verdict::Fail),
    ];

    let mut sketch = Sketch::default();
    let draw = sketch.node("draw");
    let gap = observe(Fact::Unknown(missing), "intrinsic");
    sketch.analyzed(draw, vec![gap], Vec::new());
    for (n, (allocation, _)) in cases.into_iter().enumerate() {
        sketch.root(&format!("crate::root{n}"), contract(&[], allocation), draw);
    }

    let reports = sketch.check();
    for (report, (allocation, verdict)) in reports.iter().zip(cases) {
        assert_eq!(report.verdict(), verdict, "{allocation:?}");
        assert_eq!(report.inferred().unknowns, BTreeSet::from([missing]));
    }
}

#[test]
fn waiting_only_matters_when_a_contract_forbids_it() {
    let unreviewed = unknown(UnknownReason::OpaqueDependency, UnknownDimension::Waiting);
    let leaf = |id: &str, waiting| {
        NodeBody::Reviewed(ReviewedLeaf {
            rule: rule(id),
            services: ServiceSet::default(),
            may_allocate: false,
            may_exhaust: false,
            waiting,
            variation: Variation::Never,
        })
    };
    let cases = [
        ("wake", Waiting::Never, None),
        ("lock", Waiting::Possible, Some(Violation::PotentialWait {})),
        (
            "arguments",
            Waiting::Unreviewed,
            Some(Violation::Unknown {
                unknown: unreviewed,
            }),
        ),
    ];

    let mut sketch = Sketch::default();
    for (name, waiting, _) in cases {
        let entry = sketch.node(name);
        let operation = sketch
            .0
            .intern(format!("std::{name}"), Owner::StandardLibrary);
        sketch.calls(entry, &[operation]);
        sketch.describe(operation, leaf("support::lock", waiting));
        let open = contract(&[], AllocationPolicy::GuardedNone);
        sketch.root(&format!("crate::{name}"), open.clone(), entry);
        let strict = Contract {
            no_block: true,
            ..open
        };
        sketch.root(&format!("crate::{name}_strict"), strict, entry);
    }

    let reports = sketch.check();
    for (pair, (name, waiting, violation)) in reports.chunks(2).zip(cases) {
        assert_eq!(pair[0].verdict(), Verdict::Pass, "{name}");
        let found = pair[1].findings().iter().map(|finding| finding.violation());
        assert_eq!(found.collect::<Vec<_>>(), Vec::from_iter(violation));
        // the facts are the same, whether or not the contract depends on them
        for report in pair {
            let inferred = report.inferred();
            assert_eq!(inferred.may_wait, waiting == Waiting::Possible, "{name}");
            let is_missing = inferred.unknowns.contains(&unreviewed);
            assert_eq!(is_missing, waiting == Waiting::Unreviewed, "{name}");
        }
    }
}

#[test]
fn variation_only_matters_when_a_contract_forbids_it() {
    let unreviewed = unknown(UnknownReason::OpaqueDependency, UnknownDimension::Variation);
    let leaf = |variation| {
        NodeBody::Reviewed(ReviewedLeaf {
            rule: rule("support::memory-intrinsic"),
            services: ServiceSet::default(),
            may_allocate: false,
            may_exhaust: false,
            waiting: Waiting::Never,
            variation,
        })
    };
    let cases = [
        ("size_of", Variation::Never, None),
        (
            "atomic_load",
            Variation::Possible,
            Some(Violation::PotentialVariation {}),
        ),
        (
            "raw_eq",
            Variation::Unreviewed,
            Some(Violation::Unknown {
                unknown: unreviewed,
            }),
        ),
    ];

    let mut sketch = Sketch::default();
    for (name, variation, _) in cases {
        let entry = sketch.node(name);
        let operation = sketch
            .0
            .intern(format!("core::{name}"), Owner::StandardLibrary);
        sketch.calls(entry, &[operation]);
        sketch.describe(operation, leaf(variation));
        let open = contract(&[], AllocationPolicy::GuardedNone);
        sketch.root(&format!("crate::{name}"), open.clone(), entry);
        let strict = Contract {
            deterministic: true,
            ..open.clone()
        };
        sketch.root(&format!("crate::{name}_strict"), strict, entry);
        // the other clause never judges this fact
        let waits = Contract {
            no_block: true,
            ..open
        };
        sketch.root(&format!("crate::{name}_no_block"), waits, entry);
    }

    let reports = sketch.check();
    for (reports, (name, variation, violation)) in reports.chunks(3).zip(cases) {
        assert_eq!(reports[0].verdict(), Verdict::Pass, "{name}");
        assert_eq!(reports[2].verdict(), Verdict::Pass, "{name}");
        let found = reports[1].findings().iter().map(|found| found.violation());
        assert_eq!(found.collect::<Vec<_>>(), Vec::from_iter(violation));
        for report in reports {
            let inferred = report.inferred();
            let is_possible = variation == Variation::Possible;
            assert_eq!(inferred.may_vary, is_possible, "{name}");
            let is_missing = inferred.unknowns.contains(&unreviewed);
            assert_eq!(is_missing, variation == Variation::Unreviewed, "{name}");
        }
    }
}

#[test]
fn unexpanded_and_unsupported_nodes_fail_without_any_limit() {
    let mut sketch = Sketch::default();
    let [draw, capped, stream] = ["draw", "capped", "stream"].map(|l| sketch.node(l));
    let cap = unknown(UnknownReason::ExpansionCap, UnknownDimension::All);
    let unsupported = unknown(UnknownReason::UnsupportedRoot, UnknownDimension::All);
    sketch.calls(draw, &[capped]);
    for (node, missing) in [(capped, cap), (stream, unsupported)] {
        let known = Vec::new();
        sketch.describe(node, NodeBody::Opaque { known, missing });
    }
    let everything = contract(&Service::ALL, AllocationPolicy::Unlimited);
    sketch.root("crate::draw", everything.clone(), draw);
    sketch.root("crate::stream", everything, stream);

    let reports = sketch.check();
    assert_eq!(codes(&reports[0]), [DiagnosticCode::UnresolvedCall]);
    assert_eq!(codes(&reports[1]), [DiagnosticCode::UnsupportedForm]);
    let witness = |report: usize| &reports[report].findings()[0].witnesses()[0];
    assert_eq!(callees(witness(0)), ["capped"]);
    assert_eq!(witness(0).operation, "capped");
    assert!(witness(1).steps.is_empty());
    assert_eq!(witness(1).operation, "stream");
}

#[test]
fn a_graph_without_roots_has_no_reports() {
    assert_eq!(Sketch::default().check(), []);

    let mut sketch = Sketch::default();
    let sink = sketch.node("sink");
    sketch.analyzed(sink, vec![clock("now")], Vec::new());
    assert_eq!(sketch.check(), []);
}

#[test]
fn a_cycle_through_every_instance_needs_no_deep_stack() {
    let mut sketch = Sketch::default();
    let nodes = (0..50_000).map(|_| sketch.node("step")).collect::<Vec<_>>();
    for pair in nodes.windows(2) {
        sketch.calls(pair[0], &[pair[1]]);
    }
    let last = *nodes.last().unwrap();
    sketch.analyzed(last, vec![clock("now")], vec![call(nodes[0])]);
    let policy = contract(&[], AllocationPolicy::GuardedNone);
    sketch.root("crate::first", policy.clone(), nodes[0]);
    sketch.root("crate::last", policy, last);

    let reports = sketch.check();
    let found = reports
        .iter()
        .map(|report| lengths(report.findings()[0].witnesses()))
        .collect::<Vec<_>>();
    assert_eq!(found, [[49_999], [0]]);
}

#[test]
fn the_golden_report_is_reproduced() {
    let mut sketch = Sketch::default();
    let [draw, shade, copy] = [
        "frame_demo::draw",
        "frame_demo::shade",
        "frame_demo::copy_frame",
    ]
    .map(|l| sketch.node(l));
    let pointer = Observation {
        site: Some(site(14, 17)),
        ..observe(Fact::Unknown(POINTER_CALL), "call through fn(u8) -> u8")
    };
    let shading = Edge {
        site: Some(site(13, 17)),
        ..call(shade)
    };
    sketch.analyzed(draw, vec![pointer], vec![shading]);
    let now = Observation {
        site: Some(site(20, 5)),
        ..clock("std::time::Instant::now")
    };
    sketch.analyzed(shade, vec![now], Vec::new());
    let growth = Observation {
        rule: Some(rule("alloc::slice-to-vec")),
        ..observe(Fact::MayAllocate, "<[u8]>::to_vec")
    };
    let exhausted = sketch
        .0
        .intern("alloc::raw_vec::handle_error", Owner::StandardLibrary);
    sketch.analyzed(copy, vec![growth], vec![call(exhausted)]);
    sketch.describe(
        exhausted,
        NodeBody::Reviewed(ReviewedLeaf {
            rule: rule("support::storage-exhaustion"),
            services: ServiceSet::default(),
            may_allocate: false,
            may_exhaust: true,
            waiting: Waiting::Never,
            variation: Variation::Never,
        }),
    );
    let mut guarded = contract(&[], AllocationPolicy::GuardedNone);
    guarded.stack = Some(512);
    guarded.no_panic = Some(PanicMode::IfValid);
    guarded.conditions = Conditions::WithSource(
        Predicates::Both("n > 0".parse().unwrap(), "| r | r == n".parse().unwrap()).into(),
    );
    sketch.root("crate::draw", guarded, draw);
    let budget = contract(&[], limited(Some(4), Some(4096)));
    sketch.root("crate::copy_frame", budget, copy);

    let original: Value = from_str(GOLDEN).unwrap();
    // the size is a claim about the driver run, which this sketch does not repeat
    let size = from_value::<DriverReport>(original.clone()).unwrap().size();
    let report = driver_report(sketch.check(), size);
    assert_eq!(to_value(report).unwrap(), original);
}

/// Lists every variant of an enum, and does not compile when one is missing
macro_rules! every {
    ($name:ident: $($variant:ident),+ $(,)?) => {{
        let _ = |value: $name| match value {
            $($name::$variant => (),)+
        };
        [$($name::$variant),+]
    }};
}

/// The proofs of the analysis assume that these derived orders are total, and that only equal
/// values compare as equal
#[test]
fn derived_orders_are_lawful() {
    fn check<T: Ord + Copy + Debug>(values: &[T]) {
        for (i, a) in values.iter().enumerate() {
            for (k, b) in values.iter().enumerate() {
                assert_eq!(a == b, i == k, "{a:?} {b:?}");
                assert_eq!(a.cmp(b) == Ordering::Equal, i == k, "{a:?} {b:?}");
                assert_eq!(a.partial_cmp(b), Some(a.cmp(b)), "{a:?} {b:?}");
                assert_eq!(a.cmp(b), b.cmp(a).reverse(), "{a:?} {b:?}");
                for c in values {
                    let is_ordered = a <= b && b <= c;
                    assert!(!is_ordered || a <= c, "{a:?} {b:?} {c:?}");
                }
            }
        }
    }

    let dimensions = every!(UnknownDimension: Effects, Allocation, Waiting, Variation, All);
    let reasons = every!(UnknownReason:
        FunctionPointer, DynamicDispatch, RawFfi, OpaqueDependency, UnresolvedGeneric, HandedOver,
        UnmodeledIntrinsic, InlinedCallLoss, ExpansionCap, MissingDropGlue, InlineAssembly,
        UnsupportedShim, Coroutine, TaskSpawn, TlsInit, UnsupportedOperation, UnsupportedRoot,
    );
    let unknowns = reasons
        .iter()
        .flat_map(|reason| dimensions.map(|dimension| unknown(*reason, dimension)))
        .collect::<Vec<_>>();
    let violations = every!(Service: Fs, Net, Stdio, Clock, Env, Process)
        .into_iter()
        .map(|service| Violation::ForbiddenService { service })
        .chain([
            Violation::PotentialAllocation {},
            Violation::PotentialWait {},
            Violation::PotentialVariation {},
        ])
        .chain(
            unknowns
                .iter()
                .map(|unknown| Violation::Unknown { unknown: *unknown }),
        )
        .collect::<Vec<_>>();

    assert_eq!((unknowns.len(), violations.len()), (85, 94));
    check(&unknowns);
    check(&violations);
}

/// Small deterministic generator (SplitMix64), so a failure always repeats
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^= value >> 31;

        (value % limit as u64) as usize
    }

    fn pick<T: Copy>(&mut self, values: &[T]) -> T {
        values[self.below(values.len())]
    }

    fn site(&mut self) -> Option<Site> {
        (self.below(3) > 0).then(|| site(self.below(90) as u32 + 1, self.below(9) as u32 + 1))
    }

    fn unknown(&mut self) -> Unknown {
        unknown(
            self.pick(&[
                UnknownReason::FunctionPointer,
                UnknownReason::ExpansionCap,
                UnknownReason::InlineAssembly,
            ]),
            self.pick(&[
                UnknownDimension::Effects,
                UnknownDimension::Allocation,
                UnknownDimension::Waiting,
                UnknownDimension::Variation,
                UnknownDimension::All,
            ]),
        )
    }

    fn rule(&mut self) -> RuleId {
        rule(self.pick(&["clock::instant-now", "fs::read", "alloc::box-new"]))
    }

    fn observations(&mut self) -> Vec<Observation> {
        // most nodes stay clean so that passing roots remain common
        let count = self.pick(&[0, 0, 0, 1, 1, 2, 4]);
        (0..count)
            .map(|_| Observation {
                fact: match self.below(8) {
                    0 => Fact::Service(self.pick(&Service::ALL)),
                    1 => Fact::MayAllocate,
                    2 => Fact::MayExhaust,
                    3 => Fact::MayWait,
                    4 => Fact::MayCopy,
                    5 => Fact::NewBudget,
                    6 => Fact::MayVary,
                    _ => Fact::Unknown(self.unknown()),
                },
                rule: (self.below(2) == 0).then(|| self.rule()),
                // practically unique, which lets the test notice a source that is shown twice
                operation: format!("operation {}", self.below(usize::MAX)),
                site: self.site(),
            })
            .collect()
    }

    fn contract(&mut self) -> Contract {
        let services = Service::ALL.into_iter().filter(|_| self.below(3) > 0);
        let effects = services.collect();
        let allocation = self.pick(&[
            AllocationPolicy::Unlimited,
            AllocationPolicy::GuardedNone,
            AllocationPolicy::None,
            AllocationPolicy::Requests(0),
            AllocationPolicy::Requests(1),
            limited(Some(2), None),
            limited(Some(0), Some(8)),
        ]);

        Contract {
            conditions: Default::default(),
            copies: self.pick(&[None, Some(0), Some(2)]),
            steps: self.below(2) == 0,
            no_block: self.below(2) == 0,
            deterministic: self.below(2) == 0,
            stack: None,
            no_panic: None,
            effects,
            allocation,
        }
    }

    fn graph(&mut self) -> Graph {
        let mut sketch = Sketch::default();
        let mut locals = Vec::new();
        let nodes = (0..=self.below(9))
            .map(|i| {
                let local = i == 0 || self.below(2) == 0;
                let owner = if local {
                    Owner::Local
                } else {
                    Owner::Dependency
                };
                let node = sketch
                    .0
                    .intern(self.pick(&["draw", "shade", "load"]), owner);
                if local {
                    locals.push(node);
                }
                node
            })
            .collect::<Vec<_>>();
        for node in &nodes {
            let body = match self.below(8) {
                0 => NodeBody::Reviewed(ReviewedLeaf {
                    rule: self.rule(),
                    services: self.contract().effects,
                    may_allocate: self.below(2) == 0,
                    may_exhaust: self.below(3) == 0,
                    waiting: self.pick(&[Waiting::Never, Waiting::Possible, Waiting::Unreviewed]),
                    variation: self.pick(&[
                        Variation::Never,
                        Variation::Possible,
                        Variation::Unreviewed,
                    ]),
                }),
                1 => NodeBody::Opaque {
                    known: self.observations(),
                    missing: self.unknown(),
                },
                _ => NodeBody::Analyzed {
                    observations: self.observations(),
                    edges: (0..self.below(4))
                        .map(|_| Edge {
                            callee: self.pick(&nodes),
                            kind: self.pick(&[EdgeKind::Call, EdgeKind::TailCall, EdgeKind::Drop]),
                            path: self.pick(&[EdgePath::Normal, EdgePath::Cleanup]),
                            site: self.site(),
                        })
                        .collect(),
                },
            };
            sketch.describe(*node, body);
        }
        for n in 0..=self.below(3) {
            let (contract, entry) = (self.contract(), self.pick(&locals));
            sketch.root(&format!("crate::root{n}"), contract, entry);
        }

        sketch.0.finish().unwrap()
    }
}

#[test]
fn generated_graphs_agree_with_the_reference() {
    let mut random = Random(2026);
    let mut passed = 0;
    let mut many_places = 0;
    let mut distant = 0;
    let mut exhausted = 0;
    let mut beyond_limits = 0;
    let mut beyond_requests = 0;
    let mut seen = BTreeSet::new();
    for _ in 0..5_000 {
        for report in check(&random.graph()) {
            passed += usize::from(report.verdict() == Verdict::Pass);
            seen.extend(codes(&report));
            let is_noted = report.exhaustion().is_some();
            exhausted += usize::from(is_noted && report.verdict() == Verdict::Pass);
            let limits = report.limit_places();
            beyond_limits += usize::from(limits.copies.is_some() && limits.budgets.is_some());
            beyond_requests += usize::from(limits.requests.is_some());
            for finding in report.findings() {
                many_places += usize::from(finding.sources().get() > 3);
                distant += usize::from(lengths(finding.witnesses()).iter().any(|len| *len > 2));
            }
        }
    }

    // agreement means little if the generator stops producing these cases
    assert!(
        passed > 100
            && many_places > 100
            && distant > 100
            && exhausted > 100
            && beyond_limits > 100
            && beyond_requests > 100,
        "{passed} {many_places} {distant} {exhausted} {beyond_limits} {beyond_requests}"
    );
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        [
            DiagnosticCode::ForbiddenService,
            DiagnosticCode::PotentialAllocation,
            DiagnosticCode::PotentialWait,
            DiagnosticCode::PotentialVariation,
            DiagnosticCode::UnresolvedCall,
            DiagnosticCode::UnsupportedForm
        ]
    );
}

#[test]
fn a_cleanup_shortcut_does_not_replace_the_direct_explanation() {
    let mut sketch = Sketch::default();
    let root = sketch.node("root");
    let [outer, inner, sink] =
        ["outer", "inner", "sink"].map(|name| sketch.0.intern(name, Owner::Dependency));
    sketch.analyzed(
        root,
        vec![],
        vec![Edge {
            site: Some(site(9, 4)),
            ..call(outer)
        }],
    );
    sketch.analyzed(
        outer,
        vec![],
        vec![
            Edge {
                path: EdgePath::Cleanup,
                ..call(sink)
            },
            call(inner),
        ],
    );
    sketch.calls(inner, &[sink]);
    sketch.analyzed(sink, vec![clock("read")], vec![]);
    sketch.root(
        "crate::draw",
        contract(&[], AllocationPolicy::GuardedNone),
        root,
    );
    let graph = sketch.0.finish().unwrap();
    let original = analyze(&graph);
    let reports = explain(&graph, &Default::default());
    assert_eq!(original[0].verdict(), reports[0].verdict());
    assert_eq!(
        callees(&original[0].findings()[0].witnesses()[0]),
        ["outer", "sink"]
    );
    assert_eq!(
        to_value(reports[0].findings()[0].evidence()).unwrap(),
        serde_json::json!({
            "sources":1, "omitted":0, "witnesses":[{
                "place":0, "operation":"read", "site":null, "rule":"clock::instant-now",
                "steps":[
                    {"callee":"outer","owner":"dependency","kind":"call","path":"normal","site":{"file":"src/main.rs","line":9,"column":4}},
                    {"callee":"inner","owner":"dependency","kind":"call","path":"normal","site":null},
                    {"callee":"sink","owner":"dependency","kind":"call","path":"normal","site":null}
                ]
            }]
        })
    );
}
