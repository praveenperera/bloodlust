//! Evidence that an entry check has a live input and cannot run again inside the call

use std::collections::HashSet;

use bloodlust_checker::{machine::InputGuard, policy::InputExample};
use rustc_attr_ir::lang_items::LangItem;
use rustc_hir::def::DefKind;
use rustc_middle::{
    middle::{codegen_fn_attrs::CodegenFnAttrFlags, exported_symbols::ExportedSymbol},
    mir::TerminatorKind,
    ty::{self, Instance, InstanceKind, Ty, TyCtxt, TypingEnv},
};
use rustc_span::def_id::DefId;

use super::{
    marker::{self, MarkedItem},
    rules::intrinsics::INTRINSICS,
    standard,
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
        Err(guard) => guard,
        Ok(witness) => match closed(tcx, root, failure) {
            Err(guard) => guard,
            Ok(()) => InputGuard::Ready { witness },
        },
    };
    Some((Instance::mono(tcx, failure), evidence))
}

/// First non-standard Rust function with a fixed symbol name that LLVM could call and inline
pub(super) fn fixed_function(tcx: TyCtxt<'_>, is_executable: bool) -> Option<String> {
    if !is_executable {
        return None;
    }
    let mut found: Option<String> = None;
    let mut consider = |id: DefId| {
        if let Some(name) = is_fixed_fn(tcx, id)
            && found.as_ref().is_none_or(|old| &name < old)
        {
            found = Some(name);
        }
    };
    for owner in tcx.hir_crate_items(()).owners() {
        consider(owner.def_id.to_def_id());
    }
    for &krate in tcx.crates(()) {
        if standard::reviewed(tcx, krate) || super::from_sysroot(tcx, krate) {
            continue;
        }
        for &(symbol, _) in tcx
            .exported_non_generic_symbols(krate)
            .iter()
            .chain(tcx.exported_generic_symbols(krate))
        {
            let def_id = match symbol {
                ExportedSymbol::NonGeneric(id) | ExportedSymbol::Generic(id, _) => id,
                _ => continue,
            };
            consider(def_id);
        }
    }
    found
}

fn is_fixed_fn(tcx: TyCtxt<'_>, id: DefId) -> Option<String> {
    if !matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn) || tcx.is_foreign_item(id) {
        return None;
    }
    let attrs = tcx.codegen_fn_attrs(id);
    if attrs.flags.intersects(
        CodegenFnAttrFlags::RUSTC_STD_INTERNAL_SYMBOL
            | CodegenFnAttrFlags::ALLOCATOR
            | CodegenFnAttrFlags::ALLOCATOR_ZEROED,
    ) {
        return None;
    }
    if attrs.flags.contains(CodegenFnAttrFlags::NO_MANGLE) || attrs.symbol_name.is_some() {
        return Some(tcx.def_path_str(id));
    }
    None
}

fn scalar(ty: Ty<'_>) -> bool {
    ty.is_integral() || ty.is_bool()
}

fn param_name(tcx: TyCtxt<'_>, root: DefId, index: usize) -> String {
    tcx.fn_arg_idents(root)
        .get(index)
        .and_then(|ident| *ident)
        .map(|ident| ident.name.as_str().to_owned())
        .unwrap_or_else(|| format!("argument {}", index + 1))
}

fn witness(tcx: TyCtxt<'_>, root: DefId, input: DefId) -> Result<InputExample, InputGuard> {
    // an arbitrary element or unused argument might have no values at all
    let signature = tcx
        .fn_sig(root)
        .instantiate_identity()
        .skip_norm_wip()
        .skip_binder();
    let inputs = signature.inputs();
    if inputs.len() > 8 {
        return Err(InputGuard::UnsupportedParameter {
            name: param_name(tcx, root, 8),
        });
    }
    for (index, &ty) in inputs.iter().enumerate() {
        let name = param_name(tcx, root, index);
        if index == 0 && name == "self" {
            return Err(InputGuard::UnsupportedParameter { name });
        }
        if !scalar(ty)
            && !matches!(ty.kind(), ty::Ref(_, slice, ty::Mutability::Not) if matches!(slice.kind(), ty::Slice(t) if scalar(*t)))
        {
            return Err(InputGuard::UnsupportedParameter { name });
        }
    }
    let ty = tcx.type_of(input).instantiate_identity().skip_norm_wip();
    if !matches!(ty.kind(), ty::Ref(_, inner, _) if inner.is_str()) {
        return Err(InputGuard::NoWitness {});
    }
    let value = tcx
        .const_eval_poly(input)
        .map_err(|_| InputGuard::NoWitness {})?;
    let bytes = value
        .try_get_slice_bytes_for_diagnostics(tcx)
        .ok_or(InputGuard::NoWitness {})?;
    let text = std::str::from_utf8(bytes).map_err(|_| InputGuard::NoWitness {})?;
    if let Some(name) = text.strip_prefix("unsupported:") {
        return Err(InputGuard::UnsupportedParameter {
            name: name.to_owned(),
        });
    }
    text.parse().map_err(|_| InputGuard::NoWitness {})
}

/// Refuse every route back into this entry, including an inlined invocation. The final
/// machine check still has to follow all of the other guards, calls and panic paths
fn closed<'tcx>(tcx: TyCtxt<'tcx>, root: Instance<'tcx>, failure: DefId) -> Result<(), InputGuard> {
    let env = TypingEnv::fully_monomorphized();
    let mut seen = HashSet::new();
    let mut pending = vec![root];
    while let Some(owner) = pending.pop() {
        if !seen.insert(owner) {
            continue;
        }
        let owner_name = || tcx.def_path_str(owner.def_id());
        if seen.len() > 256 {
            return Err(InputGuard::Unresolved {
                operation: format!("call graph limit in `{}`", owner_name()),
            });
        }
        let id = owner.def_id();
        if !matches!(owner.def, InstanceKind::Item(_))
            || tcx.is_foreign_item(id)
            || tcx.is_coroutine(id)
            || !tcx.is_mir_available(id)
        {
            return Err(InputGuard::Unresolved {
                operation: format!("`{}`", owner_name()),
            });
        }
        let body = tcx.instance_mir(owner.def);
        for scope in &body.source_scopes {
            if let Some((callee, _)) = scope.inlined
                && callee.def_id() == root.def_id()
            {
                return Err(InputGuard::Reentry {});
            }
        }
        for block in body.basic_blocks.iter() {
            match &block.terminator().kind {
                TerminatorKind::Call { func, .. } | TerminatorKind::TailCall { func, .. } => {
                    let Some(ty) = instantiate(tcx, env, owner, func.ty(&body.local_decls, tcx))
                    else {
                        return Err(InputGuard::Unresolved {
                            operation: format!("uninstantiated call in `{}`", owner_name()),
                        });
                    };
                    let ty::FnDef(def, args) = *ty.kind() else {
                        return Err(InputGuard::Unresolved {
                            operation: format!("indirect call in `{}`", owner_name()),
                        });
                    };
                    let Some(args) = args.no_bound_vars() else {
                        return Err(InputGuard::Unresolved {
                            operation: format!("higher-ranked call in `{}`", owner_name()),
                        });
                    };
                    let Some(callee) = Instance::try_resolve(tcx, env, def, args).ok().flatten()
                    else {
                        return Err(InputGuard::Unresolved {
                            operation: format!(
                                "unresolved call to `{}` in `{}`",
                                tcx.def_path_str(def),
                                owner_name()
                            ),
                        });
                    };
                    let target = callee.def_id();
                    if target == root.def_id() || (target == failure && owner != root) {
                        return Err(InputGuard::Reentry {});
                    }
                    // a panic hook cannot run until a panic has already started
                    if target == failure
                        || tcx.is_lang_item(target, LangItem::PanicImpl)
                        || is_core_panic_helper(tcx, target)
                    {
                        continue;
                    }
                    if let InstanceKind::Intrinsic(intrinsic) = callee.def {
                        let Some(info) = tcx.intrinsic(intrinsic) else {
                            return Err(InputGuard::Unresolved {
                                operation: format!(
                                    "unknown intrinsic `{}` in `{}`",
                                    tcx.def_path_str(intrinsic),
                                    owner_name()
                                ),
                            });
                        };
                        let name = info.name.as_str();
                        if INTRINSICS.contains(&name) {
                            continue;
                        }
                        return Err(InputGuard::Unresolved {
                            operation: format!("intrinsic `{name}` in `{}`", owner_name()),
                        });
                    }
                    pending.push(callee);
                }
                TerminatorKind::Drop { place, .. } => {
                    let Some(ty) =
                        instantiate(tcx, env, owner, place.ty(&body.local_decls, tcx).ty)
                    else {
                        return Err(InputGuard::Unresolved {
                            operation: format!("uninstantiated drop in `{}`", owner_name()),
                        });
                    };
                    if ty.needs_drop(tcx, env) {
                        return Err(InputGuard::Unresolved {
                            operation: format!("drop of `{ty}` in `{}`", owner_name()),
                        });
                    }
                }
                TerminatorKind::InlineAsm { .. } => {
                    return Err(InputGuard::Unresolved {
                        operation: format!("inline assembly in `{}`", owner_name()),
                    });
                }
                TerminatorKind::Yield { .. } | TerminatorKind::CoroutineDrop => {
                    return Err(InputGuard::Unresolved {
                        operation: format!("coroutine operation in `{}`", owner_name()),
                    });
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Code behind a diverging function of the reviewed `core` runs only once a panic has started.
/// The machine reader still reports each call that is left in the file. `alloc` and `std` stay
/// out because they have hooks and `process::exit`. A type parameter could bring outside code
pub(super) fn is_core_panic_helper(tcx: TyCtxt<'_>, id: DefId) -> bool {
    standard::reviewed(tcx, id.krate)
        && tcx.crate_name(id.krate).as_str() == "core"
        && matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn)
        && !tcx.is_foreign_item(id)
        && !tcx.generics_of(id).requires_monomorphization(tcx)
        && tcx
            .fn_sig(id)
            .instantiate_identity()
            .skip_norm_wip()
            .skip_binder()
            .output()
            .is_never()
}
