//! Evidence that an entry check has a live input and cannot run again inside the call

use std::collections::HashSet;

use bloodlust_checker::{machine::InputGuard, policy::InputExample};
use rustc_attr_ir::lang_items::LangItem;
use rustc_hir::def::DefKind;
use rustc_middle::{
    mir::TerminatorKind,
    ty::{self, Instance, InstanceKind, Ty, TyCtxt, TypingEnv},
};
use rustc_span::def_id::DefId;

use super::{
    marker::{self, MarkedItem},
    visit::instantiate,
};

/// The constant is inside the cold function and both come from this exact expansion
pub(super) fn guard<'tcx>(
    tcx: TyCtxt<'tcx>,
    item: &MarkedItem,
    root: Instance<'tcx>,
) -> Option<(Instance<'tcx>, InputGuard)> {
    let mut found = None;
    for owner in tcx.hir_crate_items(()).owners() {
        let id = owner.def_id.to_def_id();
        if tcx.def_kind(id) != DefKind::Const {
            continue;
        }
        let failure = tcx.parent(id);
        if tcx.def_kind(failure) != DefKind::Fn || tcx.opt_parent(failure) != Some(root.def_id()) {
            continue;
        }
        let marked = tcx.hir_attr_map(owner).map.iter().any(|(_, attrs)| {
            attrs.iter().filter_map(marker::tool_attribute).any(|attr| {
                attr.path.segments.len() == 2
                    && attr.path.segments[1].as_str() == "witness"
                    && attr.span.ctxt() == item.expansion
                    && attr.span.from_expansion()
            })
        });
        if marked && found.replace((failure, id)).is_some() {
            return None;
        }
    }
    let (failure, input) = found?;
    if tcx.generics_of(failure).requires_monomorphization(tcx) {
        return None;
    }
    let evidence = match witness(tcx, root.def_id(), input) {
        None => InputGuard::NoWitness {},
        Some(_) if closed(tcx, root, failure).is_none() => InputGuard::Reentry {},
        Some(witness) => InputGuard::Ready { witness },
    };
    Some((Instance::mono(tcx, failure), evidence))
}

fn scalar(ty: Ty<'_>) -> bool {
    ty.is_integral() || ty.is_bool()
}

fn witness(tcx: TyCtxt<'_>, root: DefId, input: DefId) -> Option<InputExample> {
    // an arbitrary element or unused argument might have no values at all
    let signature = tcx
        .fn_sig(root)
        .instantiate_identity()
        .skip_norm_wip()
        .skip_binder();
    for &ty in signature.inputs() {
        if !scalar(ty)
            && !matches!(ty.kind(), ty::Ref(_, slice, _) if matches!(slice.kind(), ty::Slice(t) if scalar(*t)))
        {
            return None;
        }
    }
    let ty = tcx.type_of(input).instantiate_identity().skip_norm_wip();
    if !matches!(ty.kind(), ty::Ref(_, inner, _) if inner.is_str()) {
        return None;
    }
    let value = tcx.const_eval_poly(input).ok()?;
    let bytes = value.try_get_slice_bytes_for_diagnostics(tcx)?;
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

/// Refuse every route back into this entry, including an inlined invocation. The final
/// machine check still has to follow all of the other guards, calls and panic paths
fn closed<'tcx>(tcx: TyCtxt<'tcx>, root: Instance<'tcx>, failure: DefId) -> Option<()> {
    let env = TypingEnv::fully_monomorphized();
    let mut seen = HashSet::new();
    let mut pending = vec![root];
    while let Some(owner) = pending.pop() {
        if !seen.insert(owner) {
            continue;
        }
        if seen.len() > 256 {
            return None;
        }
        let id = owner.def_id();
        if !matches!(owner.def, InstanceKind::Item(_))
            || tcx.is_foreign_item(id)
            || tcx.is_coroutine(id)
            || !tcx.is_mir_available(id)
        {
            return None;
        }
        let body = tcx.instance_mir(owner.def);
        for scope in &body.source_scopes {
            if let Some((callee, _)) = scope.inlined
                && callee.def_id() == root.def_id()
            {
                return None;
            }
        }
        for block in body.basic_blocks.iter() {
            match &block.terminator().kind {
                TerminatorKind::Call { func, .. } | TerminatorKind::TailCall { func, .. } => {
                    let ty = instantiate(tcx, env, owner, func.ty(&body.local_decls, tcx))?;
                    let ty::FnDef(def, args) = *ty.kind() else {
                        return None;
                    };
                    let callee =
                        Instance::try_resolve(tcx, env, def, args.no_bound_vars()?).ok()??;
                    let target = callee.def_id();
                    if target == root.def_id() || (target == failure && owner != root) {
                        return None;
                    }
                    // a panic hook cannot run until a panic has already started
                    if target == failure
                        || tcx.is_lang_item(target, LangItem::Panic)
                        || tcx.is_lang_item(target, LangItem::PanicFmt)
                        || tcx.is_lang_item(target, LangItem::PanicImpl)
                    {
                        continue;
                    }
                    if let InstanceKind::Intrinsic(intrinsic) = callee.def
                        && matches!(
                            tcx.intrinsic(intrinsic)?.name.as_str(),
                            "add_with_overflow"
                                | "sub_with_overflow"
                                | "mul_with_overflow"
                                | "black_box"
                                | "atomic_store"
                                | "cold_path"
                                | "unlikely"
                                | "likely"
                                | "caller_location"
                        )
                    {
                        continue;
                    }
                    pending.push(callee);
                }
                TerminatorKind::Drop { place, .. } => {
                    let ty = instantiate(tcx, env, owner, place.ty(&body.local_decls, tcx).ty)?;
                    if ty.needs_drop(tcx, env) {
                        return None;
                    }
                }
                TerminatorKind::InlineAsm { .. }
                | TerminatorKind::Yield { .. }
                | TerminatorKind::CoroutineDrop => return None,
                _ => {}
            }
        }
    }
    Some(())
}
