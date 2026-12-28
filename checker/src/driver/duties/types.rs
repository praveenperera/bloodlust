//! Which types can lead to a value that must be finished

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

use rustc_attr_ir::lang_items::LangItem;
use rustc_middle::ty::{self, GenericArgs, Instance, Ty, TyCtxt, TypeVisitableExt, TypingEnv};
use rustc_span::def_id::{CrateNum, DefId, LOCAL_CRATE};

use super::super::{caller::Context, rules::RuleBook};

/// Question about a type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum View {
    /// Whether code that knows the type can come across such a value, for example by calling it
    Names,
    /// Whether a function that receives the type can take such a value away from its owner
    ///
    /// A shared reference only gives access to what is behind an `UnsafeCell`
    Hands,
    /// Whether the end of the value ends such a value as well
    Holds,
}

/// Largest number of distinct types inside one type before the answer is assumed to be yes
const MAX_PARTS: usize = 2_000;

/// Answers about types, remembered for the whole crate
pub struct Types<'tcx> {
    tcx: TyCtxt<'tcx>,
    /// Types whose own destructor is the loss
    seeds: Vec<DefId>,
    /// Types whose trait impls mention a watched value, which generic code can then obtain
    sources: HashSet<DefId>,
    /// An impl without any type of a crate, so every generic function can obtain a value
    is_open: bool,
    /// Crates of the reviewed standard library
    libraries: HashSet<CrateNum>,
    answers: HashMap<(Context, Ty<'tcx>, View), bool>,
}

impl<'tcx> Types<'tcx> {
    pub fn new(tcx: TyCtxt<'tcx>, seeds: Vec<DefId>, rules: &RuleBook<'tcx>) -> Self {
        Self {
            tcx,
            seeds,
            sources: HashSet::new(),
            is_open: false,
            libraries: tcx
                .crates(())
                .iter()
                .copied()
                .filter(|krate| rules.is_standard(krate.as_def_id()))
                .collect(),
            answers: HashMap::new(),
        }
    }

    /// Returns whether any expression or pattern of the checked crate has a type that leads to a value
    ///
    /// The types are known since the crate was type-checked, and a function can only hold a value that
    /// one of its expressions or patterns has
    pub fn occur(self) -> bool {
        let tcx = self.tcx;
        let known = RefCell::new(HashMap::new());
        tcx.hir_body_owners()
            .filter(|owner| !tcx.is_typeck_child(owner.to_def_id()))
            .any(|owner| {
                let env = TypingEnv::post_analysis(tcx, owner);
                tcx.typeck(owner).node_types().items().any(|(_, ty)| {
                    let ty = *ty;
                    // the bounds of each function decide what a parameter stands for
                    if ty.has_non_region_param() {
                        return self.inspect(env, ty, View::Names);
                    }
                    if let Some(answer) = known.borrow().get(&ty) {
                        return *answer;
                    }
                    let answer = self.inspect(env, ty, View::Names);
                    known.borrow_mut().insert(ty, answer);
                    answer
                })
            })
    }

    /// Adds the types that let generic code obtain a value
    pub fn with_sources(mut self, rules: &RuleBook<'tcx>) -> Self {
        self.find_sources(rules);
        self
    }

    /// Returns whether dropping the type itself is the loss
    pub fn is_seed(&self, ty: Ty<'tcx>) -> bool {
        ty.ty_adt_def()
            .is_some_and(|adt| self.seeds.contains(&adt.did()))
    }

    /// Generic code can obtain a value through an associated type or a method of its parameter
    ///
    /// The type of the parameter need not mention the value then
    fn find_sources(&mut self, rules: &RuleBook<'tcx>) {
        let tcx = self.tcx;
        let impls = std::iter::once(LOCAL_CRATE)
            .chain(tcx.crates(()).iter().copied())
            .filter(|krate| !rules.is_standard(krate.as_def_id()))
            .flat_map(|krate| tcx.trait_impls_in_crate(krate).iter().copied())
            .collect::<Vec<_>>();
        // an impl can lead to another one, so repeat until nothing is new
        loop {
            let known = (self.sources.len(), self.is_open);
            for &id in &impls {
                self.find_source(id, rules);
            }
            if known == (self.sources.len(), self.is_open) {
                return;
            }
            self.answers.clear();
        }
    }

    fn find_source(&mut self, id: DefId, rules: &RuleBook<'tcx>) {
        let tcx = self.tcx;
        let env = TypingEnv::post_analysis(tcx, id);
        let mut mentioned = false;
        for item in tcx.associated_items(id).in_definition_order() {
            let ty = if item.is_fn() {
                let signature = tcx
                    .fn_sig(item.def_id)
                    .instantiate_identity()
                    .skip_norm_wip();
                Ty::new_fn_ptr(tcx, signature)
            } else {
                tcx.type_of(item.def_id)
                    .instantiate_identity()
                    .skip_norm_wip()
            };
            mentioned |= self.inspect(env, ty, View::Names);
        }
        if !mentioned {
            return;
        }
        let owners = tcx
            .impl_trait_ref(id)
            .skip_binder()
            .args
            .types()
            .flat_map(|ty| ty.walk())
            .filter_map(|arg| arg.as_type()?.ty_adt_def())
            .map(|adt| adt.did())
            .filter(|owner| !rules.is_standard(*owner))
            .collect::<Vec<_>>();
        self.is_open |= owners.is_empty();
        self.sources.extend(owners);
    }

    /// Answers a question about one type
    pub fn ask(
        &mut self,
        context: Context,
        env: TypingEnv<'tcx>,
        ty: Ty<'tcx>,
        view: View,
    ) -> bool {
        if let Some(answer) = self.answers.get(&(context, ty, view)) {
            return *answer;
        }
        let answer = self.inspect(env, ty, view);
        self.answers.insert((context, ty, view), answer);
        answer
    }

    /// Returns whether an instance has to be visited because a value can pass through it
    pub fn concerns(
        &mut self,
        context: Context,
        env: TypingEnv<'tcx>,
        instance: Instance<'tcx>,
        rules: &RuleBook<'tcx>,
    ) -> bool {
        let tcx = self.tcx;
        let id = instance.def_id();
        let is_generic = instance.args.types().next().is_some();
        if self.is_open && is_generic && !rules.is_standard(id) {
            return true;
        }
        if let ty::InstanceKind::Shim(ty::ShimKind::DropGlue(_, Some(ty))) = instance.def {
            return self.ask(context, env, ty, View::Names);
        }
        if instance
            .args
            .types()
            .any(|ty| self.ask(context, env, ty, View::Names))
        {
            return true;
        }
        if !tcx.def_kind(id).is_fn_like() || tcx.is_closure_like(id) {
            return false;
        }
        let signature = tcx.fn_sig(id).instantiate(tcx, instance.args);
        let Ok(signature) = tcx.try_normalize_erasing_regions(env, signature) else {
            return true;
        };
        self.ask(context, env, Ty::new_fn_ptr(tcx, signature), View::Names)
    }

    fn inspect(&self, env: TypingEnv<'tcx>, ty: Ty<'tcx>, view: View) -> bool {
        Inspection {
            types: self,
            env,
            view,
            seen: HashSet::new(),
        }
        .visit(ty, false)
    }
}

/// One walk through the parts of a type
struct Inspection<'a, 'tcx> {
    types: &'a Types<'tcx>,
    env: TypingEnv<'tcx>,
    view: View,
    seen: HashSet<(Ty<'tcx>, bool)>,
}

impl<'tcx> Inspection<'_, 'tcx> {
    /// `is_shared` is true behind a shared reference, where only a cell gives something away
    fn visit(&mut self, ty: Ty<'tcx>, is_shared: bool) -> bool {
        if !self.seen.insert((ty, is_shared)) {
            return false;
        }
        // a recursive type can grow with every step
        if self.seen.len() > MAX_PARTS {
            return true;
        }
        let tcx = self.types.tcx;
        match *ty.kind() {
            ty::Adt(adt, args) => self.adt(ty, adt, args, is_shared),
            ty::Tuple(parts) => parts.iter().any(|part| self.visit(part, is_shared)),
            ty::Array(part, _) | ty::Slice(part) | ty::Pat(part, _) => self.visit(part, is_shared),
            ty::Ref(_, target, mutability) => match self.view {
                View::Names => self.visit(target, false),
                View::Hands => self.visit(target, is_shared || mutability.is_not()),
                View::Holds => false,
            },
            ty::RawPtr(target, _) => self.view != View::Holds && self.visit(target, is_shared),
            ty::FnDef(id, args) => {
                self.view == View::Names
                    && (args.skip_binder().types().any(|ty| self.visit(ty, false)) || {
                        let signature = tcx.fn_sig(id).instantiate(tcx, args.skip_binder());
                        self.signature(signature)
                    })
            }
            ty::FnPtr(..) => {
                self.view == View::Names
                    && self.signature(ty::Unnormalized::new_wip(ty.fn_sig(tcx)))
            }
            ty::Closure(_, args) => {
                let closure = args.as_closure();
                closure
                    .upvar_tys()
                    .iter()
                    .any(|part| self.visit(part, is_shared))
                    || (self.view == View::Names
                        && self.signature(ty::Unnormalized::new_wip(closure.sig())))
            }
            ty::CoroutineClosure(_, args) => args
                .as_coroutine_closure()
                .upvar_tys()
                .iter()
                .any(|part| self.visit(part, is_shared)),
            ty::Coroutine(id, args) => {
                args.as_coroutine()
                    .upvar_tys()
                    .iter()
                    .any(|part| self.visit(part, is_shared))
                    || tcx.mir_coroutine_witnesses(id).is_some_and(|layout| {
                        layout.field_tys.iter().any(|field| {
                            let ty = ty::EarlyBinder::bind(tcx, field.ty).instantiate(tcx, args);
                            self.normalized(ty, is_shared)
                        })
                    })
            }
            ty::Dynamic(predicates, _) => {
                self.view == View::Names
                    && predicates
                        .iter()
                        .flat_map(|predicate| match predicate.skip_binder() {
                            ty::ExistentialPredicate::Trait(bound) => {
                                bound.args.types().collect::<Vec<_>>()
                            }
                            ty::ExistentialPredicate::Projection(bound) => bound
                                .args
                                .types()
                                .chain(bound.term.as_type())
                                .collect::<Vec<_>>(),
                            ty::ExistentialPredicate::AutoTrait(_) => Vec::new(),
                        })
                        .any(|ty| self.visit(ty, false))
            }
            ty::UnsafeBinder(_) => true,
            ty::Bool
            | ty::Char
            | ty::Int(_)
            | ty::Uint(_)
            | ty::Float(_)
            | ty::Str
            | ty::Foreign(_)
            | ty::Never
            | ty::CoroutineWitness(..)
            // the caller chooses these, so each use is judged on its own
            | ty::Alias(..)
            | ty::Param(_)
            | ty::Bound(..)
            | ty::Placeholder(_)
            | ty::Infer(_)
            | ty::Error(_) => false,
        }
    }

    fn adt(
        &mut self,
        ty: Ty<'tcx>,
        adt: ty::AdtDef<'tcx>,
        args: GenericArgs<'tcx>,
        is_shared: bool,
    ) -> bool {
        let tcx = self.types.tcx;
        if self.types.seeds.contains(&adt.did()) {
            return !is_shared;
        }
        if self.view == View::Names && self.types.sources.contains(&adt.did()) {
            return true;
        }
        if self.view != View::Names && adt.is_phantom_data() {
            return false;
        }
        if self.view == View::Holds && !ty.needs_drop(tcx, self.env) {
            return false;
        }
        // a mutable borrow of the content is possible from here on
        let is_shared = is_shared && !tcx.is_lang_item(adt.did(), LangItem::UnsafeCell);
        // storage behind a raw pointer only shows in the arguments
        if args.types().any(|arg| self.visit(arg, is_shared)) {
            return true;
        }
        // the parts of a closed library type, such as the buffer behind `Stdout`, end inside it
        if args.types().next().is_none() && self.types.libraries.contains(&adt.did().krate) {
            return false;
        }
        adt.all_fields()
            .any(|field| self.normalized(field.ty(tcx, args), is_shared))
    }

    fn normalized(&mut self, ty: ty::Unnormalized<'tcx, Ty<'tcx>>, is_shared: bool) -> bool {
        let tcx = self.types.tcx;
        let ty = tcx
            .try_normalize_erasing_regions(self.env, ty)
            .unwrap_or_else(|_| ty.skip_norm_wip());
        self.visit(ty, is_shared)
    }

    fn signature(&mut self, signature: ty::Unnormalized<'tcx, ty::PolyFnSig<'tcx>>) -> bool {
        let tcx = self.types.tcx;
        let signature = tcx
            .try_normalize_erasing_regions(self.env, signature)
            .unwrap_or_else(|_| signature.skip_norm_wip());
        tcx.instantiate_bound_regions_with_erased(signature)
            .inputs_and_output
            .iter()
            .any(|ty| self.visit(ty, false))
    }
}
