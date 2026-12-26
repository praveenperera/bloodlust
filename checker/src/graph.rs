//! Owned call graph handed from the compiler driver to the analysis
//!
//! The driver interns one node per resolved function instance, then describes it exactly once. A
//! node without a description cannot reach the analysis

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::{NonZeroU32, NonZeroU64},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    policy::{Contract, RootPath, RuleId, Service, ServiceSet},
    report::{
        DiagnosticCode, Evidence, Finding, Inferred, MAX_WITNESSES, RootReport, Violation, Witness,
        WitnessStep,
    },
};

/// Largest number of instances the driver expands in one run
pub const MAX_INSTANCES: usize = 50_000;

/// Largest number of edges the driver records in one run
pub const MAX_EDGES: usize = 250_000;

/// Position in a source file, counted from one
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceLocation {
    /// File as named by the compiler
    pub file: String,
    /// Line number
    pub line: NonZeroU32,
    /// Column number
    pub column: NonZeroU32,
}

/// Dimension that a missing fact can affect
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnknownDimension {
    /// Only services
    Effects,
    /// Only allocation
    Allocation,
    /// Services and allocation
    Both,
}

/// Why a fact could not be established
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnknownReason {
    /// Call through a function pointer
    FunctionPointer,
    /// Call through a trait object
    DynamicDispatch,
    /// Foreign function without a rule
    RawFfi,
    /// Dependency body that is neither available nor covered by a rule
    OpaqueDependency,
    /// Type parameter left unresolved at the call
    UnresolvedGeneric,
    /// Compiler intrinsic without a rule
    UnmodeledIntrinsic,
    /// Inlining removed a call that classification needed
    InlinedCallLoss,
    /// Expansion stopped at [`MAX_INSTANCES`] or [`MAX_EDGES`]
    ExpansionCap,
    /// Destructor that could not be resolved
    MissingDropGlue,
    /// Inline or global assembly
    InlineAssembly,
    /// Compiler-generated shim outside the supported set
    UnsupportedShim,
    /// Async or generator execution
    Coroutine,
    /// Work started on another thread or task
    TaskSpawn,
    /// Lazy thread-local initialization
    TlsInit,
    /// Native operation or compiler form outside the supported set
    UnsupportedOperation,
    /// Contract on an item that cannot be a root
    UnsupportedRoot,
}

impl UnknownReason {
    /// Returns whether the fact is unresolved (`BL201`) or the form is unsupported (`BL202`)
    pub const fn code(self) -> DiagnosticCode {
        match self {
            Self::FunctionPointer
            | Self::DynamicDispatch
            | Self::RawFfi
            | Self::OpaqueDependency
            | Self::UnresolvedGeneric
            | Self::UnmodeledIntrinsic
            | Self::InlinedCallLoss
            | Self::ExpansionCap
            | Self::MissingDropGlue => DiagnosticCode::UnresolvedCall,
            Self::InlineAssembly
            | Self::UnsupportedShim
            | Self::Coroutine
            | Self::TaskSpawn
            | Self::TlsInit
            | Self::UnsupportedOperation
            | Self::UnsupportedRoot => DiagnosticCode::UnsupportedForm,
        }
    }
}

/// Fact that is missing, and what its absence can hide
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unknown {
    /// Why the fact is missing
    pub reason: UnknownReason,
    /// Dimension it can affect
    pub dimension: UnknownDimension,
}

/// Fact established at one place in a body
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fact {
    /// The operation can use a service
    Service(Service),
    /// The operation can request heap storage
    MayAllocate,
    /// The operation ends in the allocation error handler when an allocator has no storage left
    ///
    /// It holds for every allocator, so it says nothing about the heap
    MayExhaust,
    /// The operation can do something that was not established
    Unknown(Unknown),
}

/// Fact together with its evidence
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// What was established
    pub fact: Fact,
    /// Rule that classified the operation, when one did
    pub rule: Option<RuleId>,
    /// Operation as shown to a user, such as `std::time::Instant::now`
    pub operation: String,
    /// Where it happens, or `None` in generated code without a source position
    pub site: Option<SourceLocation>,
}

/// How control passes to a callee
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeKind {
    /// Ordinary call
    Call,
    /// Tail call
    TailCall,
    /// Destructor call
    Drop,
}

/// Whether an edge belongs to ordinary control flow
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EdgePath {
    /// Reached without unwinding
    Normal,
    /// Reached while unwinding
    Cleanup,
}

/// Resolved call from one instance to another
///
/// A call that does not resolve is an [`Observation`] with [`Fact::Unknown`], never an edge
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    /// Called instance
    pub callee: NodeId,
    /// How control passes to it
    pub kind: EdgeKind,
    /// Ordinary or cleanup path
    pub path: EdgePath,
    /// Call site, or `None` in generated code without a source position
    pub site: Option<SourceLocation>,
}

/// Facts of a reviewed operation, complete for both dimensions
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedLeaf {
    /// Rule that holds the review
    pub rule: RuleId,
    /// Every service the operation can use
    pub services: ServiceSet,
    /// Whether the operation can request heap storage
    pub may_allocate: bool,
    /// Whether the operation can end in the allocation error handler
    pub may_exhaust: bool,
}

/// How the behavior of an instance is known
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeBody {
    /// Every reachable operation of the body was visited
    Analyzed {
        /// Facts of the body itself, in visit order
        observations: Vec<Observation>,
        /// Resolved calls, in visit order
        edges: Vec<Edge>,
    },
    /// A rule describes the operation completely, so its body was not visited
    Reviewed(ReviewedLeaf),
    /// The body was not visited and no rule is complete
    Opaque {
        /// What is known in spite of the missing body, such as an effectful foreign call
        known: Vec<Observation>,
        /// Why the rest is missing
        missing: Unknown,
    },
}

/// Handle of an instance in the [`GraphBuilder`] that issued it
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(usize);

impl NodeId {
    /// Returns the position of the node in [`Graph::nodes`]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// Instance with a complete description
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Name for people only, which can repeat across instances
    pub label: String,
    /// How its behavior is known
    pub body: NodeBody,
}

impl Node {
    fn edges(&self) -> &[Edge] {
        match &self.body {
            NodeBody::Analyzed { edges, .. } => edges,
            NodeBody::Reviewed(_) | NodeBody::Opaque { .. } => &[],
        }
    }

    fn observations(&self) -> &[Observation] {
        match &self.body {
            NodeBody::Analyzed { observations, .. } => observations,
            NodeBody::Opaque { known, .. } => known,
            NodeBody::Reviewed(_) => &[],
        }
    }

    /// Lists every fact that the node itself establishes, in a stable order
    fn sources(&self) -> Vec<Source<'_>> {
        let mut sources = Vec::new();
        for observation in self.observations() {
            sources.push(Source {
                fact: observation.fact,
                rule: observation.rule.as_ref(),
                operation: &observation.operation,
                site: observation.site.as_ref(),
            });
        }

        match &self.body {
            NodeBody::Analyzed { .. } => {}
            NodeBody::Reviewed(leaf) => {
                for service in Service::ALL {
                    if leaf.services.contains(service) {
                        sources.push(self.as_source(Fact::Service(service), Some(&leaf.rule)));
                    }
                }
                if leaf.may_allocate {
                    sources.push(self.as_source(Fact::MayAllocate, Some(&leaf.rule)));
                }
                if leaf.may_exhaust {
                    sources.push(self.as_source(Fact::MayExhaust, Some(&leaf.rule)));
                }
            }
            NodeBody::Opaque { missing, .. } => {
                sources.push(self.as_source(Fact::Unknown(*missing), None));
            }
        }

        sources
    }

    /// Describes the node as the operation, whose call site is already the last step of a witness
    fn as_source<'a>(&'a self, fact: Fact, rule: Option<&'a RuleId>) -> Source<'a> {
        Source {
            fact,
            rule,
            operation: &self.label,
            site: None,
        }
    }

    /// Lists the rule of every observation, or of the review
    ///
    /// A review counts once however many facts it holds, including none
    fn rules(&self) -> impl Iterator<Item = &RuleId> {
        let review = match &self.body {
            NodeBody::Reviewed(leaf) => Some(&leaf.rule),
            NodeBody::Analyzed { .. } | NodeBody::Opaque { .. } => None,
        };

        self.observations()
            .iter()
            .filter_map(|observation| observation.rule.as_ref())
            .chain(review)
    }
}

/// Fact that a node establishes itself, borrowed with its evidence
struct Source<'a> {
    fact: Fact,
    rule: Option<&'a RuleId>,
    operation: &'a String,
    site: Option<&'a SourceLocation>,
}

/// Contract function where a check starts
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// Path from the crate root
    pub path: RootPath,
    /// Declared policy
    pub contract: Contract,
    /// Instance of the function
    pub entry: NodeId,
}

/// Graph in which every handle resolves and every node is described
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    nodes: Vec<Node>,
    roots: Vec<Root>,
}

impl Graph {
    /// Returns the nodes in interning order
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Returns the roots in discovery order, without repeated paths
    pub fn roots(&self) -> &[Root] {
        &self.roots
    }
}

/// Graph that breaks the agreement between the driver and the analysis
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GraphError {
    /// A node was interned but never described
    #[error("instance `{0}` was never described")]
    Undescribed(String),
    /// A node was described twice
    #[error("instance `{0}` was described more than once")]
    DescribedTwice(String),
    /// A handle belongs to another builder
    #[error("node {0} does not belong to this graph")]
    ForeignNode(usize),
    /// Two contract functions share a path
    #[error("root `{0}` was discovered more than once")]
    DuplicateRoot(RootPath),
}

/// Collects a graph while the driver walks compiler bodies
///
/// Intern an instance before walking it so that a recursive call finds the existing node
#[derive(Debug, Default)]
pub struct GraphBuilder {
    nodes: Vec<(String, Option<NodeBody>)>,
    roots: Vec<Root>,
}

impl GraphBuilder {
    /// Creates an empty builder
    pub const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            roots: Vec::new(),
        }
    }

    /// Reserves the node of an instance
    ///
    /// The caller owns the map from compiler instance to node. Labels are never compared
    pub fn intern(&mut self, label: impl Into<String>) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push((label.into(), None));

        id
    }

    /// Describes an interned instance
    ///
    /// # Errors
    ///
    /// Fails when the node is foreign or already described
    pub fn describe(&mut self, node: NodeId, body: NodeBody) -> Result<(), GraphError> {
        if node.0 >= self.nodes.len() {
            return Err(GraphError::ForeignNode(node.0));
        }
        let (label, slot) = &mut self.nodes[node.0];
        if slot.is_some() {
            return Err(GraphError::DescribedTwice(label.clone()));
        }
        *slot = Some(body);

        Ok(())
    }

    /// Adds a contract function
    pub fn add_root(&mut self, root: Root) {
        self.roots.push(root);
    }

    /// Checks the whole graph
    ///
    /// # Errors
    ///
    /// Fails on an undescribed node, a foreign handle or a repeated root path
    pub fn finish(self) -> Result<Graph, GraphError> {
        let mut nodes = Vec::new();
        for (label, body) in self.nodes {
            match body {
                Some(body) => nodes.push(Node { label, body }),
                None => return Err(GraphError::Undescribed(label)),
            }
        }

        for node in &nodes {
            for edge in node.edges() {
                if edge.callee.0 >= nodes.len() {
                    return Err(GraphError::ForeignNode(edge.callee.0));
                }
            }
        }
        for root in &self.roots {
            if root.entry.0 >= nodes.len() {
                return Err(GraphError::ForeignNode(root.entry.0));
            }
        }

        let mut paths = BTreeSet::new();
        for root in &self.roots {
            if !paths.insert(&root.path) {
                return Err(GraphError::DuplicateRoot(root.path.clone()));
            }
        }

        Ok(Graph {
            nodes,
            roots: self.roots,
        })
    }
}

/// Propagates facts to every root and judges each one against its contract
///
/// Reports follow the order of [`Graph::roots`], and the same graph always gives the same reports.
/// The number of sources of a finding counts operations, not calls or paths that lead to them
pub fn analyze(graph: &Graph) -> Vec<RootReport> {
    let summaries = propagate(&graph.nodes);

    let mut reports = Vec::new();
    for root in &graph.roots {
        reports.push(judge(&graph.nodes, root, &summaries[root.entry.0]));
    }

    reports
}

/// Computes everything that each node can do, itself or through its callees
///
/// A node is an instance with concrete types, so its summary does not depend on the caller and
/// every root can share it. Facts are only ever added, which ends the loop on a cycle too
fn propagate(nodes: &[Node]) -> Vec<Inferred> {
    let callers = callers(nodes);

    let mut summaries = Vec::new();
    let mut queue = VecDeque::new();
    for (index, node) in nodes.iter().enumerate() {
        summaries.push(local_facts(node));
        queue.push_back(index);
    }
    let mut is_queued = vec![true; nodes.len()];

    while let Some(callee) = queue.pop_front() {
        is_queued[callee] = false;
        let summary = summaries[callee].clone();
        for &caller in &callers[callee] {
            let has_grown = absorb(&mut summaries[caller], &summary);
            if has_grown && !is_queued[caller] {
                is_queued[caller] = true;
                queue.push_back(caller);
            }
        }
    }

    summaries
}

/// Lists the callers of each node, once for every edge
fn callers(nodes: &[Node]) -> Vec<Vec<usize>> {
    let mut callers = vec![Vec::new(); nodes.len()];
    for (caller, node) in nodes.iter().enumerate() {
        for edge in node.edges() {
            callers[edge.callee.0].push(caller);
        }
    }

    callers
}

fn local_facts(node: &Node) -> Inferred {
    let mut facts = Inferred {
        effects: ServiceSet::EMPTY,
        may_allocate: false,
        unknowns: BTreeSet::new(),
    };
    let sources = node.sources();
    for source in &sources {
        match source.fact {
            Fact::Service(service) => {
                facts.effects.insert(service);
            }
            Fact::MayAllocate => facts.may_allocate = true,
            // no contract depends on it, so `judge` looks for it from each root instead
            Fact::MayExhaust => {}
            Fact::Unknown(unknown) => {
                facts.unknowns.insert(unknown);
            }
        }
    }

    facts
}

/// Adds the facts of a callee to its caller and returns whether any was new
fn absorb(caller: &mut Inferred, callee: &Inferred) -> bool {
    let effects = caller.effects.union(callee.effects);
    let may_allocate = caller.may_allocate || callee.may_allocate;

    let mut has_grown = effects != caller.effects || may_allocate != caller.may_allocate;
    caller.effects = effects;
    caller.may_allocate = may_allocate;
    let unknowns = callee.unknowns.iter();
    for unknown in unknowns {
        if caller.unknowns.insert(*unknown) {
            has_grown = true;
        }
    }

    has_grown
}

fn judge(nodes: &[Node], root: &Root, inferred: &Inferred) -> RootReport {
    let reach = Reach::from_entry(nodes, root.entry);
    let inferred = inferred.clone();
    let violations = Violation::all(root.contract, &inferred);
    let listed = violations.iter();

    let mut findings = Vec::new();
    for violation in listed {
        findings.push(reach.finding(*violation));
    }
    let exhaustion = reach.evidence(Fact::MayExhaust);

    RootReport::new(
        root.path.clone(),
        root.contract,
        inferred,
        reach.rule_hits(),
        findings,
        exhaustion,
    )
    .expect("there is one finding for each violation of the same facts")
}

/// Everything one root reaches, in breadth-first order
struct Reach<'a> {
    nodes: &'a [Node],
    visits: Vec<Visit<'a>>,
}

/// First arrival at a node, which is on a shortest path
struct Visit<'a> {
    node: usize,
    /// Position of the caller in [`Reach::visits`] and the edge taken, or `None` at the entry
    arrival: Option<(usize, &'a Edge)>,
}

impl<'a> Reach<'a> {
    /// Visits each reachable node once, taking edges in the order the driver recorded them
    fn from_entry(nodes: &'a [Node], entry: NodeId) -> Self {
        let mut is_seen = vec![false; nodes.len()];
        is_seen[entry.0] = true;
        let mut visits = vec![Visit {
            node: entry.0,
            arrival: None,
        }];

        let mut position = 0;
        while let Some(visit) = visits.get(position) {
            for edge in nodes[visit.node].edges() {
                if !is_seen[edge.callee.0] {
                    is_seen[edge.callee.0] = true;
                    visits.push(Visit {
                        node: edge.callee.0,
                        arrival: Some((position, edge)),
                    });
                }
            }
            position += 1;
        }

        Self { nodes, visits }
    }

    fn rule_hits(&self) -> BTreeMap<RuleId, NonZeroU64> {
        let mut hits = BTreeMap::new();
        for rule in self
            .visits
            .iter()
            .flat_map(|visit| self.nodes[visit.node].rules())
        {
            hits.entry(rule.clone())
                .and_modify(|count: &mut NonZeroU64| *count = count.saturating_add(1))
                .or_insert(NonZeroU64::MIN);
        }

        hits
    }

    fn finding(&self, violation: Violation) -> Finding {
        let fact = match violation {
            Violation::ForbiddenService { service } => Fact::Service(service),
            Violation::PotentialAllocation {} => Fact::MayAllocate,
            Violation::Unknown { unknown } => Fact::Unknown(unknown),
        };
        let evidence = self
            .evidence(fact)
            .expect("a propagated fact has a reachable source");

        Finding::new(violation, evidence)
    }

    /// Counts every source of a fact and describes the nearest ones
    fn evidence(&self, fact: Fact) -> Option<Evidence> {
        let mut count = 0_u64;
        let mut witnesses = Vec::new();
        for (position, visit) in self.visits.iter().enumerate() {
            let sources = self.nodes[visit.node].sources();
            for source in &sources {
                if source.fact == fact {
                    count = count.saturating_add(1);
                    if witnesses.len() < MAX_WITNESSES {
                        witnesses.push(self.witness(position, source));
                    }
                }
            }
        }

        let count = NonZeroU64::new(count)?;
        let evidence =
            Evidence::new(count, witnesses).expect("the nearest sources are among all of them");

        Some(evidence)
    }

    fn witness(&self, position: usize, source: &Source<'_>) -> Witness {
        let mut steps = Vec::new();
        let mut visit = &self.visits[position];
        while let Some((caller, edge)) = visit.arrival {
            steps.push(WitnessStep {
                callee: self.nodes[visit.node].label.clone(),
                kind: edge.kind,
                path: edge.path,
                site: edge.site.clone(),
            });
            visit = &self.visits[caller];
        }
        steps.reverse();

        Witness {
            steps,
            operation: source.operation.clone(),
            rule: source.rule.cloned(),
            site: source.site.cloned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::policy::{AllocationPolicy, Contract, ServiceSet};

    use super::{Edge, EdgeKind, EdgePath, GraphBuilder, GraphError, NodeBody, NodeId, Root};

    fn calls(callee: NodeId) -> NodeBody {
        NodeBody::Analyzed {
            observations: Vec::new(),
            edges: vec![Edge {
                callee,
                kind: EdgeKind::Call,
                path: EdgePath::Normal,
                site: None,
            }],
        }
    }

    fn root(entry: NodeId) -> Root {
        Root {
            path: "crate::draw".parse().unwrap(),
            contract: Contract {
                effects: ServiceSet::EMPTY,
                allocation: AllocationPolicy::None,
            },
            entry,
        }
    }

    #[test]
    fn a_cycle_with_repeated_labels_builds() {
        let mut builder = GraphBuilder::new();
        let first = builder.intern("sample");
        let second = builder.intern("sample");
        builder.describe(first, calls(second)).unwrap();
        builder.describe(second, calls(first)).unwrap();
        builder.add_root(root(first));

        let graph = builder.finish().unwrap();
        assert_eq!(graph.nodes().len(), 2);
        assert_eq!(graph.roots()[0].entry, first);
    }

    #[test]
    fn incomplete_graphs_are_rejected() {
        let mut undescribed = GraphBuilder::new();
        undescribed.intern("shade");
        assert_eq!(
            undescribed.finish(),
            Err(GraphError::Undescribed("shade".to_owned()))
        );

        let mut foreign = GraphBuilder::new();
        let node = foreign.intern("draw");
        foreign.describe(node, calls(NodeId(7))).unwrap();
        assert_eq!(
            foreign.describe(node, calls(node)),
            Err(GraphError::DescribedTwice("draw".to_owned()))
        );
        assert_eq!(foreign.finish(), Err(GraphError::ForeignNode(7)));

        let mut repeated = GraphBuilder::new();
        let node = repeated.intern("draw");
        repeated.describe(node, calls(node)).unwrap();
        repeated.add_root(root(node));
        repeated.add_root(root(node));
        assert_eq!(
            repeated.finish(),
            Err(GraphError::DuplicateRoot("crate::draw".parse().unwrap()))
        );
    }
}
