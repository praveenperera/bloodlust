//! Split only the interval that a real runtime guard measures

use std::collections::HashSet;

use bloodlust_checker::{
    bounds::{BlockId, Body, Edge, End, ReturnBudget},
    graph::NodeId,
};
use rustc_middle::mir::{
    self, BasicBlock, Operand, TerminatorKind,
    visit::{MutatingUseContext, PlaceContext, VisitPlacesWith, Visitor},
};

use super::{
    extract::{block, branch},
    visit::{Definition, trace},
    walk::Walker,
};

#[derive(Debug)]
pub(super) struct Guard {
    enter: usize,
    start: usize,
    limit: u64,
    drops: Vec<(usize, bool)>,
}

impl Guard {
    pub(super) fn recognize<'tcx>(
        walker: &Walker<'tcx>,
        mir: &mir::Body<'tcx>,
        body: &Body,
    ) -> Option<Self> {
        let called = |index: usize| match body.blocks[index].end {
            End::Call { callee, .. } => walker.input.key(callee),
            _ => None,
        };
        let mut entries = (0..mir.basic_blocks.len())
            .filter(|&i| called(i) == Some("bloodlust::meter::enter_budget"));
        let enter = entries.next()?;
        if entries.next().is_some() {
            return None;
        }
        let term = |i| {
            &mir.basic_blocks[BasicBlock::from_usize(i)]
                .terminator()
                .kind
        };
        let TerminatorKind::Call {
            args,
            destination,
            target: Some(start),
            ..
        } = term(enter)
        else {
            return None;
        };
        let local = destination.as_local()?;
        // check the actual argument, even for a manually written marker
        let limit = match trace(mir, &args.first()?.node)? {
            Definition::Constant(value) => {
                let mir::Const::Unevaluated(c, _) = value.const_ else {
                    return None;
                };
                (walker.rules.trusted_key(c.def)?.as_str() == "bloodlust::meter::Limits::NONE")
                    .then_some(0)?
            }
            Definition::Call(producer) => {
                let (id, args) = mir.basic_blocks.iter_enumerated().find_map(|(bb, data)| {
                    if let TerminatorKind::Call { func, args, .. } = &data.terminator().kind
                        && std::ptr::eq(func, producer)
                    {
                        return Some((bb.as_usize(), args));
                    }
                    None
                })?;
                if !matches!(
                    called(id)?,
                    "bloodlust::meter::Limits::requests" | "bloodlust::meter::Limits::both"
                ) {
                    return None;
                }
                let Operand::Constant(value) = &args.first()?.node else {
                    return None;
                };
                value.const_.try_to_scalar_int()?.to_u64()
            }
            Definition::Copy(_)
            | Definition::Field(..)
            | Definition::Parameter(_)
            | Definition::Unsize(..) => return None,
        };
        let mut writes = 0;
        let mut escaped = false;
        VisitPlacesWith(|place: mir::Place<'_>, context: PlaceContext| {
            if place.local == local && context.is_use() && !context.is_drop() {
                if matches!(context, PlaceContext::MutatingUse(MutatingUseContext::Call)) {
                    writes += 1;
                } else {
                    escaped = true;
                }
            }
        })
        .visit_body(mir);
        if escaped || writes != 1 {
            return None;
        }

        let mut drops = vec![];
        let mut seen = HashSet::new();
        let mut pending = vec![*start];
        while let Some(bb) = pending.pop() {
            if !seen.insert(bb) {
                continue;
            }
            let data = &mir.basic_blocks[bb];
            let i = bb.as_usize();
            if i == enter || i == 0 {
                return None;
            }
            match term(i) {
                TerminatorKind::Drop { place, .. } if place.as_local() == Some(local) => {
                    if !matches!(
                        body.blocks[i].end,
                        End::Call {
                            normal: Some(_),
                            ..
                        }
                    ) {
                        return None;
                    }
                    drops.push((i, data.is_cleanup));
                }
                TerminatorKind::Return | TerminatorKind::TailCall { .. } => return None,
                _ => pending.extend(data.terminator().successors()),
            }
        }
        Some(Self {
            enter,
            start: start.as_usize(),
            limit,
            drops,
        })
    }

    pub(super) fn split(self, wrapper: &mut Body, raw: NodeId, guarded: NodeId) -> (Body, Body) {
        // use the full, uncapped body to explain the function's own policy
        let original = renamed(wrapper, raw);
        let mut region = renamed(wrapper, guarded);
        let mut normal = Vec::new();
        let mut unwind = Vec::new();
        for (i, cleanup) in self.drops {
            let End::Call {
                normal: Some(next),
                unwind: panic,
                ..
            } = wrapper.blocks[i].end
            else {
                unreachable!()
            };
            region.blocks[i].end = if cleanup {
                unwind.push(Edge::Unwind(next));
                End::Unwind
            } else {
                normal.push(Edge::Normal(next));
                End::Return
            };
            unwind.push(Edge::Unwind(panic));
        }
        let End::Call {
            normal: Some(start),
            ..
        } = wrapper.blocks[self.enter].end
        else {
            unreachable!()
        };
        let at = |index| BlockId {
            function: start.function,
            index,
        };
        let next = wrapper.blocks.len();
        let invocation = End::Call {
            callee: guarded,
            normal: Some(at(next + 1)),
            unwind: at(next + 2),
        };
        unwind.push(Edge::Unwind(at(next + 3)));
        wrapper.blocks.extend([
            block(invocation),
            block(branch(normal)),
            block(branch(unwind)),
            block(End::Unwind),
        ]);
        if let End::Call {
            normal: Some(start),
            ..
        } = &mut wrapper.blocks[self.enter].end
        {
            start.index = next;
        }
        region.blocks[0] = block(branch([Edge::Normal(BlockId {
            function: guarded,
            index: self.start,
        })]));
        region.return_budget = Some(ReturnBudget {
            limit: self.limit,
            failure: BlockId {
                function: guarded,
                index: region.blocks.len(),
            },
        });
        region.blocks.push(block(End::Unwind));
        (original, region)
    }
}

/// Copy local transfers without changing a callee, even on a recursive call
pub(super) fn renamed(body: &Body, function: NodeId) -> Body {
    let mut body = body.clone();
    if let Some(budget) = &mut body.return_budget {
        budget.failure.function = function;
    }
    for block in &mut body.blocks {
        match &mut block.end {
            End::Branch(first, rest) => {
                for Edge::Normal(id) | Edge::Unwind(id) in std::iter::once(first).chain(rest) {
                    id.function = function;
                }
            }
            End::Call { normal, unwind, .. } => {
                if let Some(id) = normal {
                    id.function = function;
                }
                unwind.function = function;
            }
            End::Tick { success, failure } => {
                success.function = function;
                failure.function = function;
            }
            End::Return | End::Unwind | End::Stop => {}
        }
    }
    body
}
