//! Finds executable code in constant operands before it escapes through a caller's method

use std::collections::HashSet;

use rustc_hir::def::DefKind;
use rustc_middle::{
    mir::{
        ConstOperand, ConstValue, Location,
        interpret::{AllocId, GlobalAlloc, Scalar},
        visit::Visitor,
    },
    ty::{self, InstanceKind, ShimKind, Ty, TyCtxt, TypingEnv},
};

use super::{
    BodyVisit, Callee, CapReached, EdgeKind, EdgePath, Operation, UnknownReason, printed_path,
};

/// The compiler's visitor covers every operand position, including aggregate fields
#[derive(Default)]
pub(super) struct Constants<'tcx>(Vec<ConstOperand<'tcx>>);

impl<'tcx> Visitor<'tcx> for Constants<'tcx> {
    fn visit_const_operand(&mut self, constant: &ConstOperand<'tcx>, _: Location) {
        self.0.push(*constant);
    }
}

impl<'tcx> Constants<'tcx> {
    pub(super) fn link(
        &mut self,
        visit: &mut BodyVisit<'_, 'tcx>,
        path: EdgePath,
    ) -> Result<(), CapReached> {
        let tcx = visit.walker.tcx;
        let env = visit.walker.env(visit.context);
        for operand in self.0.drain(..) {
            let raw = operand.const_;
            // function items are zero-sized and are checked at calls or coercions
            if raw.ty().is_primitive() || matches!(raw.ty().kind(), ty::FnDef(..)) {
                continue;
            }
            let value = visit.instantiate(raw);
            let site = visit
                .walker
                .locate(operand.span, Operation::Constant(operand.const_.ty()));
            let Some(value) = value.and_then(|c| c.eval(tcx, env, operand.span).ok()) else {
                let ty = value.map_or(raw.ty(), |c| c.ty());
                if can_hold_code(tcx, env, ty) {
                    visit.unknown(
                        UnknownReason::HandedOver,
                        format!("constant {raw} of type {ty}"),
                        site,
                    );
                }
                continue;
            };
            let id = match value {
                ConstValue::Scalar(Scalar::Ptr(ptr, _)) => ptr.provenance.alloc_id(),
                ConstValue::Indirect { alloc_id, .. } | ConstValue::Slice { alloc_id, .. } => {
                    alloc_id
                }
                ConstValue::ZeroSized | ConstValue::Scalar(Scalar::Int(_)) => continue,
            };
            visit.allocation(id, operand, path)?;
        }
        Ok(())
    }
}

impl<'tcx> BodyVisit<'_, 'tcx> {
    /// Follows provenance rather than interpreting addresses. Statics may refer to each other
    fn allocation(
        &mut self,
        first: AllocId,
        operand: ConstOperand<'tcx>,
        path: EdgePath,
    ) -> Result<(), CapReached> {
        let tcx = self.walker.tcx;
        let site = self
            .walker
            .locate(operand.span, Operation::Constant(operand.const_.ty()));
        let mut seen = HashSet::new();
        let mut pending = vec![first];
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let memory = match tcx.global_alloc(id) {
                GlobalAlloc::Function { instance } => {
                    let kind = if matches!(instance.def, InstanceKind::Shim(ShimKind::DropGlue(..)))
                    {
                        EdgeKind::Drop
                    } else {
                        let env = self.walker.env(self.context);
                        let ty = instance.ty(tcx, env);
                        let signature = match *ty.kind() {
                            ty::Closure(_, args) => Some(args.as_closure().sig()),
                            ty::FnDef(..) | ty::FnPtr(..) => tcx
                                .try_normalize_erasing_regions(env, ty.unnormalized_fn_sig(tcx))
                                .ok(),
                            _ => None,
                        };
                        self.callback_result(signature, path, site.clone())?;
                        EdgeKind::Call
                    };
                    self.link(Callee::Known(instance), kind, path, site.clone())?;
                    continue;
                }
                GlobalAlloc::VTable(ty, predicates) => {
                    // the concrete table contains the destructor and every callable method
                    let principal = predicates
                        .principal()
                        .map(|p| tcx.instantiate_bound_regions_with_erased(p));
                    pending.push(tcx.vtable_allocation((ty, principal)));
                    continue;
                }
                GlobalAlloc::TypeId { .. } => continue,
                GlobalAlloc::Memory(allocation) => allocation,
                GlobalAlloc::Static(def) => {
                    if tcx.is_foreign_item(def) || tcx.is_thread_local_static(def) {
                        self.unknown(
                            UnknownReason::HandedOver,
                            format!("static {}", printed_path(tcx, def)),
                            site.clone(),
                        );
                        continue;
                    }
                    let Ok(memory) = tcx.eval_static_initializer(def) else {
                        self.unknown(
                            UnknownReason::HandedOver,
                            format!("initializer of {}", printed_path(tcx, def)),
                            site.clone(),
                        );
                        continue;
                    };
                    // a mutable slot can hold a different callback after initialization
                    if memory.inner().mutability.is_mut() {
                        let env = TypingEnv::fully_monomorphized();
                        if matches!(tcx.def_kind(def), DefKind::Static { nested: true, .. })
                            || can_hold_code(tcx, env, ty::Instance::mono(tcx, def).ty(tcx, env))
                        {
                            self.unknown(
                                UnknownReason::HandedOver,
                                format!("mutable static {}", printed_path(tcx, def)),
                                site.clone(),
                            );
                        }
                    }
                    memory
                }
            };
            pending.extend(
                memory
                    .inner()
                    .provenance()
                    .ptrs()
                    .values()
                    .map(|p| p.alloc_id()),
            );
        }
        Ok(())
    }
}

/// Only used when the value is unknown. Look through fields, not phantom type arguments
fn can_hold_code<'tcx>(tcx: TyCtxt<'tcx>, env: TypingEnv<'tcx>, ty: Ty<'tcx>) -> bool {
    let mut pending = vec![ty];
    let mut seen = HashSet::new();
    while let Some(ty) = pending.pop() {
        if !seen.insert(ty) {
            continue;
        }
        if !tcx.recursion_limit().value_within_limit(seen.len()) {
            return true;
        }
        match *ty.kind() {
            ty::Adt(adt, args) => {
                for field in adt.all_fields() {
                    let Ok(ty) = tcx.try_normalize_erasing_regions(env, field.ty(tcx, args)) else {
                        return true;
                    };
                    pending.push(ty);
                }
            }
            ty::Tuple(types) => pending.extend(types.iter()),
            // the closure body is known at the call or coercion, its captures can vary
            ty::Closure(_, args) => pending.extend(args.as_closure().upvar_tys().iter()),
            ty::Array(inner, _)
            | ty::Slice(inner)
            | ty::Ref(_, inner, _)
            | ty::RawPtr(inner, _) => pending.push(inner),
            ty::Str | ty::Never | ty::FnDef(..) => {}
            _ if ty.is_primitive() => {}
            _ => return true,
        }
    }
    false
}
