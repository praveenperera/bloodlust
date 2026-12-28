//! Code that a caller-selected implementation can use through its arguments
//!
//! | Route | Collected by | Control |
//! |---|---|---|
//! | Value, field, borrow or capture | `handed` and `recipient_drops` | `oracle_lent_values_include_the_destructors_run_by_replacement` |
//! | Trait argument, supertrait or associated type | `interfaces` | `handed_interfaces_follow_gats_supertraits_and_cycles` |
//! | Method, closure or callback result | `callback` and `callback_result` | `handed_callback_results_can_lend_storage_without_a_capture` |
//! | Function pointer or trait object coercion | `BodyVisit::rvalue` | `oracle_generic_contracts_cover_the_work_of_their_inputs` |
//! | Constant operand, static or vtable | `Constants` and `allocation` | `handed_storage_follows_allocations_and_detects_mutable_slots` |
//! | Associated constant or default | `associated_constant` | `handed_constants_follow_inheritance_and_caller_ownership` |
//! | Thread-local storage | `BodyVisit::rvalue` and `allocation` | `oracle_constants_and_thread_locals_expose_stored_callbacks` |

#[path = "lent.rs"]
mod lent;

use std::collections::{HashSet, VecDeque};

use bloodlust_checker::graph::{EdgeKind, UnknownReason};
use rustc_middle::{
    mir::Const,
    ty::{self, AssocKind, GenericArgs, Instance, TraitRef, Ty, TyCtxt},
};
use rustc_span::def_id::DefId;

use super::{Callee, Context, Links, Walker, missing, printed_path};
use crate::driver::caller::inherited;

impl<'tcx> Walker<'tcx> {
    /// Covers both the method's parameters and the parameters of the trait itself
    pub fn handed(
        &mut self,
        context: Context,
        method: DefId,
        args: GenericArgs<'tcx>,
    ) -> Links<'tcx> {
        let tcx = self.tcx;
        let env = self.env(context);
        let mut links = Vec::new();
        let signature = tcx.fn_sig(method).instantiate(tcx, args);
        match tcx.try_normalize_erasing_regions(env, signature) {
            Ok(signature) => {
                let signature = tcx.instantiate_bound_regions_with_erased(signature);
                for &input in signature.inputs() {
                    links.extend(self.recipient_drops(context, input));
                }
            }
            Err(_) => links.push(missing(format!(
                "arguments to {}",
                printed_path(tcx, method)
            ))),
        }

        let mut bounds = Vec::new();
        for (clause, _) in tcx.clauses_of(method).instantiate(tcx, args) {
            let Ok(clause) = tcx.try_normalize_erasing_regions(env, clause) else {
                links.push(missing(format!("bound of {}", printed_path(tcx, method))));
                continue;
            };
            bounds.push(clause);
        }
        // normalization can turn `R::Task` into `Host` and erase the declaration
        // that gives the recipient permission to call `Task::run`
        let declared = tcx.instantiate_bound_regions_with_erased(signature.skip_norm_wip());
        for ty in declared
            .inputs()
            .iter()
            .flat_map(|ty| ty.walk())
            .filter_map(|arg| arg.as_type())
        {
            let ty::Alias(_, alias) = *ty.kind() else {
                continue;
            };
            let Some(projection) = alias.try_to_projection() else {
                continue;
            };
            let clauses = tcx
                .item_self_bounds(projection.kind)
                .instantiate(tcx, alias.args);
            match tcx.try_normalize_erasing_regions(env, clauses) {
                Ok(clauses) => bounds.extend(clauses.iter()),
                Err(_) => links.push(missing(format!("bounds of {ty}"))),
            }
        }
        let traits = bounds
            .into_iter()
            .filter_map(|clause| positive(tcx, clause));
        self.interfaces(context, traits, Access::Bound, &mut links);
        links
    }

    /// Each associated type gives the recipient a further interface, possibly cyclic
    fn interfaces(
        &mut self,
        context: Context,
        traits: impl IntoIterator<Item = TraitRef<'tcx>>,
        access: Access,
        links: &mut Links<'tcx>,
    ) {
        let tcx = self.tcx;
        let mut seen = HashSet::new();
        let mut pending =
            VecDeque::from_iter(traits.into_iter().map(|reference| (reference, access, 0)));
        while let Some((bound, access, depth)) = pending.pop_front() {
            let env = self.env(context);
            for reference in inherited(tcx, env, bound) {
                let Some(reference) = reference else {
                    links.push(missing(format!("supertrait of {bound}")));
                    continue;
                };
                if !seen.insert((reference, access)) {
                    continue;
                }
                // a recursive type can change its argument at every step and never repeat
                if depth >= 32
                    || seen.len() > 1024
                    || reference
                        .args
                        .iter()
                        .flat_map(|a| a.walk())
                        .nth(1024)
                        .is_some()
                {
                    links.push(missing(format!(
                        "associated types of {}",
                        printed_path(tcx, reference.def_id)
                    )));
                    return;
                }
                let supplied = matches!(context, Context::Generic(root, _) if self.callers[&root].supplies(tcx, reference));
                let traversal = self.rules.slice_traversal(env, reference);
                for item in tcx.associated_items(reference.def_id).in_definition_order() {
                    let id = item.def_id;
                    let caller_bound = supplied && access == Access::Bound;
                    // a vtable exposes only its slots. The slice rule checks the stored mapper via next
                    if item.is_fn()
                        && (caller_bound
                            || (traversal && Some(id) != tcx.lang_items().next_fn())
                            || (access == Access::Object
                                && !tcx
                                    .own_existential_vtable_entries(reference.def_id)
                                    .contains(&id)))
                    {
                        continue;
                    }
                    let args = match context {
                        Context::Generic(root, _) => self
                            .callers
                            .get_mut(&root)
                            .unwrap()
                            .callback_args(tcx, reference, id),
                        _ if tcx.generics_of(id).own_requires_monomorphization() => {
                            links.push(missing(format!("parameters of {}", printed_path(tcx, id))));
                            continue;
                        }
                        _ => reference
                            .args
                            .extend_to(tcx, id, |_, _| tcx.lifetimes.re_erased.into()),
                    };
                    match item.kind {
                        AssocKind::Fn { .. } => {
                            self.callback(context, reference, id, args, access, links);
                            continue;
                        }
                        AssocKind::Const { .. } => {
                            // associated constants have no slot in a trait object's vtable
                            if access == Access::Bound {
                                self.associated_constant(context, id, args, caller_bound, links);
                            }
                            continue;
                        }
                        AssocKind::Type { .. } => {}
                    }
                    let env = self.env(context);
                    // the recipient can obtain a known item even when the caller
                    // supplies the producer itself, as with I: Iterator<Item = &mut X>
                    if caller_bound {
                        let projected =
                            Ty::new_projection_from_args(tcx, ty::IsRigid::No, id, args);
                        match tcx.try_normalize_erasing_regions(
                            env,
                            ty::Unnormalized::new_wip(projected),
                        ) {
                            Ok(ty) if ty != projected => {
                                links.extend(self.recipient_drops(context, ty))
                            }
                            Ok(_) => {}
                            Err(_) => links.push(missing(format!("associated type {projected}"))),
                        }
                    }
                    let clauses = tcx.item_bounds(id).instantiate(tcx, args);
                    match tcx.try_normalize_erasing_regions(env, clauses) {
                        Ok(clauses) => pending.extend(
                            clauses
                                .iter()
                                .filter_map(|clause| positive(tcx, clause))
                                .map(|next| (next, Access::Bound, depth + 1)),
                        ),
                        Err(_) => {
                            links.push(missing(format!("bounds of {}", printed_path(tcx, id))))
                        }
                    }
                }
            }
        }
    }

    /// Reading an associated constant produces a new value even without a MIR operand here
    fn associated_constant(
        &self,
        context: Context,
        id: DefId,
        args: GenericArgs<'tcx>,
        caller_bound: bool,
        links: &mut Links<'tcx>,
    ) {
        let tcx = self.tcx;
        let raw = Const::from_unevaluated(tcx, id).instantiate(tcx, args);
        let Ok(value) = tcx.try_normalize_erasing_regions(self.env(context), raw) else {
            links.push(missing(format!("constant {}", printed_path(tcx, id))));
            return;
        };
        links.extend(self.recipient_drops(context, value.ty()));
        if !caller_bound {
            links.extend(self.stored_constant(context, Some(value), value, tcx.def_span(id)));
        }
    }

    fn callback(
        &self,
        context: Context,
        reference: TraitRef<'tcx>,
        method: DefId,
        args: GenericArgs<'tcx>,
        access: Access,
        links: &mut Links<'tcx>,
    ) {
        let tcx = self.tcx;
        // resolving the body under an unsatisfied equality can produce ill-typed
        // calls, for example an iterator of bytes partitioned as mutable references
        if tcx.instantiate_and_check_impossible_clauses((method, args))
            || tcx
                .clauses_of(method)
                .instantiate_own(tcx, args)
                .any(|(clause, _)| {
                    matches!(
                        clause.skip_norm_wip().kind().skip_binder(),
                        ty::ClauseKind::Projection(eq) if !matches!(eq.projection_term.self_ty().kind(), ty::Param(_))
                    )
                })
        {
            links.push(missing(format!(
                "requirements of {reference}::{}",
                tcx.item_name(method)
            )));
            return;
        }
        let callee = match access {
            Access::Bound => self.resolve(context, method, args),
            Access::Object => self.vtable_method(context, method, args),
        };
        if matches!(callee, Callee::Unresolved(..)) {
            links.push(missing(format!("{reference}::{}", tcx.item_name(method))));
        } else {
            links.push((EdgeKind::Call, callee));
            // a callback can return a value whose destructor runs in the recipient
            let result = tcx.fn_sig(method).instantiate(tcx, args);
            match tcx.try_normalize_erasing_regions(self.env(context), result) {
                Ok(signature) => {
                    let output = tcx
                        .instantiate_bound_regions_with_erased(signature)
                        .output();
                    links.extend(self.recipient_drops(context, output));
                }
                Err(_) => links.push(missing(format!(
                    "return of {reference}::{}",
                    tcx.item_name(method)
                ))),
            }
        }
    }
    /// A coercion can hide the target inside another value before it leaves this body
    pub fn object(&mut self, context: Context, source: Ty<'tcx>, target: Ty<'tcx>) -> Links<'tcx> {
        let tcx = self.tcx;
        let env = self.env(context);
        let (from, to) = match (source.kind(), target.kind()) {
            (ty::Ref(_, a, _) | ty::RawPtr(a, _), ty::Ref(_, b, _) | ty::RawPtr(b, _)) => (*a, *b),
            _ => match (source.boxed_ty(), target.boxed_ty()) {
                (Some(a), Some(b)) => (a, b),
                _ => return vec![missing(format!("coercion from {source} to {target}"))],
            },
        };
        let (from, to) = tcx.struct_lockstep_tails_for_codegen(from, to, env);
        let ty::Dynamic(predicates, _) = *to.kind() else {
            return Vec::new();
        };
        if from.is_trait() {
            return Vec::new();
        }
        let mut links = self.recipient_drops(context, from);
        if let Some(principal) = predicates.principal() {
            let bound =
                tcx.instantiate_bound_regions_with_erased(principal.with_self_ty(tcx, from));
            self.interfaces(context, [bound], Access::Object, &mut links);
        }
        links
    }

    /// A sized receiver can select a final blanket implementation even when rustc leaves
    /// the trait call open. Coerce that implementation under the same calling convention
    fn coerce(
        &self,
        context: Context,
        id: DefId,
        args: GenericArgs<'tcx>,
        adapter: impl Fn(DefId, GenericArgs<'tcx>) -> Option<Instance<'tcx>>,
    ) -> Callee<'tcx> {
        if let Some(instance) = adapter(id, args) {
            return Callee::Known(instance);
        }
        let selected = self.resolve(context, id, args);
        let Callee::Known(instance) = selected else {
            return selected;
        };
        match adapter(instance.def_id(), instance.args) {
            Some(target) => Callee::Known(target),
            None => {
                Callee::Unresolved(UnknownReason::UnresolvedGeneric, printed_path(self.tcx, id))
            }
        }
    }

    /// Resolves the slot, including a shim when the implementation alone tracks the caller
    pub fn vtable_method(
        &self,
        context: Context,
        method: DefId,
        args: GenericArgs<'tcx>,
    ) -> Callee<'tcx> {
        let tcx = self.tcx;
        let env = self.env(context);
        // rustc expects a selected implementation. Before monomorphization the choice
        // can still belong to the caller or depend on specialization
        self.coerce(context, method, args, |method, args| {
            Instance::try_resolve(tcx, env, method, args).ok()??;
            Some(Instance::expect_resolve_for_vtable(
                tcx,
                env,
                method,
                args,
                tcx.def_span(method),
            ))
        })
    }

    /// Includes the adapters rustc puts in the pointer for tracked functions and closures
    pub fn reified(&self, context: Context, ty: Ty<'tcx>) -> Callee<'tcx> {
        match *ty.kind() {
            ty::Closure(id, args) => Callee::Known(Instance::resolve_closure(
                self.tcx,
                id,
                args,
                ty::ClosureKind::FnOnce,
            )),
            ty::FnDef(id, args) if let Some(args) = args.no_bound_vars() => {
                self.coerce(context, id, args, |id, args| {
                    Instance::resolve_for_fn_ptr(self.tcx, self.env(context), id, args)
                })
            }
            _ => self.resolve_type(context, ty),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Access {
    Bound,
    Object,
}

fn positive<'tcx>(tcx: TyCtxt<'tcx>, clause: ty::Clause<'tcx>) -> Option<TraitRef<'tcx>> {
    let bound = tcx.instantiate_bound_regions_with_erased(clause.as_trait_clause()?);
    (bound.polarity == ty::ClausePolarity::Positive).then_some(bound.trait_ref)
}
