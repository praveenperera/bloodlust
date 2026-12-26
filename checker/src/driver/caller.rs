//! Work that can only be checked at a concrete call site

use std::{
    collections::{BTreeSet, HashSet},
    fmt::Display,
};

use bloodlust_checker::{policy::RootPath, report::CallerOperation};
use rustc_middle::{
    traits::{CodegenObligationError, ImplSource},
    ty::{
        self, EarlyBinder, GenericArgs, TraitRef, Ty, TyCtxt, TypeFoldable, TypeVisitableExt,
        TypingEnv, print::with_no_trimmed_paths,
    },
};
use rustc_span::{Symbol, def_id::DefId};
use rustc_trait_selection::traits::supertraits;

/// The same instance with parameters can have different bounds in two roots
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Context {
    /// No parameters remain
    Concrete,
    /// Parameters refer to the signature of this root
    Generic(DefId),
}

impl Context {
    /// Uses the root's assumptions even when resolving a call inside a helper
    pub fn env(self, tcx: TyCtxt<'_>) -> TypingEnv<'_> {
        match self {
            Self::Concrete => TypingEnv::fully_monomorphized(),
            Self::Generic(root) => TypingEnv::post_analysis(tcx, root),
        }
    }
}

/// Explicit bounds and the operations that depend on them, for a single root
pub struct Caller<'tcx> {
    /// Unique path of the annotated definition
    pub path: RootPath,
    /// Distinct operations encountered in this context
    pub operations: BTreeSet<CallerOperation>,
    written: HashSet<TraitRef<'tcx>>,
    display_args: GenericArgs<'tcx>,
}

impl<'tcx> Caller<'tcx> {
    /// Collects unelaborated clauses before rustc adds supertraits and other implications
    pub fn new(tcx: TyCtxt<'tcx>, root: DefId, path: RootPath) -> Self {
        let env = TypingEnv::post_analysis(tcx, root);
        let owners = [Some(root), tcx.generics_of(root).parent];
        let written = owners
            .into_iter()
            .flatten()
            .flat_map(|owner| tcx.explicit_clauses_of(owner).instantiate_own_identity())
            .filter_map(|(clause, _)| {
                let clause = tcx.try_normalize_erasing_regions(env, clause).ok()?;
                let bound = tcx.instantiate_bound_regions_with_erased(clause.as_trait_clause()?);
                (bound.polarity == ty::ClausePolarity::Positive).then_some(bound.trait_ref)
            })
            .collect();

        // two arguments of type `impl Clock` can be different clocks
        let display_args = GenericArgs::for_item(tcx, root, |param, _| {
            if param.kind.is_synthetic() {
                let name = Symbol::intern(&format!("impl#{}", param.index));
                Ty::new_param(tcx, param.index, name).into()
            } else {
                tcx.mk_param_from_def(param)
            }
        });
        Self {
            path,
            operations: BTreeSet::new(),
            written,
            display_args,
        }
    }

    /// Uses the inventory's parameter names only for presentation, never for resolution
    pub fn display<T: TypeFoldable<TyCtxt<'tcx>> + Display>(
        &self,
        tcx: TyCtxt<'tcx>,
        value: T,
    ) -> String {
        let named = EarlyBinder::bind(tcx, value)
            .instantiate(tcx, self.display_args)
            .skip_norm_wip();
        with_no_trimmed_paths!(named.to_string())
    }

    /// An unresolved specialization can have a body of its own. Match the whole trait
    /// reference and check who selects the receiver before assigning work to the caller
    pub fn method(
        &self,
        tcx: TyCtxt<'tcx>,
        env: TypingEnv<'tcx>,
        method: DefId,
        args: GenericArgs<'tcx>,
    ) -> Option<CallerOperation> {
        let trait_id = tcx.trait_of_assoc(method)?;
        let reference = TraitRef::from_assoc(tcx, trait_id, args);
        if !reference.has_non_region_param() {
            return None;
        }
        let written = self.written.contains(&reference);
        let receiver = reference.self_ty();
        let projected = if matches!(receiver.kind(), ty::Alias(..)) {
            // even an explicit bound on a projection cannot vouch for an unnamed owner
            let alias = self.projection(tcx, env, receiver)?;
            let bounds = tcx
                .item_self_bounds(alias.kind)
                .instantiate(tcx, alias.args);
            tcx.try_normalize_erasing_regions(env, bounds)
                .is_ok_and(|bounds| {
                    bounds.iter().any(|clause| {
                        let Some(bound) = clause.as_trait_clause() else {
                            return false;
                        };
                        let bound = tcx.instantiate_bound_regions_with_erased(bound);
                        bound.polarity == ty::ClausePolarity::Positive
                            && bound.trait_ref == reference
                    })
                })
        } else {
            false
        };
        let supplied = match tcx.codegen_select_candidate(env.as_query_input(reference)) {
            Ok(ImplSource::Param(_)) => written || projected,
            // rustc can see two candidates when the function repeats the associated type's own bound
            Err(CodegenObligationError::Ambiguity) => written && projected,
            _ => false,
        };
        supplied.then(|| {
            let name = tcx.item_name(method);
            let receiver = self.display(tcx, reference);
            CallerOperation::Call(format!("{receiver}::{name}"))
        })
    }

    /// A trait method returning `impl Trait` also projects an associated type. The owner
    /// itself must be supplied by the caller, not an implementation selected inside a helper
    pub fn projection(
        &self,
        tcx: TyCtxt<'tcx>,
        env: TypingEnv<'tcx>,
        ty: Ty<'tcx>,
    ) -> Option<ty::ProjectionAliasTy<'tcx>> {
        let ty::Alias(_, alias) = *ty.kind() else {
            return None;
        };
        let projection = alias.try_to_projection()?;
        let owner = alias.trait_ref(tcx);
        if !matches!(owner.self_ty().kind(), ty::Param(_))
            || !matches!(
                tcx.codegen_select_candidate(env.as_query_input(owner)),
                Ok(ImplSource::Param(_))
            )
        {
            return None;
        }
        self.written
            .iter()
            .any(|&bound| {
                bound.self_ty() == owner.self_ty()
                    && supertraits(tcx, ty::Binder::dummy(bound)).any(|candidate| {
                        tcx.instantiate_bound_regions_with_erased(candidate) == owner
                    })
            })
            .then_some(projection)
    }
}
