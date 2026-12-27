//! Some constants depend on the size of an open type. Inspect every source
//! of the returned value without guessing the result of the size test

use std::collections::HashSet;

use rustc_hir::def::DefKind;
use rustc_middle::{
    mir::{
        CastKind, Const, Operand, RETURN_PLACE, Rvalue, StatementKind, TerminatorKind,
        visit::{MutatingUseContext, PlaceContext, Visitor},
    },
    ty::{self, Instance, InstanceKind, adjustment::PointerCoercion},
};

use super::{Callee, Context, LocalWrites, Walker, instantiate};

impl<'tcx> Walker<'tcx> {
    /// An empty set proves that the expression stores no code. Any unaccounted
    /// write, argument or indirect call invalidates the entire result
    pub(super) fn constant_returns(
        &self,
        context: Context,
        value: Const<'tcx>,
    ) -> Option<Vec<Instance<'tcx>>> {
        let Const::Unevaluated(uneval, _) = value else {
            return None;
        };
        let tcx = self.tcx;
        if !self.rules.is_standard(uneval.def) {
            return None;
        }
        let body = if let Some(index) = uneval.promoted {
            tcx.promoted_mir(uneval.def).get(index)?
        } else {
            if !matches!(
                tcx.def_kind(uneval.def),
                DefKind::AnonConst | DefKind::Const
            ) {
                return None;
            }
            tcx.mir_for_ctfe(uneval.def)
        };
        let owner = Instance::new_raw(uneval.def, uneval.args);
        let mut functions = vec![];
        let mut pending = vec![(body, owner, RETURN_PLACE)];
        let mut seen = HashSet::new();
        while let Some((body, owner, local)) = pending.pop() {
            if !seen.insert((owner, local)) || seen.len() > 64 {
                return None;
            }
            let mut writes = LocalWrites {
                local,
                sites: vec![],
            };
            writes.visit_body(body);
            if writes.sites.is_empty() {
                return None;
            }
            let source = |op: &Operand<'tcx>| {
                instantiate(tcx, self.env(context), owner, op.ty(&body.local_decls, tcx))
            };
            for (kind, location) in writes.sites {
                match kind {
                    PlaceContext::MutatingUse(MutatingUseContext::Store) => {
                        let StatementKind::Assign(assignment) =
                            &body.stmt_at(location).left()?.kind
                        else {
                            return None;
                        };
                        if assignment.0.as_local() != Some(local) {
                            return None;
                        }
                        match &assignment.1 {
                            Rvalue::Cast(
                                CastKind::PointerCoercion(PointerCoercion::ReifyFnPointer(_), _),
                                op,
                                _,
                            ) => {
                                let Callee::Known(target) = self.resolve_type(context, source(op)?)
                                else {
                                    return None;
                                };
                                if !matches!(target.def, InstanceKind::Item(_))
                                    || !self.rules.is_standard(target.def_id())
                                    || self.rules.find(target).is_some()
                                {
                                    return None;
                                }
                                functions.push(target);
                            }
                            Rvalue::Use(operand, _) => {
                                let next = operand.place()?.as_local()?;
                                if next.as_usize() <= body.arg_count {
                                    return None;
                                }
                                pending.push((body, owner, next));
                            }
                            // an empty array borrowed directly from a promoted local
                            // has no elements, even if its element type holds a pointer
                            Rvalue::Ref(_, _, place)
                                if place
                                    .as_local()
                                    .is_some_and(|v| v.as_usize() > body.arg_count)
                                    && matches!(body.local_decls[place.local].ty.kind(),ty::Array(_, n) if n.try_to_target_usize(tcx)==Some(0)) =>
                                {}
                            // an inactive union field is not a stored value
                            Rvalue::Aggregate(_, operands)
                                if operands
                                    .iter()
                                    .all(|op| source(op).is_some_and(|ty| ty.is_unit())) => {}
                            _ => return None,
                        }
                    }
                    PlaceContext::MutatingUse(MutatingUseContext::Call) => {
                        let TerminatorKind::Call {
                            func,
                            args,
                            destination,
                            ..
                        } = &body.basic_blocks[location.block].terminator().kind
                        else {
                            return None;
                        };
                        if !args.is_empty() || destination.as_local() != Some(local) {
                            return None;
                        }
                        let Callee::Known(next) = self.resolve_type(context, source(func)?) else {
                            return None;
                        };
                        let InstanceKind::Item(id) = next.def else {
                            return None;
                        };
                        if !self.rules.is_standard(id)
                            || !tcx.is_const_fn(id)
                            || tcx.intrinsic(id).is_some()
                        {
                            return None;
                        }
                        pending.push((tcx.mir_for_ctfe(id), next, RETURN_PLACE));
                    }
                    _ => return None,
                }
            }
        }
        Some(functions)
    }
}
