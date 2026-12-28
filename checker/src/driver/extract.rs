//! Project the walk onto control flow without resolving a second set of calls

#[path = "extract/cycles.rs"]
mod cycles;

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet, VecDeque};

use bloodlust_checker::{
    bounds::{self, Block, BlockId, Body, Bound, Edge, End, Event, Fact, Metric, Program, Returns},
    graph::{
        self, Graph, GraphBuilder, NodeBody, NodeId, Observation, Site, SourceLocation,
        UnknownDimension, UnknownReason,
    },
    quantities::{self, Count, Counts, Movement, Position, Quantities},
    report::RootReport,
    work::{Coverage, LibraryLoop, Work},
};
use rustc_middle::mir::{self, BasicBlock, TerminatorKind, UnwindAction};

use super::{
    DriverError,
    assembly::Assembly,
    charges, copies,
    guard::Guard,
    rules::{
        RuleMatch,
        facts::{Requests, Reviewed},
    },
    walk::{Operation, Walker},
    work,
};

/// Counts and steps that a gap of the graph hides
fn gap(missing: graph::Unknown) -> Vec<Event> {
    match missing.dimension {
        // neither fact is about a count or a step
        UnknownDimension::Waiting | UnknownDimension::Variation => Vec::new(),
        UnknownDimension::Effects | UnknownDimension::Allocation | UnknownDimension::All => {
            unknown(missing.reason)
        }
    }
}

/// Independent facts that an opaque call can hide
fn unknown(reason: UnknownReason) -> Vec<Event> {
    [
        Fact::Count(Metric::Allocation),
        Fact::Count(Metric::Copy),
        Fact::Count(Metric::Relocation),
        Fact::Steps,
    ]
    .map(|fact| Event::Unknown(fact, reason))
    .into()
}

fn leaf(rule: &RuleMatch) -> Vec<Event> {
    let mut events = Vec::new();
    match rule.requests() {
        Reviewed::As(Requests::None) => {}
        Reviewed::As(Requests::AtMostOne) => events.push(Event::Count(Metric::Allocation)),
        Reviewed::Unreviewed => events.push(Event::Unknown(
            Fact::Count(Metric::Allocation),
            UnknownReason::OpaqueDependency,
        )),
    }
    copies::record_rule(rule, &mut events, true);
    work::record_rule(rule, &mut events);
    events
}

pub(super) fn block(end: End) -> Block {
    Block {
        site: None,
        events: vec![],
        end,
    }
}

pub(super) fn branch(edges: impl IntoIterator<Item = Edge>) -> End {
    let mut edges = edges.into_iter();
    match edges.next() {
        Some(first) => End::Branch(first, edges.collect()),
        None => End::Stop,
    }
}

fn stub(id: NodeId, events: Vec<Event>, callee: Option<NodeId>) -> Body {
    let normal = BlockId {
        function: id,
        index: 1,
    };
    let unwind = BlockId {
        function: id,
        index: 2,
    };
    let end = match callee {
        Some(callee) => End::Call {
            callee,
            normal: Some(normal),
            unwind,
        },
        None => branch([Edge::Normal(normal), Edge::Unwind(unwind)]),
    };
    Body {
        return_budget: None,
        blocks: vec![
            Block {
                events,
                ..block(end)
            },
            block(End::Return),
            block(End::Unwind),
        ],
    }
}

/// A reviewed callback may be skipped. Its argument and any displaced value can run
/// drop glue even on unwind. The walk ordered the edges as invocation then drops
fn callback(id: NodeId, events: Vec<Event>, edges: &[graph::Edge], catches: bool) -> Body {
    let mut body = stub(id, events, None);
    let at = |index| BlockId {
        function: id,
        index,
    };
    let mut normal = at(1);
    let mut unwind = at(2);
    if catches {
        unwind = at(body.blocks.len());
        body.blocks
            .push(block(branch([Edge::Normal(normal), Edge::Unwind(at(2))])));
    }
    for edge in edges.iter().rev() {
        let optional = |blocks: &mut Vec<Block>, next: BlockId, panic: BlockId| {
            let call = at(blocks.len());
            blocks.push(Block {
                events: vec![],
                site: edge.site.as_ref().map(|s| s.location.clone()),
                end: End::Call {
                    callee: edge.callee,
                    normal: Some(next),
                    unwind: panic,
                },
            });
            let entry = at(blocks.len());
            blocks.push(block(branch([Edge::Normal(call), Edge::Normal(next)])));
            entry
        };
        normal = optional(&mut body.blocks, normal, unwind);
        if edge.kind == graph::EdgeKind::Drop {
            unwind = optional(&mut body.blocks, unwind, at(2));
        }
    }
    body.blocks[0].end = branch([Edge::Normal(normal), Edge::Unwind(unwind)]);
    body
}

/// MIR blocks keep their indices. The three additional blocks express implicit exits
pub(super) struct Recording {
    function: NodeId,
    body: Body,
    resume: BlockId,
    stop: BlockId,
    ret: BlockId,
    unmetered: bool,
    library: Vec<work::Boundary>,
    calls: copies::Calls,
}

impl Recording {
    pub(super) fn new(function: NodeId, size: usize) -> Self {
        let at = |index| BlockId { function, index };
        let mut blocks = vec![block(End::Stop); size];
        blocks.extend([block(End::Unwind), block(End::Stop), block(End::Return)]);
        Self {
            function,
            body: Body {
                blocks,
                return_budget: None,
            },
            resume: at(size),
            stop: at(size + 1),
            ret: at(size + 2),
            unmetered: false,
            library: vec![],
            calls: copies::Calls::default(),
        }
    }

    pub(super) fn partial(&mut self, bb: BasicBlock, rule: &RuleMatch) {
        copies::record_rule(rule, &mut self.body.blocks[bb.as_usize()].events, false);
    }

    /// The recipient chooses both the work and how often it runs a callback
    pub(super) fn caller(&mut self, bb: BasicBlock) {
        self.body.blocks[bb.as_usize()]
            .events
            .extend(unknown(UnknownReason::HandedOver));
    }

    /// Preserve the effects of skipped inline scopes on every path through them
    pub(super) fn inline(&mut self, bb: BasicBlock, reviewed: &RuleMatch) {
        if let Some(boundary) = work::boundary(reviewed, None) {
            self.library.push(boundary);
        }
        self.unmetered |= reviewed.id.as_str().starts_with("alloc::system-");
        self.body.blocks[bb.as_usize()]
            .events
            .extend(leaf(reviewed));
    }

    pub(super) fn record(
        &mut self,
        bb: BasicBlock,
        term: &mir::Terminator<'_>,
        site: Option<SourceLocation>,
        observations: &[Observation],
        indirect: bool,
        calls: &[graph::Edge],
    ) {
        let at = |bb: BasicBlock| BlockId {
            function: self.function,
            index: bb.as_usize(),
        };
        let unwind = |action: UnwindAction| match action {
            UnwindAction::Continue => self.resume,
            UnwindAction::Cleanup(target) => at(target),
            UnwindAction::Terminate(_) | UnwindAction::Unreachable => self.stop,
        };
        if let Some(site) = calls.first().and_then(|edge| edge.site.clone()) {
            self.calls.sites.insert(bb, site);
        }
        let current = &mut self.body.blocks[bb.as_usize()];
        current.site = site;
        for observation in observations {
            if let graph::Fact::Unknown(missing) = observation.fact {
                current.events.extend(gap(missing));
            }
        }
        // a stored callback can be called repeatedly, at a different instruction
        if indirect || calls.len() > 1 {
            current
                .events
                .extend(unknown(UnknownReason::FunctionPointer));
        }
        let call = |normal: Option<BlockId>, unwind| match calls {
            [edge] => End::Call {
                callee: edge.callee,
                normal,
                unwind,
            },
            _ => branch(
                normal
                    .map(Edge::Normal)
                    .into_iter()
                    .chain([Edge::Unwind(unwind)]),
            ),
        };
        current.end = match &term.kind {
            TerminatorKind::Call {
                target,
                unwind: action,
                ..
            } => call(target.map(at), unwind(*action)),
            TerminatorKind::TailCall { .. } => call(Some(self.ret), self.resume),
            TerminatorKind::Drop {
                target,
                unwind: action,
                drop: None,
                ..
            } => call(Some(at(*target)), unwind(*action)),
            TerminatorKind::Drop {
                target,
                unwind: action,
                drop: Some(drop),
                ..
            } => {
                current.events.extend(unknown(UnknownReason::Coroutine));
                branch([
                    Edge::Normal(at(*target)),
                    Edge::Normal(at(*drop)),
                    Edge::Unwind(unwind(*action)),
                ])
            }
            TerminatorKind::Assert {
                target,
                unwind: action,
                ..
            }
            | TerminatorKind::FalseUnwind {
                real_target: target,
                unwind: action,
            } => branch([Edge::Normal(at(*target)), Edge::Unwind(unwind(*action))]),
            TerminatorKind::InlineAsm {
                options,
                targets,
                unwind: action,
                ..
            } => {
                current.events.extend(Assembly::read(*options).events());
                branch(
                    targets
                        .iter()
                        .map(|&bb| Edge::Normal(at(bb)))
                        .chain([Edge::Unwind(unwind(*action))]),
                )
            }
            TerminatorKind::Yield { .. } | TerminatorKind::CoroutineDrop => {
                current.events.extend(unknown(UnknownReason::Coroutine));
                branch(
                    term.successors()
                        .map(|bb| Edge::Normal(at(bb)))
                        .chain([Edge::Unwind(self.resume)]),
                )
            }
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::FalseEdge { .. } => {
                branch(term.successors().map(|bb| Edge::Normal(at(bb))))
            }
            TerminatorKind::Return => End::Return,
            TerminatorKind::UnwindResume => End::Unwind,
            TerminatorKind::Unreachable | TerminatorKind::UnwindTerminate(_) => End::Stop,
        };
    }

    /// Exactly one body runs, with the same continuation on return and on panic
    pub(super) fn alternatives(&mut self, bb: BasicBlock, calls: &[graph::Edge]) {
        let first = self.body.blocks.len();
        let current = &mut self.body.blocks[bb.as_usize()];
        let End::Call { normal, unwind, .. } = current.end else {
            current
                .events
                .extend(unknown(UnknownReason::UnresolvedGeneric));
            return;
        };
        let site = current.site.clone();
        current.end = branch((first..first + calls.len()).map(|index| {
            Edge::Normal(BlockId {
                function: self.function,
                index,
            })
        }));
        self.calls.choices.insert(bb, first..first + calls.len());
        self.body.blocks.extend(calls.iter().map(|edge| Block {
            events: vec![],
            site: site.clone(),
            end: End::Call {
                callee: edge.callee,
                normal,
                unwind,
            },
        }));
    }

    /// A first access can run the initializer before the method. On a panic the method's
    /// cleanup can still drop the user's closure, so include its cost on that path too
    pub(super) fn local_key(&mut self, bb: BasicBlock, init: NodeId) {
        let at = |index| BlockId {
            function: self.function,
            index,
        };
        let first = self.body.blocks.len();
        let current = &mut self.body.blocks[bb.as_usize()];
        let End::Call {
            callee,
            normal,
            unwind,
        } = current.end
        else {
            current.events.extend(unknown(UnknownReason::TlsInit));
            return;
        };
        let site = current.site.clone();
        current.end = branch([Edge::Normal(at(first)), Edge::Normal(at(first + 1))]);
        for end in [
            End::Call {
                callee: init,
                normal: Some(at(first + 1)),
                unwind: at(first + 2),
            },
            End::Call {
                callee,
                normal,
                unwind,
            },
            End::Call {
                callee,
                normal: Some(unwind),
                unwind,
            },
        ] {
            self.body.blocks.push(Block {
                site: site.clone(),
                events: vec![],
                end,
            });
        }
    }

    /// The graph needs one edge to element drop glue. The guard can run that drop
    /// for every remaining bucket on unwind, including none if rehash finished
    pub(super) fn rehash_cleanup(&mut self, bb: BasicBlock) {
        let head = BlockId {
            function: self.function,
            index: bb.as_usize(),
        };
        let drop = BlockId {
            function: self.function,
            index: self.body.blocks.len(),
        };
        let current = &mut self.body.blocks[head.index];
        let End::Call {
            callee,
            normal: Some(next),
            unwind,
        } = current.end
        else {
            // trivial elements still have the loop that restores bucket tags
            let exit = std::mem::replace(
                &mut current.end,
                branch([Edge::Normal(head), Edge::Normal(drop)]),
            );
            self.body.blocks.push(block(exit));
            return;
        };
        current.end = branch([Edge::Normal(next), Edge::Normal(drop)]);
        let site = current.site.clone();
        self.body.blocks.push(Block {
            site,
            events: vec![],
            end: End::Call {
                callee,
                normal: Some(head),
                unwind,
            },
        });
    }

    pub(super) fn finish<'tcx>(
        mut self,
        walker: &mut Walker<'tcx>,
        mir: &mir::Body<'tcx>,
        instance: rustc_middle::ty::Instance<'tcx>,
        context: super::caller::Context,
    ) {
        let env = walker.env(context);
        if walker.input.needs_steps {
            for (bb, data) in mir.basic_blocks.iter_enumerated() {
                let id = self.calls.sites.get(&bb).map(|site| site.id).or_else(|| {
                    walker
                        .locate(data.terminator().source_info.span, Operation::Cycle)
                        .map(|site| site.id)
                });
                if let Some(id) = id {
                    walker.input.cycle_sites.insert(
                        BlockId {
                            function: self.function,
                            index: bb.as_usize(),
                        },
                        id,
                    );
                }
            }
            let plan =
                charges::Plan::read(walker, self.function, mir, &mut self.body, instance, env);
            walker.input.plans.insert(self.function, plan);
            for scope in &mir.source_scopes {
                if let Some((instance, span)) = scope.inlined
                    && walker.rules.trusted_key(instance.def_id()).as_deref() == Some(charges::NEW)
                {
                    self.library.push(work::Boundary {
                        site: walker.locate(span, Operation::Inlined(instance)),
                        kind: work::Kind::Fresh,
                    });
                }
            }
            if !self.library.is_empty() {
                walker.input.boundaries.insert(self.function, self.library);
            }
        }
        let operations = copies::record(
            walker,
            self.function,
            mir,
            &mut self.body,
            instance,
            env,
            &self.calls,
        );
        if !operations.is_empty() {
            walker.input.operations.insert(self.function, operations);
        }
        if self.unmetered {
            walker.input.unmetered.insert(self.function);
        }
        let guard = Guard::recognize(walker, mir, &self.body);
        if let Some(guard) = guard {
            walker.input.guards.insert(self.function, guard);
        }
        walker.input.bodies.insert(self.function, self.body);
    }
}

/// Compiler-independent input collected in the instance namespace of the walk
#[derive(Debug, Default)]
pub(super) struct Input {
    pub(super) needs_steps: bool,
    pub(super) cold: HashSet<NodeId>,
    pub(super) plans: HashMap<NodeId, charges::Plan>,
    cycle_sites: HashMap<BlockId, graph::PlaceId>,
    boundaries: HashMap<NodeId, Vec<work::Boundary>>,
    operations: HashMap<NodeId, Vec<copies::Operation>>,
    keys: HashMap<NodeId, (String, copies::collections::Decision)>,
    pub(super) bodies: HashMap<NodeId, Body>,
    guards: HashMap<NodeId, Guard>,
    unmetered: HashSet<NodeId>,
}

impl Input {
    /// A synthetic call has no block in which to record a caller-selected operation
    pub(super) fn caller_stub(&mut self, id: NodeId) {
        self.bodies
            .insert(id, stub(id, unknown(UnknownReason::HandedOver), None));
    }

    pub(super) fn identify(
        &mut self,
        id: NodeId,
        key: String,
        decision: copies::collections::Decision,
    ) {
        self.keys.insert(id, (key, decision));
    }

    pub(super) fn operation(&self, id: NodeId) -> Option<(&str, copies::collections::Decision)> {
        self.keys
            .get(&id)
            .map(|(key, decision)| (key.as_str(), *decision))
    }

    pub(super) fn key(&self, id: NodeId) -> Option<&str> {
        self.operation(id).map(|(key, _)| key)
    }

    pub(super) fn complete(&mut self, id: NodeId, node: &NodeBody, rule: Option<RuleMatch>) {
        if matches!(node, NodeBody::Reviewed(rule) if rule.rule.as_str().starts_with("alloc::system-"))
        {
            self.unmetered.insert(id);
        }
        if self.needs_steps {
            let boundary = if self.key(id) == Some(charges::NEW) {
                Some(work::Boundary {
                    site: None,
                    kind: work::Kind::Fresh,
                })
            } else {
                rule.as_ref().and_then(|rule| work::boundary(rule, None))
            };
            if let Some(boundary) = boundary {
                self.boundaries.entry(id).or_default().push(boundary);
            }
        }
        let (events, callee) = match node {
            NodeBody::Opaque { missing, .. } => (gap(*missing), None),
            NodeBody::Reviewed(_) => (leaf(&rule.expect("reviewed node has a rule")), None),
            NodeBody::Analyzed {
                observations,
                edges,
            } => {
                if let Some(body) = self.bodies.get_mut(&id) {
                    if let Some(rule) = rule {
                        copies::record_rule(&rule, &mut body.blocks[0].events, false);
                    }
                    return;
                }
                let mut events: Vec<_> = observations
                    .iter()
                    .flat_map(|observation| match observation.fact {
                        graph::Fact::Unknown(missing) => gap(missing),
                        _ => Vec::new(),
                    })
                    .collect();
                if let Some(rule) = rule {
                    events.extend(leaf(&rule));
                    if let super::rules::Coverage::Invoke(kind) = rule.coverage {
                        self.bodies.insert(
                            id,
                            callback(id, events, edges, kind == super::rules::Callback::Catch),
                        );
                        return;
                    }
                }
                // constructors, inert drop glue and the runtime arm of const_eval_select
                match edges.as_slice() {
                    [] => (events, None),
                    [edge] => (events, Some(edge.callee)),
                    _ => (unknown(UnknownReason::UnsupportedOperation), None),
                }
            }
        };
        self.bodies.insert(id, stub(id, events, callee));
    }

    /// Adds the recorded copies and budgets to the graph, which finds every place that leads there
    ///
    /// The lists in the report come from the same records, so the two cannot disagree about what
    /// is in reach
    pub(super) fn observe(&self, id: NodeId, node: &mut NodeBody) {
        let (NodeBody::Analyzed { observations, .. }
        | NodeBody::Opaque {
            known: observations,
            ..
        }) = node
        else {
            return;
        };
        let copies = self.operations.get(&id).into_iter().flatten();
        let copies = copies
            .filter(|operation| matches!(operation.movement, Movement::Copy { .. }))
            .map(|copy| (graph::Fact::MayCopy, copy.name.as_str(), &copy.site));
        let budgets = self.boundaries.get(&id).into_iter().flatten();
        let budgets = budgets
            .filter(|boundary| matches!(boundary.kind, work::Kind::Fresh))
            .map(|budget| (graph::Fact::NewBudget, charges::NEW, &budget.site));
        observations.extend(
            copies
                .chain(budgets)
                .map(|(fact, operation, site)| Observation {
                    fact,
                    // no rule classified it, the call itself did
                    rule: None,
                    operation: operation.to_owned(),
                    site: site.clone(),
                }),
        );
    }

    fn solve(&mut self, graph: &Graph) -> Result<Solved, DriverError> {
        let mut namespace = Namespace::new(graph);
        // an opaque call can also reach a path that bypasses the meter
        self.unmetered
            .extend(self.bodies.iter().filter_map(|(&id, body)| {
                body.blocks
                    .iter()
                    .any(|block| {
                        block.events.iter().any(|event| {
                            matches!(event, Event::Unknown(Fact::Count(Metric::Allocation), _))
                        })
                    })
                    .then_some(id)
            }));
        // System bypasses the global meter. Never use the guard to reduce those requests
        let mut callers = vec![vec![]; graph.nodes().len()];
        for &id in &namespace.original {
            for edge in edges(graph, id) {
                callers[edge.callee.index()].push(id);
            }
        }
        let mut pending: Vec<_> = self.unmetered.iter().copied().collect();
        while let Some(id) = pending.pop() {
            self.guards.remove(&id);
            for &caller in &callers[id.index()] {
                if self.unmetered.insert(caller) {
                    pending.push(caller);
                }
            }
        }
        let steps = charges::specialize(self, graph, &mut namespace);
        let mut entries = HashMap::new();
        for &id in namespace.original.clone().iter() {
            let Some(guard) = self.guards.remove(&id) else {
                continue;
            };
            let raw = namespace.extra(id);
            let guarded = namespace.extra(id);
            let body = self.bodies.get_mut(&id).expect("recorded guard");
            let (original, region) = guard.split(body, raw, guarded);
            self.bodies.insert(raw, original);
            self.bodies.insert(guarded, region);
            entries.insert(id, raw);
        }
        let index = namespace.builder.finish().expect("all ids described");
        let program = Program::new(&index, std::mem::take(&mut self.bodies))?;
        let analysis = bounds::analyze(&program);
        Ok(Solved {
            index,
            program,
            analysis,
            entries,
            steps,
            origins: namespace.origins,
        })
    }

    pub(super) fn counts_for(
        mut self,
        graph: &Graph,
        entries: impl Iterator<Item = NodeId>,
    ) -> Result<Vec<bloodlust_checker::facts::BodyCounts>, DriverError> {
        let solved = self.solve(graph)?;
        Ok(entries
            .map(|id| {
                let source = solved.sources(&self, graph, id);
                let counts = solved.analysis.summary(solved.entry(id)).prefixes;
                bloodlust_checker::facts::BodyCounts {
                    allocations: source.count(&counts.allocations),
                    copies: source.count(&counts.copies),
                }
            })
            .collect())
    }

    pub(super) fn reports(
        mut self,
        graph: &Graph,
        scope: &super::Callers,
    ) -> Result<Vec<RootReport>, DriverError> {
        let solved = self.solve(graph)?;
        super::Analysis::graph_reports(graph, scope, &self.cold)
            .into_iter()
            .zip(graph.roots())
            .map(|(report, root)| {
                let entry = solved.entry(root.entry);
                let source = solved.sources(&self, graph, root.entry);
                let summary = solved.analysis.summary(entry);
                report.with_bounds(Quantities::Checked {
                    steps: root
                        .contract
                        .steps
                        .then(|| {
                            source.work(
                                root.entry,
                                solved.steps.get(&root.entry).copied().unwrap_or(entry),
                                &self.boundaries,
                                &solved.analysis,
                            )
                        })
                        .map(Box::new),
                    operations: source.operations(root.entry, &self.operations),
                    prefixes: Box::new(source.counts(&summary.prefixes)),
                    returns: match summary.returns {
                        Returns::Never => None,
                        Returns::Possible(counts) => Some(Box::new(source.counts(&counts))),
                    },
                })
            })
            .collect::<Result<_, _>>()
            .map_err(DriverError::from)
    }
}

struct Solved {
    index: Graph,
    program: Program,
    analysis: bounds::Analysis,
    entries: HashMap<NodeId, NodeId>,
    steps: HashMap<NodeId, NodeId>,
    origins: Vec<NodeId>,
}

impl Solved {
    fn entry(&self, id: NodeId) -> NodeId {
        self.entries.get(&id).copied().unwrap_or(id)
    }

    fn sources<'a>(&'a self, input: &'a Input, graph: &'a Graph, root: NodeId) -> Sources<'a> {
        Sources {
            cycle_sites: &input.cycle_sites,
            original: graph,
            origins: &self.origins,
            graph: &self.index,
            program: &self.program,
            root,
            paths: OnceCell::new(),
        }
    }
}

// separate the synthetic regions from the public graph and its instance and edge counts
pub(super) struct Namespace {
    builder: GraphBuilder,
    original: Vec<NodeId>,
    origins: Vec<NodeId>,
    labels: Vec<String>,
}

impl Namespace {
    fn new(graph: &Graph) -> Self {
        let mut this = Self {
            builder: GraphBuilder::new(),
            original: vec![],
            origins: vec![],
            labels: vec![],
        };
        for node in graph.nodes() {
            let id = this.add(node.label.clone());
            this.original.push(id);
            this.origins.push(id);
        }
        this
    }

    fn add(&mut self, label: String) -> NodeId {
        let id = self.builder.intern(label.clone(), graph::Owner::Dependency);
        self.labels.push(label);
        self.builder
            .describe(
                id,
                NodeBody::Analyzed {
                    observations: vec![],
                    edges: vec![],
                },
            )
            .expect("fresh id");
        id
    }

    pub(super) fn extra(&mut self, id: NodeId) -> NodeId {
        self.origins.push(self.origins[id.index()]);
        self.add(self.labels[id.index()].clone())
    }
}

fn edges(graph: &Graph, id: NodeId) -> &[graph::Edge] {
    match &graph.nodes()[id.index()].body {
        NodeBody::Analyzed { edges, .. } => edges,
        _ => &[],
    }
}

struct Paths<'a> {
    incoming: HashMap<NodeId, (NodeId, &'a graph::Edge)>,
}

impl<'a> Paths<'a> {
    fn new(graph: &'a Graph, root: NodeId) -> Self {
        let mut incoming = HashMap::new();
        let mut queue = VecDeque::from([root]);
        while let Some(id) = queue.pop_front() {
            for edge in edges(graph, id) {
                if edge.callee != root
                    && let std::collections::hash_map::Entry::Vacant(slot) =
                        incoming.entry(edge.callee)
                {
                    slot.insert((id, edge));
                    queue.push_back(edge.callee);
                }
            }
        }
        Self { incoming }
    }
}

struct Sources<'a> {
    cycle_sites: &'a HashMap<BlockId, graph::PlaceId>,
    original: &'a Graph,
    origins: &'a [NodeId],
    graph: &'a Graph,
    program: &'a Program,
    root: NodeId,
    paths: OnceCell<Paths<'a>>,
}

impl Sources<'_> {
    fn paths(&self) -> &Paths<'_> {
        self.paths
            .get_or_init(|| Paths::new(self.original, self.root))
    }

    fn position(&self, at: BlockId) -> Position {
        Position {
            function: self.graph.nodes()[at.function.index()].label.clone(),
            site: self
                .program
                .block(at)
                .and_then(|block| block.site.clone())
                .or_else(|| {
                    self.paths()
                        .incoming
                        .get(&at.function)?
                        .1
                        .site
                        .as_ref()
                        .map(|s| s.location.clone())
                }),
        }
    }

    fn path(&self, mut id: NodeId, site: Option<&Site>) -> Vec<Position> {
        let mut path = vec![Position {
            function: self.graph.nodes()[id.index()].label.clone(),
            site: site.map(|site| site.location.clone()),
        }];
        while let Some(&(caller, edge)) = self.paths().incoming.get(&id) {
            path.push(Position {
                function: self.graph.nodes()[caller.index()].label.clone(),
                site: edge.site.as_ref().map(|s| s.location.clone()),
            });
            id = caller;
        }
        path.reverse();
        path
    }

    fn work(
        &self,
        root: NodeId,
        entry: NodeId,
        boundaries: &HashMap<NodeId, Vec<work::Boundary>>,
        analysis: &bounds::Analysis,
    ) -> Work {
        let regions = analysis.unticked(entry);
        let cycles = regions
            .iter()
            .map(|r| r.witness.path.iter().map(|&at| self.position(at)).collect())
            .collect();
        let coverage = match analysis.summary(entry).steps {
            bounds::Steps::Acyclic => Coverage::Acyclic {},
            bounds::Steps::Metered => Coverage::Metered {},
            bounds::Steps::Unticked(_) => Coverage::Unticked {
                places: self.cycle_places(entry, analysis, &regions),
                cycles,
            },
            bounds::Steps::Unknown(reason) => {
                let Count::Unknown { reason, at } = self.count(&Bound::Unknown(reason)) else {
                    unreachable!()
                };
                Coverage::Unknown { reason, at, cycles }
            }
        };
        let mut created = vec![];
        let mut library = vec![];
        let mut owners = self
            .paths()
            .incoming
            .keys()
            .copied()
            .chain([root])
            .filter(|id| boundaries.contains_key(id))
            .collect::<Vec<_>>();
        owners.sort_by_key(|id| id.index());
        for id in owners {
            for boundary in &boundaries[&id] {
                match &boundary.kind {
                    work::Kind::Fresh => created.push(self.path(id, boundary.site.as_ref())),
                    work::Kind::Library {
                        operation,
                        assumption,
                    } => {
                        let at = self
                            .path(id, boundary.site.as_ref())
                            .into_iter()
                            .rev()
                            .find(|point| point.site.is_some())
                            .unwrap_or_else(|| {
                                self.position(BlockId {
                                    function: id,
                                    index: 0,
                                })
                            });
                        library.push(LibraryLoop {
                            at,
                            operation: operation.clone(),
                            assumption: (*assumption).to_owned(),
                        });
                    }
                }
            }
        }
        Work {
            coverage,
            created,
            library,
        }
    }

    fn operations(
        &self,
        root: NodeId,
        operations: &HashMap<NodeId, Vec<copies::Operation>>,
    ) -> Vec<quantities::Operation> {
        let mut result = Vec::new();
        let mut owners = self
            .paths()
            .incoming
            .keys()
            .copied()
            .chain([root])
            .filter(|id| operations.contains_key(id))
            .collect::<Vec<_>>();
        owners.sort_by_key(|id| id.index());
        for owner in owners {
            for op in &operations[&owner] {
                let path = self.path(owner, op.site.as_ref());
                result.push(quantities::Operation {
                    movement: op.movement.clone(),
                    name: op.name.clone(),
                    path,
                });
            }
        }
        result
    }

    fn count(&self, value: &Bound) -> Count {
        match value {
            Bound::Finite(maximum) => Count::Finite { maximum: *maximum },
            Bound::Repeated(cycle) => Count::Repeated {
                recursive: cycle.recursive,
                cycle: cycle.path.iter().map(|&at| self.position(at)).collect(),
            },
            Bound::Overflow => Count::Overflow {},
            Bound::Unknown(reason) => {
                let (at, reason) = match *reason {
                    bounds::Unknown::Operation(at, reason) => (at, reason),
                    bounds::Unknown::Missing(function) => (
                        BlockId { function, index: 0 },
                        UnknownReason::UnsupportedRoot,
                    ),
                };
                Count::Unknown {
                    reason,
                    at: self.position(at),
                }
            }
        }
    }

    fn counts(&self, counts: &bounds::Counts) -> Counts {
        Counts {
            allocations: self.count(&counts.allocations),
            copies: self.count(&counts.copies),
            relocations: self.count(&counts.relocations),
        }
    }
}

#[cfg(test)]
mod tests {
    use bloodlust_checker::{
        bounds::{self, Body, Bound, End, Event, Metric, Program, Returns},
        graph::{Edge, EdgeKind, EdgePath, GraphBuilder, NodeBody, Owner},
    };
    use rustc_middle::mir::START_BLOCK;

    use super::{Recording, block};

    #[test]
    fn a_library_choice_takes_the_largest_path_and_its_continuation() {
        let mut builder = GraphBuilder::new();
        let [root, short, long, panic] = ["root", "short", "long", "panic"].map(|name| {
            let id = builder.intern(name, Owner::Local);
            builder
                .describe(
                    id,
                    NodeBody::Analyzed {
                        observations: vec![],
                        edges: vec![],
                    },
                )
                .unwrap();
            id
        });
        let graph = builder.finish().unwrap();
        let copies = |count, end| {
            let mut leaf = block(end);
            leaf.events = vec![Event::Count(Metric::Copy); count];
            Body {
                blocks: vec![leaf],
                return_budget: None,
            }
        };
        for targets in [[short, long, panic], [panic, long, short]] {
            let mut recording = Recording::new(root, 1);
            recording.body.blocks[0].end = End::Call {
                callee: targets[0],
                normal: Some(recording.ret),
                unwind: recording.resume,
            };
            recording.body.blocks[recording.ret.index].events = vec![Event::Count(Metric::Copy)];
            recording.body.blocks[recording.resume.index].events =
                vec![Event::Count(Metric::Copy); 2];
            recording.alternatives(
                START_BLOCK,
                &targets.map(|callee| Edge {
                    callee,
                    kind: EdgeKind::Call,
                    path: EdgePath::Normal,
                    site: None,
                }),
            );
            let program = Program::new(
                &graph,
                [
                    (root, recording.body),
                    (short, copies(1, End::Return)),
                    (long, copies(3, End::Return)),
                    (panic, copies(5, End::Unwind)),
                ],
            )
            .unwrap();
            let summary = bounds::analyze(&program).summary(root);
            let Returns::Possible(returns) = summary.returns else {
                panic!()
            };
            assert_eq!(returns.copies, Bound::Finite(4));
            assert_eq!(summary.prefixes.copies, Bound::Finite(7));
        }
    }
}
