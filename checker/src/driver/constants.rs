//! Finds executable code in constant operands, associated constants and static storage

use std::collections::HashSet;

use rustc_hir::def::DefKind;
use rustc_middle::{
    mir::{
        Const, ConstOperand, ConstValue, Location, Operand,
        interpret::{AllocId, GlobalAlloc, Scalar},
        visit::Visitor,
    },
    ty::{self, Instance, InstanceKind, ShimKind, Ty, TyCtxt, TypingEnv},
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

/// Code that a constant or a static stores
pub(in crate::driver) enum StoredCode<'tcx> {
    Function(Instance<'tcx>),
    /// Destructor behind a function pointer or in the table of a trait object
    Destructor(Instance<'tcx>),
    /// What cannot be followed, as shown to a user
    Missing(String),
}

impl<'tcx> Walker<'tcx> {
    pub(in crate::driver) fn stored_constant(
        &self,
        context: Context,
        value: Option<Const<'tcx>>,
        raw: Const<'tcx>,
        span: Span,
    ) -> Links<'tcx> {
        self.links(context, self.stored_code(context, value, raw, span))
    }

    pub(super) fn allocation(&self, context: Context, first: AllocId) -> Links<'tcx> {
        self.links(context, self.allocated_code(first))
    }

    /// Whoever reads the stored pointer can call it and drop what it returns
    fn links(&self, context: Context, code: Vec<StoredCode<'tcx>>) -> Links<'tcx> {
        let tcx = self.tcx;
        let env = self.env(context);
        let mut links = Vec::new();
        for code in code {
            match code {
                StoredCode::Function(instance) => {
                    let ty = instance.ty(tcx, env);
                    let signature = match *ty.kind() {
                        ty::Closure(_, args) => Some(args.as_closure().sig()),
                        ty::FnDef(..) | ty::FnPtr(..) => tcx
                            .try_normalize_erasing_regions(env, ty.unnormalized_fn_sig(tcx))
                            .ok(),
                        _ => None,
                    };
                    links.extend(self.callback_result(context, signature, Some(instance.def)));
                    links.push((EdgeKind::Call, Callee::Known(instance)));
                }
                StoredCode::Destructor(instance) => {
                    links.push((EdgeKind::Drop, Callee::Known(instance)));
                }
                StoredCode::Missing(operation) => links.push(missing(operation)),
            }
        }
        links
    }

    /// A scalar pointer and a pointer in an aggregate must reach the same check
    pub(in crate::driver) fn stored_code(
        &self,
        context: Context,
        value: Option<Const<'tcx>>,
        raw: Const<'tcx>,
        span: Span,
    ) -> Vec<StoredCode<'tcx>> {
        let tcx = self.tcx;
        let env = self.env(context);
        let evaluated = value.and_then(|constant| match constant {
            Const::Val(value, _) => Some(value),
            Const::Ty(..) | Const::Unevaluated(..) => constant.eval(tcx, env, span).ok(),
        });
        match evaluated {
            Some(ConstValue::Scalar(Scalar::Ptr(ptr, _))) => {
                self.allocated_code(ptr.provenance.alloc_id())
            }
            Some(ConstValue::Indirect { alloc_id, .. } | ConstValue::Slice { alloc_id, .. }) => {
                self.allocated_code(alloc_id)
            }
            // no pointer provenance. The interface checks methods and drops separately
            Some(ConstValue::ZeroSized | ConstValue::Scalar(Scalar::Int(_))) => Vec::new(),
            None => self.unevaluated_code(context, value, raw),
        }
    }

    /// Follows possible sources without asking the compiler for a value
    pub(in crate::driver) fn unevaluated_code(
        &self,
        context: Context,
        value: Option<Const<'tcx>>,
        raw: Const<'tcx>,
    ) -> Vec<StoredCode<'tcx>> {
        let ty = value.unwrap_or(raw).ty();
        if let Some(value) = value
            && let Some(targets) = self.constant_returns(context, value)
        {
            return targets.into_iter().map(StoredCode::Function).collect();
        }
        if can_hold_code(self.tcx, self.env(context), ty) {
            vec![StoredCode::Missing(format!("constant {raw} of type {ty}"))]
        } else {
            Vec::new()
        }
    }

    /// Follows provenance rather than interpreting addresses. Statics may refer to each other
    fn allocated_code(&self, first: AllocId) -> Vec<StoredCode<'tcx>> {
        let tcx = self.tcx;
        let mut code = Vec::new();
        let mut seen = HashSet::new();
        let mut pending = vec![first];
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let memory = match tcx.global_alloc(id) {
                GlobalAlloc::Function { instance } => {
                    code.push(match instance.def {
                        InstanceKind::Shim(ShimKind::DropGlue(..)) => {
                            StoredCode::Destructor(instance)
                        }
                        _ => StoredCode::Function(instance),
                    });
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
                        code.push(StoredCode::Missing(format!(
                            "static {}",
                            printed_path(tcx, def)
                        )));
                        continue;
                    }
                    let Ok(memory) = tcx.eval_static_initializer(def) else {
                        code.push(StoredCode::Missing(format!(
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
                            code.push(StoredCode::Missing(format!(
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
        code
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
    contains_code(tcx, CodeSearch::Contract(env), ty)
}

/// Before evaluation, even an erased pointer can carry a function address
pub(in crate::driver) fn may_store_code<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    if ty.is_primitive() || matches!(ty.kind(), ty::FnDef(..)) {
        return false;
    }
    contains_code(tcx, CodeSearch::BeforeEvaluation, ty)
}

#[derive(Clone, Copy)]
enum CodeSearch<'tcx> {
    Contract(TypingEnv<'tcx>),
    BeforeEvaluation,
}

fn contains_code<'tcx>(tcx: TyCtxt<'tcx>, search: CodeSearch<'tcx>, ty: Ty<'tcx>) -> bool {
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
            ty::RawPtr(..) | ty::Closure(..) | ty::Pat(..)
                if matches!(search, CodeSearch::BeforeEvaluation) =>
            {
                return true;
            }
            ty::Adt(adt, args) => {
                if adt.is_union() && matches!(search, CodeSearch::BeforeEvaluation) {
                    return true;
                }
                // the element type of an erased buffer may survive only in a marker
                if adt.is_phantom_data() {
                    pending.push(args.type_at(0));
                }
                for field in adt.all_fields() {
                    let field = field.ty(tcx, args);
                    match search {
                        CodeSearch::BeforeEvaluation => pending.push(field.skip_norm_wip()),
                        CodeSearch::Contract(env) => {
                            let Ok(ty) = tcx.try_normalize_erasing_regions(env, field) else {
                                return true;
                            };
                            pending.push(ty);
                        }
                    }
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
