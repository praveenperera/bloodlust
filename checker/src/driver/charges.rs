//! Positive charges belong to a call site and to one outcome of its result

use std::collections::{HashMap, HashSet, VecDeque};

use bloodlust_checker::{
    bounds::{BlockId, Body, End, Event, Fact},
    graph::{Graph, NodeId, UnknownReason},
};
use rustc_middle::{
    mir::{
        self, BasicBlock, Local, Operand, Place, ProjectionElem, Rvalue, StatementKind,
        TerminatorKind,
    },
    ty::{self, Instance, Ty},
};

use super::{
    extract::{Input, Namespace, block},
    guard::renamed,
    walk::Walker,
};

const TICK: &str = "bloodlust::steps::Steps::tick";
const MANY: &str = "bloodlust::steps::Steps::tick_n";
const LEND: &str = "bloodlust::steps::Steps::lend";
pub(super) const NEW: &str = "bloodlust::steps::Steps::new";

/// Argument numbers refer to MIR locals, with the first parameter at one
#[derive(Debug, Default)]
pub(super) struct Plan {
    parameters: Vec<usize>,
    calls: Vec<Call>,
}

#[derive(Debug)]
struct Call {
    at: usize,
    callee: NodeId,
    arguments: Vec<(usize, usize)>,
    spend: Spend,
}

#[derive(Debug)]
enum Spend {
    Tick { parent: usize, gate: Gate },
    Helper(Gate),
    None,
}

#[derive(Debug, Clone, Copy)]
enum Gate {
    Select {
        at: usize,
        success: usize,
        failure: usize,
        propagates: bool,
    },
    Unwrap(usize),
    Forward,
}

fn direct(place: Place<'_>) -> Option<Local> {
    place
        .projection
        .iter()
        .all(|part| matches!(part, ProjectionElem::Deref))
        .then_some(place.local)
}

fn source(value: &Rvalue<'_>) -> Option<Local> {
    match value {
        Rvalue::Use(op, _) => direct(op.place()?),
        Rvalue::Ref(_, _, place) | Rvalue::Reborrow(_, _, place) | Rvalue::CopyForDeref(place) => {
            direct(*place)
        }
        _ => None,
    }
}

fn budget<'tcx>(walker: &Walker<'tcx>, ty: Ty<'tcx>) -> bool {
    ty.peel_refs()
        .ty_adt_def()
        .and_then(|adt| walker.rules.trusted_key(adt.did()))
        .as_deref()
        == Some("bloodlust::steps::Steps")
}

/// Only single-origin reborrows and moves carry provenance. A merge or an aggregate loses it
struct Origins {
    sources: HashMap<Local, Option<Local>>,
    args: usize,
}

impl Origins {
    fn new(body: &mir::Body<'_>) -> Self {
        let mut sources = HashMap::new();
        let mut assign = |place: Place<'_>, src| {
            sources
                .entry(place.local)
                .and_modify(|old| *old = None)
                .or_insert(src);
        };
        for data in body.basic_blocks.iter() {
            for statement in &data.statements {
                if let StatementKind::Assign(pair) = &statement.kind {
                    assign(pair.0, source(&pair.1));
                    if let Rvalue::RawPtr(_, place) = pair.1 {
                        assign(place, None);
                    }
                }
            }
            if let TerminatorKind::Call { destination, .. } = data.terminator().kind {
                assign(destination, None);
            }
        }
        Self {
            sources,
            args: body.arg_count,
        }
    }

    fn argument(&self, op: &Operand<'_>) -> Option<usize> {
        let mut local = direct(op.place()?)?;
        for _ in 0..=self.sources.len() {
            if (1..=self.args).contains(&local.as_usize()) {
                return (!self.sources.contains_key(&local)).then_some(local.as_usize());
            }
            local = (*self.sources.get(&local)?)?;
        }
        None
    }
}

impl Plan {
    pub(super) fn read<'tcx>(
        walker: &Walker<'tcx>,
        function: NodeId,
        mir: &mir::Body<'tcx>,
        body: &mut Body,
        instance: Instance<'tcx>,
        env: rustc_middle::ty::TypingEnv<'tcx>,
    ) -> Self {
        let concrete = |ty| super::visit::instantiate(walker.tcx, env, instance, ty);
        let parameters = mir
            .args_iter()
            .filter(|&local| {
                concrete(mir.local_decls[local].ty).is_some_and(|ty| budget(walker, ty))
            })
            .map(Local::as_usize)
            .collect::<Vec<_>>();
        let mut plan = Self {
            parameters,
            calls: vec![],
        };
        let origins = Origins::new(mir);
        let lending = walker.input.key(function) == Some(LEND);
        for (bb, data) in mir.basic_blocks.iter_enumerated() {
            let at = bb.as_usize();
            // a reference passed to a helper can outlive a write through a different reborrow
            if data.statements.iter().any(|s| {
                let StatementKind::Assign(pair) = &s.kind else {
                    return false;
                };
                let could_be_budget = |place: Place<'tcx>| {
                    concrete(place.ty(&mir.local_decls, walker.tcx).ty)
                        .is_none_or(|ty| budget(walker, ty))
                };
                (pair.0.is_indirect() && could_be_budget(pair.0))
                    || matches!(pair.1, Rvalue::RawPtr(_,place) if could_be_budget(place))
            }) {
                body.blocks[at].events.push(Event::Unknown(
                    Fact::Steps,
                    UnknownReason::UnsupportedOperation,
                ));
            }
            let End::Call { callee, .. } = body.blocks[at].end else {
                continue;
            };
            let (args, destination) = match &data.terminator().kind {
                TerminatorKind::Call {
                    args, destination, ..
                } => (args, Some(destination)),
                TerminatorKind::TailCall { args, .. } => (args, None),
                _ => continue,
            };
            let mut arguments = args
                .iter()
                .enumerate()
                .filter_map(|(i, arg)| Some((i + 1, origins.argument(&arg.node)?)))
                .collect::<Vec<_>>();
            // lend calls the supplied closure with exactly one argument, the part of self
            if lending
                && args.len() == 2
                && matches!(
                    args[1].node.ty(&mir.local_decls, walker.tcx).kind(),
                    rustc_middle::ty::Tuple(_)
                )
            {
                arguments = vec![(2, 1)];
            }
            let operation = walker.input.key(callee);
            // any library call with write access could replace the budget, even through
            // a second argument. User helpers have their writes checked in their own MIR
            if operation.is_some()
                && !matches!(operation, Some(TICK | MANY | LEND))
                && args.iter().any(|a| {
                    let Some(ty) = concrete(a.node.ty(&mir.local_decls, walker.tcx)) else {
                        return true;
                    };
                    match ty.kind() {
                        ty::Ref(_, inner, mir::Mutability::Mut)
                        | ty::RawPtr(inner, mir::Mutability::Mut) => budget(walker, *inner),
                        _ => false,
                    }
                })
            {
                body.blocks[at].events.push(Event::Unknown(
                    Fact::Steps,
                    UnknownReason::UnsupportedOperation,
                ));
            }
            let positive = match operation {
                Some(TICK) => true,
                Some(MANY) => {
                    matches!(args.get(1).map(|a| &a.node), Some(Operand::Constant(c)) if c.const_.try_to_scalar_int().is_some_and(|n| n.to_u64()!=0))
                }
                _ => false,
            };
            if arguments.is_empty() {
                continue;
            }
            let gate = destination
                .and_then(|dest| outcome(&walker.input, mir, body, bb, dest.as_local()?));
            let spend = match (gate, operation) {
                (Some(gate), Some(TICK | MANY)) if positive => match arguments.first() {
                    Some(&(1, parent)) => Spend::Tick { parent, gate },
                    _ => Spend::None,
                },
                (Some(gate), _) => Spend::Helper(gate),
                _ => Spend::None,
            };
            plan.calls.push(Call {
                at,
                callee,
                arguments,
                spend,
            });
        }
        plan
    }
}

/// Trace a single fresh result up to its decision. A join could reuse an earlier success
fn outcome(
    input: &Input,
    mir: &mir::Body<'_>,
    body: &Body,
    mut bb: BasicBlock,
    mut value: Local,
) -> Option<Gate> {
    let mut success = 0;
    let mut discriminant = false;
    let TerminatorKind::Call {
        target: Some(mut next),
        ..
    } = mir.basic_blocks[bb].terminator().kind
    else {
        return None;
    };
    let mut seen = HashSet::new();
    while seen.insert(next)
        && next.as_usize() != 0
        && mir.basic_blocks.predecessors()[next].as_slice() == [bb]
    {
        bb = next;
        let data = &mir.basic_blocks[bb];
        for statement in &data.statements {
            if let StatementKind::Assign(pair) = &statement.kind {
                if let Rvalue::Discriminant(place) = pair.1
                    && place.as_local() == Some(value)
                {
                    value = pair.0.as_local()?;
                    discriminant = true;
                } else if source(&pair.1) == Some(value) {
                    value = pair.0.as_local()?;
                } else if pair.0.local == value
                    || matches!(pair.1, Rvalue::RawPtr(_,p) if p.local == value)
                {
                    return None;
                }
            } else if matches!(
                statement.kind,
                StatementKind::SetDiscriminant { .. } | StatementKind::Intrinsic(_)
            ) {
                return None;
            }
        }
        let at = bb.as_usize();
        match &data.terminator().kind {
            TerminatorKind::Goto { target, .. } => next = *target,
            TerminatorKind::Drop { place, target, .. }
                if place.local != value && value == mir::RETURN_PLACE =>
            {
                next = *target
            }
            TerminatorKind::Call {
                args,
                destination,
                target: Some(target),
                ..
            } if args.first()?.node.place()?.as_local() == Some(value) && !discriminant => {
                let End::Call { callee, .. } = body.blocks[at].end else {
                    return None;
                };
                match input.key(callee)? {
                    "<core::result::Result as core::ops::try_trait::Try>::branch" => {}
                    "core::result::Result::is_ok" => {
                        success = 1;
                        discriminant = true;
                    }
                    "core::result::Result::is_err" => {
                        discriminant = true;
                    }
                    "core::result::Result::unwrap" | "core::result::Result::expect" => {
                        return Some(Gate::Unwrap(at));
                    }
                    _ => return None,
                }
                value = destination.as_local()?;
                next = *target;
            }
            TerminatorKind::SwitchInt { discr, targets }
                if discriminant && discr.place()?.as_local() == Some(value) =>
            {
                return Some(Gate::Select {
                    at,
                    success: targets.target_for_value(success).as_usize(),
                    failure: targets.target_for_value(1 - success).as_usize(),
                    propagates: returns_error(
                        input,
                        mir,
                        body,
                        bb,
                        targets.target_for_value(1 - success),
                    ),
                });
            }
            TerminatorKind::Return
                if value == mir::RETURN_PLACE
                    && !discriminant
                    && mir
                        .basic_blocks
                        .iter()
                        .filter(|b| {
                            matches!(
                                b.terminator().kind,
                                TerminatorKind::Return | TerminatorKind::TailCall { .. }
                            )
                        })
                        .count()
                        == 1 =>
            {
                return Some(Gate::Forward);
            }
            _ => return None,
        }
    }
    None
}

/// Recognize a helper that uses `?` and cannot return success without passing this test
fn returns_error(
    input: &Input,
    mir: &mir::Body<'_>,
    body: &Body,
    test: BasicBlock,
    mut bb: BasicBlock,
) -> bool {
    let dominators = mir.basic_blocks.dominators();
    if mir.basic_blocks.iter_enumerated().any(|(exit, data)| {
        matches!(
            data.terminator().kind,
            TerminatorKind::Return | TerminatorKind::TailCall { .. }
        ) && dominators.is_reachable(exit)
            && !dominators.dominates(test, exit)
    }) {
        return false;
    }
    let mut seen = HashSet::new();
    let mut error = false;
    while seen.insert(bb) {
        let data = &mir.basic_blocks[bb];
        if error
            && data.statements.iter().any(|s| {
                !matches!(
                    s.kind,
                    StatementKind::StorageDead(_)
                        | StatementKind::StorageLive(_)
                        | StatementKind::Nop
                )
            })
        {
            return false;
        }
        match data.terminator().kind {
            TerminatorKind::Goto { target, .. } => bb = target,
            TerminatorKind::Call {
                destination,
                target: Some(target),
                ..
            } if !error && destination.as_local() == Some(mir::RETURN_PLACE) => {
                let End::Call { callee, .. } = body.blocks[bb.as_usize()].end else {
                    return false;
                };
                if input.key(callee)
                    != Some(
                        "<core::result::Result as core::ops::try_trait::FromResidual>::from_residual",
                    )
                {
                    return false;
                }
                error = true;
                bb = target;
            }
            TerminatorKind::Return => return error,
            _ => return false,
        }
    }
    false
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Context {
    function: NodeId,
    trusted: Vec<usize>,
}

impl Context {
    fn target(&self, call: &Call) -> Context {
        let trusted = call
            .arguments
            .iter()
            .filter_map(|&(arg, parent)| self.trusted.contains(&parent).then_some(arg))
            .collect();
        Context {
            function: call.callee,
            trusted,
        }
    }
}

fn mark(body: &mut Body, id: NodeId, gate: Gate) {
    let local = |index| BlockId {
        function: id,
        index,
    };
    match gate {
        Gate::Select {
            at,
            success,
            failure,
            ..
        } => {
            body.blocks[at].end = End::Tick {
                success: local(success),
                failure: local(failure),
            }
        }
        Gate::Unwrap(at) => {
            let index = body.blocks.len();
            let End::Call {
                normal: Some(normal),
                ..
            } = &mut body.blocks[at].end
            else {
                unreachable!()
            };
            let success = std::mem::replace(normal, local(index));
            let mut charge = block(End::Tick {
                success,
                failure: local(index + 1),
            });
            charge.site = body.blocks[at].site.clone();
            body.blocks.extend([charge, block(End::Stop)]);
        }
        Gate::Forward => {}
    }
}

/// Each call uses its own argument mapping. Empty provenance can never acquire a charge
pub(super) fn specialize(
    input: &mut Input,
    graph: &Graph,
    names: &mut Namespace,
) -> HashMap<NodeId, NodeId> {
    let mut variants = HashMap::new();
    let mut queue = VecDeque::new();
    let mut entries = HashMap::new();
    for root in graph.roots().iter().filter(|root| root.contract.steps) {
        let Some(plan) = input.plans.get(&root.entry) else {
            continue;
        };
        let context = Context {
            function: root.entry,
            trusted: plan.parameters.clone(),
        };
        if context.trusted.is_empty() {
            continue;
        }
        let id = *variants.entry(context.clone()).or_insert_with(|| {
            queue.push_back(context);
            names.extra(root.entry)
        });
        entries.insert(root.entry, id);
    }
    let mut forwarding = HashMap::<NodeId, Vec<(NodeId, Gate)>>::new();
    let mut active = VecDeque::new();
    while let Some(context) = queue.pop_front() {
        let id = variants[&context];
        let mut body = renamed(&input.bodies[&context.function], id);
        for call in &input.plans[&context.function].calls {
            let target = context.target(call);
            if target.trusted.is_empty() || !input.plans.contains_key(&call.callee) {
                continue;
            }
            if variants.len() >= bloodlust_checker::graph::MAX_INSTANCES
                && !variants.contains_key(&target)
            {
                body.blocks[call.at]
                    .events
                    .push(Event::Unknown(Fact::Steps, UnknownReason::ExpansionCap));
                continue;
            }
            let child = *variants.entry(target.clone()).or_insert_with(|| {
                queue.push_back(target);
                names.extra(call.callee)
            });
            if let End::Call { callee, .. } = &mut body.blocks[call.at].end {
                *callee = child;
            }
            match call.spend {
                Spend::Tick { parent, gate } if context.trusted.contains(&parent) => {
                    active.push_back((id, gate))
                }
                Spend::Helper(gate) => forwarding.entry(child).or_default().push((id, gate)),
                _ => {}
            }
        }
        input.bodies.insert(id, body);
    }
    while let Some((id, gate)) = active.pop_front() {
        if matches!(
            gate,
            Gate::Forward
                | Gate::Select {
                    propagates: true,
                    ..
                }
        ) {
            active.extend(forwarding.remove(&id).unwrap_or_default());
        }
        mark(
            input.bodies.get_mut(&id).expect("specialized call"),
            id,
            gate,
        );
    }
    entries
}
