//! Closed dispatch for private traits of the reviewed standard library
//!
//! Rustc can omit whole foreign buckets from the children of its specialization
//! graph. Start from all impls and walk upwards. The parent links for foreign
//! impls come from metadata, including when no local impl uses that bucket

use rustc_middle::{
    traits::{ImplSource, specialization_graph::Node},
    ty::{
        self, CallerBoundsIterator, EarlyBinder, GenericArgs, Instance, TraitRef, TyCtxt,
        TypeVisitableExt, fast_reject::DeepRejectCtxt,
    },
};
use rustc_span::{DUMMY_SP, def_id::DefId};
use rustc_trait_selection::{
    infer::TyCtxtInferExt,
    traits::{ObligationCause, ObligationCtxt},
};

use super::{Callee, Context, Walker};

/// One possible body and the conditions under which it can run
pub(in crate::driver) struct Target<'tcx> {
    /// Method selected on this path
    pub(in crate::driver) instance: Instance<'tcx>,
    /// Type environment for this instance and its callees
    pub(in crate::driver) assumptions: Assumptions<'tcx>,
}

/// Whether a branch still uses the original root parameters
pub(in crate::driver) enum Assumptions<'tcx> {
    /// Extra premises for this path only
    Additional(Vec<ty::Clause<'tcx>>),
    /// Body checked under its own signature without caller permissions
    Independent(DefId),
}

impl<'tcx> Walker<'tcx> {
    /// Extra predicates are local to the branch and form part of the invocation key
    pub(in crate::driver) fn branch(
        &mut self,
        context: Context,
        assumptions: Assumptions<'tcx>,
    ) -> Context {
        let extra = match assumptions {
            Assumptions::Independent(owner) => return Context::Library(owner),
            Assumptions::Additional(extra) => extra,
        };
        let Context::Generic(root, parent) = context else {
            return context;
        };
        if extra.is_empty() {
            return context;
        }
        let mut assumptions = parent
            .map(|i| self.assumptions_by_branch[i].clone())
            .unwrap_or_default();
        for clause in extra {
            if !assumptions.contains(&clause) {
                assumptions.push(clause);
            }
        }
        let branches = &mut self.assumptions_by_branch;
        let index = branches
            .iter()
            .position(|x| x == &assumptions)
            .unwrap_or_else(|| {
                branches.push(assumptions);
                branches.len() - 1
            });
        Context::Generic(root, Some(index))
    }

    fn closed_trait(&self, id: DefId) -> bool {
        self.rules.is_standard(id) && !self.tcx.visibility(id).is_public()
    }

    pub(super) fn specializations(
        &self,
        context: Context,
        method: DefId,
        args: GenericArgs<'tcx>,
    ) -> Option<Vec<Target<'tcx>>> {
        match context {
            Context::Generic(root, _) if self.callers[&root].callback_input(args).is_none() => (),
            Context::Library(_) => (),
            _ => return None,
        };
        let tcx = self.tcx;
        let trait_id = tcx.trait_of_assoc(method)?;
        let reference = TraitRef::from_assoc(tcx, trait_id, args);
        let env = self.env(context);
        // unstable public traits are still open. An unsized Self can use a vtable
        if !self.closed_trait(trait_id)
            || !reference.has_non_region_param()
            || !(reference.self_ty().is_sized(tcx, env)
                || matches!(reference.self_ty().kind(), ty::Slice(_)))
        {
            return None;
        }
        let selected = match tcx.codegen_select_candidate(env.as_query_input(reference)) {
            Ok(ImplSource::UserDefined(data)) => Some(data.impl_def_id),
            Ok(ImplSource::Param(_)) | Err(_) => None,
            _ => return None,
        };
        let mut targets = vec![];
        for id in tcx.all_impls(trait_id) {
            if !self.rules.is_standard(id) {
                return None;
            }
            let ancestors = tcx.trait_def(trait_id).ancestors(tcx, id).ok()?;
            if let Some(base) = selected
                && !ancestors.into_iter().any(|n| n.def_id() == base)
            {
                continue;
            }
            // structural mismatches alone can exclude an impl here. Parameters
            // on either side stand for any type, and regions cannot distinguish impls
            if Some(id) != selected
                && !DeepRejectCtxt::relate_infer_infer(tcx)
                    .args_may_unify(reference.args, tcx.impl_trait_ref(id).skip_binder().args)
            {
                continue;
            }
            // a method choice does not determine a separately specialized
            // projection or constant. Never substitute a default for either
            for item in tcx.associated_items(trait_id).in_definition_order() {
                if !item.is_fn() && !ancestors.leaf_def(tcx, item.def_id)?.is_final() {
                    return None;
                }
            }
            let leaf = ancestors.leaf_def(tcx, method)?;
            let owner = leaf.item.def_id;
            if !self.rules.is_standard(owner) {
                return None;
            }
            let subst = substitutions(tcx, env, reference, id);
            // an open T can match a structured receiver such as [U; N].
            // Check that body for every U and N under its own predicates.
            // No bound on U can authorize work on behalf of the original T
            if subst.is_none() || matches!(context, Context::Library(_)) {
                let args = GenericArgs::identity_for_item(tcx, owner);
                let instance = Instance::new_raw(owner, args);
                if self.rules.find(instance).is_some() {
                    return None;
                }
                targets.push(Target {
                    instance,
                    assumptions: Assumptions::Independent(owner),
                });
                continue;
            }
            let subst = subst?;
            if Some(id) != selected && self.impossible_bound(env, id, subst, 0) {
                continue;
            }
            let parent = match leaf.defining_node {
                Node::Trait(_) => reference.args,
                Node::Impl(def) if def == id => subst,
                Node::Impl(def) => substitutions(tcx, env, reference, def)?,
            };
            let args = args.rebase_onto(tcx, trait_id, parent);
            if !tcx.check_args_compatible(owner, args) {
                return None;
            }
            let instance = Instance::new_raw(owner, args);
            if self.rules.find(instance).is_some() {
                return None;
            }
            // only add missing premises. Restating an already selected implementation
            // as an assumption could hide the actual method behind a parameter
            let mut assumptions = vec![];
            for clause in tcx.param_env(id).caller_bounds().all_clauses(tcx).iter() {
                let clause = EarlyBinder::bind(tcx, clause)
                    .instantiate(tcx, subst)
                    .skip_norm_wip();
                if let Some(bound) = clause.as_trait_clause() {
                    let bound = tcx.instantiate_bound_regions_with_erased(bound);
                    if bound.polarity != ty::ClausePolarity::Positive {
                        return None;
                    }
                    if bound.trait_ref.has_non_region_param()
                        && tcx
                            .codegen_select_candidate(env.as_query_input(bound.trait_ref))
                            .is_err()
                    {
                        assumptions.push(clause);
                    }
                }
            }
            targets.push(Target {
                instance,
                assumptions: Assumptions::Additional(assumptions),
            });
        }
        (!targets.is_empty()).then_some(targets)
    }

    /// Coherence leaves room for future upstream implementations. With this
    /// sysroot fixed, a downstream crate cannot implement a foreign unary
    /// trait on a foreign non-fundamental container, even for its own elements.
    /// Follow obligations such as Map<I, F>: SourceIter down to the iterator
    fn impossible_bound(
        &self,
        env: ty::TypingEnv<'tcx>,
        id: DefId,
        args: GenericArgs<'tcx>,
        depth: usize,
    ) -> bool {
        let tcx = self.tcx;
        if depth == 12 {
            return false;
        }
        tcx.clauses_of(id)
            .instantiate(tcx, args)
            .into_iter()
            .any(|(clause, _)| {
                let Some(bound) = clause.skip_norm_wip().as_trait_clause() else {
                    return false;
                };
                let bound = tcx.instantiate_bound_regions_with_erased(bound);
                let reference = bound.trait_ref;
                let trait_id = reference.def_id;
                let Some(adt) = reference.self_ty().ty_adt_def() else {
                    return false;
                };
                if bound.polarity != ty::ClausePolarity::Positive
                    || reference.args.len() != 1
                    || adt.is_fundamental()
                    || !self.rules.is_standard(adt.did())
                    || !self.rules.is_standard(trait_id)
                    || tcx.trait_is_auto(trait_id)
                    || tcx.lang_items().from_def_id(trait_id).is_some()
                {
                    return false;
                }
                tcx.all_impls(trait_id).all(|candidate| {
                    let header = tcx.impl_trait_ref(candidate).skip_binder();
                    !DeepRejectCtxt::relate_infer_infer(tcx)
                        .args_may_unify(reference.args, header.args)
                        || substitutions(tcx, env, reference, candidate).is_some_and(|subst| {
                            self.impossible_bound(env, candidate, subst, depth + 1)
                        })
                })
            })
    }
}

/// Recover the implementation inputs only when the header round-trips
/// Otherwise check the independent body or leave an inherited call unknown
fn substitutions<'tcx>(
    tcx: TyCtxt<'tcx>,
    env: ty::TypingEnv<'tcx>,
    reference: TraitRef<'tcx>,
    id: DefId,
) -> Option<GenericArgs<'tcx>> {
    let (infcx, env) = tcx.infer_ctxt().build_with_typing_env(env);
    let args = infcx.fresh_args_for_item(DUMMY_SP, id);
    if !args.has_non_region_infer() {
        return Some(tcx.erase_and_anonymize_regions(args));
    }
    let ocx = ObligationCtxt::new(&infcx);
    let cause = ObligationCause::dummy();
    let header = ocx.normalize(&cause, env, tcx.impl_trait_ref(id).instantiate(tcx, args));
    ocx.eq(&cause, env, reference, header).ok()?;
    let args = tcx.erase_and_anonymize_regions(infcx.deeply_resolve_ignoring_regions(args));
    if args.has_infer() {
        return None;
    }
    let header = tcx
        .impl_trait_ref(id)
        .instantiate(tcx, args)
        .skip_norm_wip();
    (tcx.erase_and_anonymize_regions(header) == reference).then_some(args)
}

impl<'tcx> Callee<'tcx> {
    /// A constant can select any of these function items
    pub(in crate::driver) fn pointers(targets: Vec<Instance<'tcx>>) -> Self {
        Self::Alternatives(
            targets
                .into_iter()
                .map(|instance| Target {
                    instance,
                    assumptions: Assumptions::Additional(vec![]),
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use bloodlust_checker::{bounds::Event, graph::UnknownReason};
    use rustc_hir::def::DefKind;
    use rustc_middle::ty::{GenericArgs, Instance};

    use super::{Assumptions, Context, Walker};
    use crate::driver::{
        caller::Caller,
        marker, rules,
        tests::inspect_specialization,
        walk::{ExpansionLimits, Inputs, Invocation},
    };

    #[test]
    fn extra_bounds_do_not_escape_to_another_visit_of_the_same_helper() {
        inspect_specialization(
            "#[root] fn plain<T>(_: T) {} #[root] fn copy<T: Copy>(_: T) {}",
            |tcx| {
                let items = marker::discover(tcx).unwrap();
                let plain = items
                    .iter()
                    .find(|item| item.path.as_str() == "crate::plain<T>")
                    .unwrap();
                let copy = items
                    .iter()
                    .find(|item| item.path.as_str() == "crate::copy<T>")
                    .unwrap();
                let root = plain.def_id.to_def_id();
                let args = GenericArgs::identity_for_item(tcx, root);
                let instance = Instance::new_raw(root, args);
                let plain_context = Context::Generic(root, None);
                for reversed in [false, true] {
                    let mut walker = Walker::new(tcx, ExpansionLimits::DEFAULT);
                    walker.callers.insert(
                        root,
                        Caller::new(tcx, root, plain.path.clone(), plain.contract.deterministic),
                    );
                    let extra = tcx
                        .explicit_clauses_of(copy.def_id)
                        .instantiate_own_identity()
                        .map(|(clause, _)| clause.skip_norm_wip())
                        .collect();
                    let copy_context = walker.branch(plain_context, Assumptions::Additional(extra));
                    let mut contexts = [plain_context, copy_context];
                    if reversed {
                        contexts.reverse();
                    }
                    for context in contexts {
                        let call = Invocation {
                            context,
                            instance,
                            inputs: Inputs::default(),
                        };
                        walker.intern(call);
                        walker.expand(call, None);
                    }
                    let id = |context| walker.node(context, instance, Inputs::default());
                    assert_ne!(id(copy_context), id(plain_context));
                    let caller_drop = |context| {
                        walker.input.bodies[&id(context)]
                            .blocks
                            .iter()
                            .flat_map(|b| &b.events)
                            .any(|e| matches!(e, Event::Unknown(_, UnknownReason::HandedOver)))
                    };
                    assert!(caller_drop(plain_context));
                    assert!(!caller_drop(copy_context));
                }
            },
        );
    }

    #[test]
    fn public_unstable_traits_remain_open_and_private_projections_are_final() {
        inspect_specialization("", |tcx| {
            let walker = Walker::new(tcx, ExpansionLimits::DEFAULT);
            let mut public_seen = false;
            let mut private_seen = false;
            for (id, name) in rules::definitions(&walker.rules) {
                if tcx.def_kind(id) != DefKind::Trait {
                    continue;
                }
                if name.ends_with("::TrustedRandomAccessNoCoerce") {
                    public_seen = true;
                    assert!(!walker.closed_trait(id));
                }
                if !walker.closed_trait(id) {
                    continue;
                }
                private_seen |= name.ends_with("::SpecExtend");
                for item in tcx
                    .associated_items(id)
                    .in_definition_order()
                    .filter(|item| !item.is_fn())
                {
                    for implementation in tcx.all_impls(id) {
                        let ancestors = tcx.trait_def(id).ancestors(tcx, implementation).unwrap();
                        let leaf = ancestors.leaf_def(tcx, item.def_id).unwrap();
                        assert!(leaf.is_final(), "{name} {:?}", item.def_id);
                    }
                }
            }
            assert!(public_seen && private_seen);
        });
    }
}
