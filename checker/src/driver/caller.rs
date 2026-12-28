//! Work that can only be checked at a concrete call site

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt::Display,
};

use bloodlust_checker::{policy::RootPath, report::CallerOperation};
use rustc_middle::{
    traits::{CodegenObligationError, ImplSource},
    ty::{
        self, CallerBoundsIterator, EarlyBinder, GenericArgs, TraitRef, Ty, TyCtxt, TypeFoldable,
        TypeVisitableExt, TypingEnv, print::with_no_trimmed_paths,
    },
};
use rustc_span::{Symbol, def_id::DefId};
use rustc_trait_selection::traits::supertraits;

/// The same instance with parameters can have different bounds in two roots
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Context {
    /// No parameters remain
    Concrete,
    /// A closed helper of a generic root can still create callbacks
    Helper,
    /// A library body checked for all of its own type arguments
    Library(DefId),
    /// Parameters refer to the signature of this root
    Generic(DefId, Option<usize>),
}

/// Explicit bounds and the operations that depend on them, for a single root
pub struct Caller<'tcx> {
    /// Unique path of the annotated definition
    pub path: RootPath,
    /// Root assumptions plus the types and sizedness of fresh parameters
    pub env: TypingEnv<'tcx>,
    /// Distinct operations encountered in this context
    pub operations: BTreeSet<CallerOperation>,
    deterministic: bool,
    required: HashSet<TraitRef<'tcx>>,
    display_args: GenericArgs<'tcx>,
    callback_params: HashMap<DefId, ty::GenericArg<'tcx>>,
}

impl<'tcx> Caller<'tcx> {
    /// Starts from explicit clauses and includes their supertraits
    pub fn new(tcx: TyCtxt<'tcx>, root: DefId, path: RootPath, deterministic: bool) -> Self {
        let env = TypingEnv::post_analysis(tcx, root);
        let owners = [Some(root), tcx.generics_of(root).parent];
        let required = owners
            .into_iter()
            .flatten()
            .flat_map(|owner| tcx.explicit_clauses_of(owner).instantiate_own_identity())
            .filter_map(|(clause, _)| {
                let clause = tcx.try_normalize_erasing_regions(env, clause).ok()?;
                let bound = tcx.instantiate_bound_regions_with_erased(clause.as_trait_clause()?);
                (bound.polarity == ty::ClausePolarity::Positive).then_some(bound.trait_ref)
            })
            .flat_map(|bound| inherited(tcx, env, bound).flatten())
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
            env,
            operations: BTreeSet::new(),
            deterministic,
            required,
            display_args,
            callback_params: HashMap::new(),
        }
    }

    /// Only the variation check depends on the concrete storage of a copied parameter
    pub fn supplies_storage(&self, tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
        self.deterministic
            && (matches!(ty.kind(), ty::Param(_)) || self.projection(tcx, ty).is_some())
    }

    /// A callback can have type parameters of its own. Give them distinct indices so
    /// a parameter of the same name in the root cannot lend the callback its bounds
    pub fn callback_args(
        &mut self,
        tcx: TyCtxt<'tcx>,
        reference: TraitRef<'tcx>,
        method: DefId,
    ) -> GenericArgs<'tcx> {
        let mut added_param = false;
        let args = reference.args.extend_to(tcx, method, |param, _| {
            if matches!(param.kind, ty::GenericParamDefKind::Lifetime) {
                return tcx.lifetimes.re_erased.into();
            }
            *self.callback_params.entry(param.def_id).or_insert_with(|| {
                let mut fresh = param.clone();
                added_param = true;
                fresh.index = self.display_args.len() as u32;
                fresh.name =
                    Symbol::intern(&format!("{}::{}", tcx.def_path_str(method), param.name));
                let arg = tcx.mk_param_from_def(&fresh);
                self.display_args = tcx.mk_args_from_iter(self.display_args.iter().chain([arg]));
                arg
            })
        });
        if added_param {
            // canonicalization needs const types and GAT normalization needs sizedness
            let existing = self.env.param_env.caller_bounds().all_clauses(tcx);
            let types = tcx
                .clauses_of(method)
                .instantiate_own(tcx, args)
                .filter_map(|(clause, _)| {
                    let clause = clause.skip_norm_wip();
                    match clause.kind().skip_binder() {
                        ty::ClauseKind::ConstArgHasType(..) => Some(clause),
                        ty::ClauseKind::Trait(bound)
                            if tcx.lang_items().sized_trait() == Some(bound.trait_ref.def_id)
                                && self
                                    .callback_params
                                    .values()
                                    .any(|p| p.as_type() == Some(bound.self_ty())) =>
                        {
                            Some(clause)
                        }
                        _ => None,
                    }
                });
            self.env.param_env = ty::ParamEnv::new(tcx, existing.iter().chain(types));
        }
        args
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

    /// Identifies a parameter that only the recipient of a callback can instantiate
    pub fn callback_input(&self, args: GenericArgs<'tcx>) -> Option<ty::GenericArg<'tcx>> {
        args.iter()
            .flat_map(|arg| arg.walk())
            .find(|arg| self.callback_params.values().any(|param| param == arg))
    }

    /// An unresolved specialization can have a body of its own. Match the whole trait
    /// reference and check who selects the receiver before assigning work to the caller
    pub fn method(
        &self,
        tcx: TyCtxt<'tcx>,
        method: DefId,
        args: GenericArgs<'tcx>,
    ) -> Option<String> {
        let trait_id = tcx.trait_of_assoc(method)?;
        let reference = TraitRef::from_assoc(tcx, trait_id, args);
        self.supplies(tcx, reference).then(|| {
            let name = tcx.item_name(method);
            let receiver = self.display(tcx, reference);
            format!("{receiver}::{name}")
        })
    }

    /// Checks each owner in a chain such as `<<T as A>::B as C>::D`
    pub fn supplies(&self, tcx: TyCtxt<'tcx>, reference: TraitRef<'tcx>) -> bool {
        // a library assumption can help choose code, but cannot grant caller permissions
        let env = self.env;
        if !reference.has_non_region_param() {
            return false;
        }
        let written = self.required.contains(&reference);
        let receiver = reference.self_ty();
        let projected = if matches!(receiver.kind(), ty::Alias(..)) {
            // even an explicit bound on a projection cannot vouch for an unnamed owner
            let Some(alias) = self.projection(tcx, receiver) else {
                return false;
            };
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
                            && inherited(tcx, env, bound.trait_ref)
                                .flatten()
                                .any(|candidate| candidate == reference)
                    })
                })
        } else {
            false
        };
        match tcx.codegen_select_candidate(env.as_query_input(reference)) {
            Ok(ImplSource::Param(_)) => written || projected,
            // rustc can see two candidates when the function repeats the associated type's own bound
            Err(CodegenObligationError::Ambiguity) => written && projected,
            _ => false,
        }
    }

    /// A trait method returning `impl Trait` also projects an associated type
    pub fn projection(
        &self,
        tcx: TyCtxt<'tcx>,
        ty: Ty<'tcx>,
    ) -> Option<ty::ProjectionAliasTy<'tcx>> {
        let ty::Alias(_, alias) = *ty.kind() else {
            return None;
        };
        let projection = alias.try_to_projection()?;
        let owner = alias.trait_ref(tcx);
        if !matches!(owner.self_ty().kind(), ty::Param(_) | ty::Alias(..)) {
            return None;
        }
        self.supplies(tcx, owner).then_some(projection)
    }
}

/// Includes only supertraits on this receiver, with every type argument substituted
pub fn inherited<'tcx>(
    tcx: TyCtxt<'tcx>,
    env: TypingEnv<'tcx>,
    bound: TraitRef<'tcx>,
) -> impl Iterator<Item = Option<TraitRef<'tcx>>> {
    supertraits(tcx, ty::Binder::dummy(bound)).map(move |candidate| {
        let candidate = tcx.instantiate_bound_regions_with_erased(candidate);
        tcx.try_normalize_erasing_regions(env, ty::Unnormalized::new_wip(candidate))
            .ok()
    })
}
