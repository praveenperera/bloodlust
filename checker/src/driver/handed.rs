//! Code that a caller-selected implementation can use through its arguments

use std::collections::HashSet;

use bloodlust_checker::graph::{EdgeKind, UnknownReason};
use rustc_middle::ty::{self, GenericArgs, Instance, TraitRef, Ty};
use rustc_span::def_id::DefId;

use super::{Callee, Context, Walker, printed_path};
use crate::driver::caller::inherited;

type Links<'tcx> = Vec<(EdgeKind, Callee<'tcx>)>;

fn missing<'tcx>(operation: String) -> (EdgeKind, Callee<'tcx>) {
    (
        EdgeKind::Call,
        Callee::Unresolved(UnknownReason::HandedOver, operation),
    )
}

impl<'tcx> Walker<'tcx> {
    /// Covers both the method's parameters and the parameters of the trait itself
    pub fn handed(&mut self, root: DefId, method: DefId, args: GenericArgs<'tcx>) -> Links<'tcx> {
        let tcx = self.tcx;
        let context = Context::Generic(root);
        let env = context.env(tcx);
        let mut links = Vec::new();
        let signature = tcx.fn_sig(method).instantiate(tcx, args);
        match tcx.try_normalize_erasing_regions(env, signature) {
            Ok(signature) => {
                let signature = tcx.instantiate_bound_regions_with_erased(signature);
                for &input in signature.inputs() {
                    links.push((EdgeKind::Drop, self.resolve_glue(context, input)));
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
        let mut seen = HashSet::new();
        for clause in bounds {
            let Some(bound) = clause.as_trait_clause() else {
                continue;
            };
            let bound = tcx.instantiate_bound_regions_with_erased(bound);
            if bound.polarity != ty::ClausePolarity::Positive {
                continue;
            }
            for reference in inherited(tcx, env, bound.trait_ref) {
                let Some(reference) = reference else {
                    links.push(missing(format!("supertrait of {}", bound.trait_ref)));
                    continue;
                };
                if seen.insert(reference) && !self.callers[&root].supplies(tcx, env, reference) {
                    self.interface(context, reference, false, &mut links);
                }
            }
        }
        links
    }

    /// Links the implementation of each method available through a bound or a vtable
    fn interface(
        &mut self,
        context: Context,
        reference: TraitRef<'tcx>,
        object: bool,
        links: &mut Links<'tcx>,
    ) {
        let tcx = self.tcx;
        let id = reference.def_id;
        for item in tcx
            .associated_items(id)
            .in_definition_order()
            .filter(|item| item.is_fn())
        {
            let method = item.def_id;
            if object && !tcx.own_existential_vtable_entries(id).contains(&method) {
                continue;
            }
            let args = match context {
                Context::Generic(root) => self
                    .callers
                    .get_mut(&root)
                    .unwrap()
                    .callback_args(tcx, reference, method),
                // vtable methods have no type or const parameters of their own
                _ => reference
                    .args
                    .extend_to(tcx, method, |_, _| tcx.lifetimes.re_erased.into()),
            };
            let callee = self.resolve(context, method, args);
            if matches!(callee, Callee::Unresolved(..)) {
                links.push(missing(format!("{reference}::{}", tcx.item_name(method))));
            } else {
                links.push((EdgeKind::Call, callee));
                // a callback can return a value whose destructor runs in the recipient
                let result = tcx.fn_sig(method).instantiate(tcx, args);
                match tcx.try_normalize_erasing_regions(context.env(tcx), result) {
                    Ok(signature) => {
                        let output = tcx
                            .instantiate_bound_regions_with_erased(signature)
                            .output();
                        links.push((EdgeKind::Drop, self.resolve_glue(context, output)));
                    }
                    Err(_) => links.push(missing(format!(
                        "return of {reference}::{}",
                        tcx.item_name(method)
                    ))),
                }
            }
        }
    }

    /// A coercion can hide the target inside another value before it leaves this body
    pub fn object(&mut self, context: Context, source: Ty<'tcx>, target: Ty<'tcx>) -> Links<'tcx> {
        let tcx = self.tcx;
        let env = context.env(tcx);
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
        let mut links = vec![(EdgeKind::Drop, self.resolve_glue(context, from))];
        if let Some(principal) = predicates.principal() {
            let bound =
                tcx.instantiate_bound_regions_with_erased(principal.with_self_ty(tcx, from));
            for reference in inherited(tcx, env, bound) {
                match reference {
                    Some(reference) => self.interface(context, reference, true, &mut links),
                    None => links.push(missing(format!("supertrait of {bound}"))),
                }
            }
        }
        links
    }

    /// Includes closures coerced to function pointers
    pub fn reified(&self, context: Context, ty: Ty<'tcx>) -> Callee<'tcx> {
        match *ty.kind() {
            ty::Closure(id, args) => Callee::Known(Instance::new_raw(id, args)),
            _ => self.resolve_type(context, ty),
        }
    }
}
