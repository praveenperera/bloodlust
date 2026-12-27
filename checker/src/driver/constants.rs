//! Finds executable code in constant operands, associated constants and static storage

use std::collections::HashSet;

use rustc_hir::def::DefKind;
use rustc_middle::{
    mir::{
        Const, ConstOperand, ConstValue, Location, Operand,
        interpret::{AllocId, GlobalAlloc, Scalar},
        visit::Visitor,
    },
    ty::{self, InstanceKind, ShimKind, Ty, TyCtxt, TypingEnv},
};
use rustc_span::Span;

use super::{
    BodyVisit, Callee, CapReached, Context, EdgeKind, EdgePath, Links, Operation, Walker,
    printed_path,
};
use crate::driver::walk::missing;

/// The compiler's visitor covers every operand position, including aggregate fields
#[derive(Default)]
pub(super) struct Constants<'tcx>(Vec<ConstOperand<'tcx>>);

impl<'tcx> Visitor<'tcx> for Constants<'tcx> {
    fn visit_operand(&mut self, operand: &Operand<'tcx>, location: Location) {
        match operand {
            Operand::Constant(_) => self.super_operand(operand, location),
            // places have a producer elsewhere, runtime checks produce only booleans
            Operand::Copy(_) | Operand::Move(_) | Operand::RuntimeChecks(_) => {}
        }
    }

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
        for operand in self.0.drain(..) {
            let raw = operand.const_;
            // function items are zero-sized and checked at calls or coercions
            if raw.ty().is_primitive() || matches!(raw.ty().kind(), ty::FnDef(..)) {
                continue;
            }
            let site = visit
                .walker
                .locate(operand.span, Operation::Constant(raw.ty()));
            let links = visit.walker.stored_constant(
                visit.context,
                visit.instantiate(raw),
                raw,
                operand.span,
            );
            visit.link_all(links, path, site)?;
        }
        Ok(())
    }
}

impl<'tcx> Walker<'tcx> {
    /// A scalar pointer and a pointer in an aggregate must reach the same check
    pub(in crate::driver) fn stored_constant(
        &self,
        context: Context,
        value: Option<Const<'tcx>>,
        raw: Const<'tcx>,
        span: Span,
    ) -> Links<'tcx> {
        let tcx = self.tcx;
        let env = self.env(context);
        let evaluated = value.and_then(|constant| match constant {
            Const::Val(value, _) => Some(value),
            Const::Ty(..) | Const::Unevaluated(..) => constant.eval(tcx, env, span).ok(),
        });
        match evaluated {
            Some(ConstValue::Scalar(Scalar::Ptr(ptr, _))) => {
                self.allocation(context, ptr.provenance.alloc_id())
            }
            Some(ConstValue::Indirect { alloc_id, .. } | ConstValue::Slice { alloc_id, .. }) => {
                self.allocation(context, alloc_id)
            }
            // no pointer provenance. The interface checks methods and drops separately
            Some(ConstValue::ZeroSized | ConstValue::Scalar(Scalar::Int(_))) => Vec::new(),
            None => {
                let ty = value.unwrap_or(raw).ty();
                if let Some(value) = value
                    && let Some(targets) = self.constant_returns(context, value)
                {
                    let mut links = vec![];
                    for target in targets {
                        let signature = tcx
                            .try_normalize_erasing_regions(
                                env,
                                target.ty(tcx, env).unnormalized_fn_sig(tcx),
                            )
                            .ok();
                        links.extend(self.callback_result(context, signature, Some(target.def)));
                        links.push((EdgeKind::Call, Callee::Known(target)));
                    }
                    return links;
                }
                if can_hold_code(tcx, env, ty) {
                    vec![missing(format!("constant {raw} of type {ty}"))]
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Follows provenance rather than interpreting addresses. Statics may refer to each other
    pub(super) fn allocation(&self, context: Context, first: AllocId) -> Links<'tcx> {
        let tcx = self.tcx;
        let mut links = Vec::new();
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
                        let env = self.env(context);
                        let ty = instance.ty(tcx, env);
                        let signature = match *ty.kind() {
                            ty::Closure(_, args) => Some(args.as_closure().sig()),
                            ty::FnDef(..) | ty::FnPtr(..) => tcx
                                .try_normalize_erasing_regions(env, ty.unnormalized_fn_sig(tcx))
                                .ok(),
                            _ => None,
                        };
                        links.extend(self.callback_result(context, signature, Some(instance.def)));
                        EdgeKind::Call
                    };
                    links.push((kind, Callee::Known(instance)));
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
                // type identifiers do not store callbacks
                GlobalAlloc::TypeId { .. } => continue,
                GlobalAlloc::Memory(allocation) => allocation,
                GlobalAlloc::Static(def) => {
                    if tcx.is_foreign_item(def) {
                        links.push(missing(format!("static {}", printed_path(tcx, def))));
                        continue;
                    }
                    let Ok(memory) = tcx.eval_static_initializer(def) else {
                        links.push(missing(format!(
                            "initializer of {}",
                            printed_path(tcx, def)
                        )));
                        continue;
                    };
                    // a mutable slot can hold a different callback after initialization
                    if memory.inner().mutability.is_mut() {
                        let env = TypingEnv::fully_monomorphized();
                        if matches!(tcx.def_kind(def), DefKind::Static { nested: true, .. })
                            || can_hold_code(tcx, env, ty::Instance::mono(tcx, def).ty(tcx, env))
                        {
                            links.push(missing(format!(
                                "mutable static {}",
                                printed_path(tcx, def)
                            )));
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
        links
    }

    /// A recipient can discard or replace the result of a pointer or vtable call
    pub(super) fn callback_result(
        &self,
        context: Context,
        signature: Option<ty::PolyFnSig<'tcx>>,
        target: Option<InstanceKind<'tcx>>,
    ) -> Links<'tcx> {
        let Some(signature) = signature else {
            return vec![missing("callback result".to_owned())];
        };
        let output = self
            .tcx
            .instantiate_bound_regions_with_erased(signature)
            .output();
        // LocalKey lends its slot as &T. Its private accessor uses a raw pointer
        // because the reference is valid only until thread destruction
        if let Some(InstanceKind::Shim(ShimKind::ClosureOnce { closure, .. })) = target
            && self.rules.native_tls(closure)
            && let ty::RawPtr(inner, _) = *output.kind()
        {
            let shared = Ty::new_imm_ref(self.tcx, self.tcx.lifetimes.re_erased, inner);
            return self.recipient_drops(context, shared);
        }
        self.recipient_drops(context, output)
    }
}

/// A value of unknown contents may contain a pointer even in a nested field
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
                // the element type of an erased buffer may survive only in a marker
                if adt.is_phantom_data() {
                    pending.push(args.type_at(0));
                }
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
            | ty::Pat(inner, _)
            | ty::Slice(inner)
            | ty::Ref(_, inner, _)
            | ty::RawPtr(inner, _) => pending.push(inner),
            // a function item has a fixed target and no stored address
            ty::Str
            | ty::Never
            | ty::FnDef(..)
            | ty::Bool
            | ty::Char
            | ty::Int(_)
            | ty::Uint(_)
            | ty::Float(_) => {}
            // opaque types and executable pointers cannot exclude a changed target
            ty::FnPtr(..)
            | ty::Dynamic(..)
            | ty::Foreign(..)
            | ty::UnsafeBinder(..)
            | ty::Coroutine(..)
            | ty::CoroutineClosure(..)
            | ty::CoroutineWitness(..)
            | ty::Alias(..)
            | ty::Param(..)
            | ty::Bound(..)
            | ty::Placeholder(..)
            | ty::Infer(..)
            | ty::Error(..) => return true,
        }
    }
    false
}
