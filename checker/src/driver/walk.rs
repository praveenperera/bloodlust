//! Expands every instance that a root can reach into one node of the graph

#[path = "facts.rs"]
mod facts;
#[path = "handed.rs"]
mod handed;
#[path = "specialize.rs"]
mod specialize;

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap, VecDeque, hash_map::Entry},
};

use bloodlust_checker::{
    graph::{
        EdgeKind, EdgePath, Fact, GraphBuilder, GraphError, MAX_EDGES, MAX_INSTANCES, NodeBody,
        NodeId, Observation, Owner, PlaceId, ReviewedLeaf, Root, Site, SourceLocation,
        UNREVIEWED_VARIATION, UNREVIEWED_WAIT, Unknown, UnknownReason, Variation, Waiting,
    },
    policy::{RootPath, RuleId},
    report::{Assumption, CallerOperation},
};
use rustc_attr_ir::lang_items::LangItem;
use rustc_hir::def::DefKind;
use rustc_middle::{
    middle::codegen_fn_attrs::CodegenFnAttrFlags,
    mir::{
        Body, Local,
        interpret::{AllocId, ErrorHandled},
    },
    traits::{ImplSource, specialization_graph::Node as ImplNode},
    ty::{
        self, CallerBoundsIterator, EarlyBinder, GenericArgs, Instance, InstanceKind, ShimKind, Ty,
        TyCtxt, TypeVisitableExt,
        print::{with_no_visible_paths, with_resolve_crate_name},
    },
};
use rustc_mir_transform::build_drop_shim;
use rustc_span::{Span, def_id::DefId, sym};

use super::{
    Analysis,
    caller::{Caller, Context},
    marker::{MarkedItem, RootForm},
    rules::{
        Callback, Coverage, RuleBook, RuleMatch, UNKNOWN_DIMENSION,
        exposures::{Exposure, Exposures},
    },
    visit::{BodyVisit, variation::Storage},
};

/// Size at which a run stops expanding instances
#[derive(Debug, Clone, Copy)]
pub struct ExpansionLimits {
    /// Largest number of instances to expand
    pub instances: usize,
    /// Largest number of edges to record
    pub edges: usize,
}

impl ExpansionLimits {
    /// Limits for a walk starting at every local body
    pub const FACTS: Self = Self {
        instances: 200_000,
        edges: 1_000_000,
    };

    /// Limits of a contract check
    pub const DEFAULT: Self = Self {
        instances: MAX_INSTANCES,
        edges: MAX_EDGES,
    };
}

/// Builds one graph for all roots of a crate
pub struct Walker<'tcx> {
    /// Compiler context of the local crate
    pub tcx: TyCtxt<'tcx>,
    /// Rules bound to that crate
    pub rules: RuleBook<'tcx>,
    pub(super) copy_inventory: super::copies::bodies::Inventory,
    /// Boundaries that the graph relied on so far
    pub assumptions: BTreeSet<Assumption>,
    pub(super) input: super::extract::Input,
    limits: ExpansionLimits,
    builder: GraphBuilder,
    callers: HashMap<DefId, Caller<'tcx>>,
    assumptions_by_branch: Vec<Vec<ty::Clause<'tcx>>>,
    places: HashMap<(Span, Operation<'tcx>), PlaceId>,
    /// What each constant refers to, because many bodies name the same one
    pub(super) storages: HashMap<AllocId, Storage>,
    nodes: HashMap<Invocation<'tcx>, NodeId>,
    queue: VecDeque<(Invocation<'tcx>, NodeId)>,
    edges: usize,
}

/// A direct call can supply the method table of one borrowed argument
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding<'tcx> {
    /// Local number of the argument in the callee
    pub parameter: Local,
    /// The trait object type before any possible upcast
    pub object: Ty<'tcx>,
    /// Principal trait with the concrete receiver type
    pub table: ty::TraitRef<'tcx>,
}

/// The reviewed table code passes this choice separately from the hasher
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Failure {
    /// Return an allocation error
    Fallible,
    /// Call the allocation error handler
    Infallible,
}

/// Facts established by a direct call, each keyed by its own argument position
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Inputs<'tcx> {
    /// The hidden location argument still comes from outside the contract
    pub(super) caller_location: bool,
    /// One borrowed implementation
    pub object: Option<Binding<'tcx>>,
    /// A constant or unchanged parameter of the table's private Fallibility type
    pub failure: Option<(Local, Failure)>,
    /// What the callee shows to its caller, and a reviewed caller keeps to itself
    pub(super) accounted: Exposures,
}

impl<'tcx> Inputs<'tcx> {
    fn root(tcx: TyCtxt<'tcx>, instance: Instance<'tcx>) -> Self {
        Self {
            caller_location: instance.def.requires_caller_location(tcx),
            ..Self::default()
        }
    }
}

/// The same helper may also be reached with different or unknown inputs
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Invocation<'tcx> {
    context: Context,
    instance: Instance<'tcx>,
    inputs: Inputs<'tcx>,
}

/// The run reached one of its [`ExpansionLimits`]
pub struct CapReached;

/// Operation as written in the generic body, before resolving a concrete instance
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operation<'tcx> {
    /// The function item type includes the definition and its type arguments
    Call(Ty<'tcx>),
    /// Code stored in a constant or static
    Constant(Ty<'tcx>),
    /// Normal and cleanup copies of the same drop must agree
    Drop(Ty<'tcx>),
    /// Call recovered from the compiler's inline scope
    Inlined(Instance<'tcx>),
    /// Reference to a thread-local static
    ThreadLocal(DefId),
    /// Compiler intrinsic selecting its runtime implementation
    Intrinsic(DefId),
    /// Suspension of a coroutine
    Suspension,
    /// Source of variation in a statement
    Source(Exposure),
    /// Inline assembly block
    Assembly,
    /// Copy that the compiler turned into a statement
    RawCopy,
    /// A loop head without a call at its terminator
    Cycle,
}

/// Calls and destructors that a recipient can run at one site
pub(super) type Links<'tcx> = Vec<(EdgeKind, Callee<'tcx>)>;

/// A possible callback or drop has no known target
pub(super) fn missing<'tcx>(operation: String) -> (EdgeKind, Callee<'tcx>) {
    (
        EdgeKind::Call,
        Callee::Unresolved(UnknownReason::HandedOver, operation),
    )
}

/// What a call operand or a destructor resolves to
pub enum Callee<'tcx> {
    /// Exactly one of these private library bodies will run
    Alternatives(Vec<specialize::Target<'tcx>>),
    /// Instance that gets its own node
    Known(Instance<'tcx>),
    /// The root signature lets the caller supply this code
    CallerMethod {
        root: DefId,
        operation: String,
        method: DefId,
        args: GenericArgs<'tcx>,
    },
    /// The caller selects the type being dropped
    CallerDrop(DefId, String),
    /// The first argument must supply the method table for this slot
    Virtual {
        slot: usize,
        method: DefId,
        args: GenericArgs<'tcx>,
        operation: String,
    },
    /// Nothing runs
    Nothing,
    /// The code that runs is not known here
    Unresolved(UnknownReason, String),
}

impl<'tcx> Walker<'tcx> {
    /// Prepares a walk of the local crate
    pub fn new(tcx: TyCtxt<'tcx>, limits: ExpansionLimits) -> Self {
        Self {
            tcx,
            rules: RuleBook::new(tcx),
            copy_inventory: Default::default(),
            input: super::extract::Input::default(),
            limits,
            builder: GraphBuilder::new(),
            callers: HashMap::new(),
            assumptions_by_branch: Vec::new(),
            places: HashMap::new(),
            storages: HashMap::new(),
            nodes: HashMap::new(),
            queue: VecDeque::new(),
            edges: 0,
            assumptions: BTreeSet::new(),
        }
    }

    /// Uses the root environment even inside a generic helper or a supplied callback
    pub fn env(&self, context: Context) -> ty::TypingEnv<'tcx> {
        match context {
            Context::Concrete | Context::Helper => ty::TypingEnv::fully_monomorphized(),
            Context::Library(owner) => ty::TypingEnv::post_analysis(self.tcx, owner),
            Context::Generic(root, None) => self.callers[&root].env,
            Context::Generic(root, Some(branch)) => {
                let mut env = self.callers[&root].env;
                let existing = env.param_env.caller_bounds().all_clauses(self.tcx);
                env.param_env = ty::ParamEnv::new(
                    self.tcx,
                    existing
                        .iter()
                        .chain(self.assumptions_by_branch[branch].iter().copied()),
                );
                env
            }
        }
    }

    /// Describes everything that the marked items can reach
    pub fn walk(mut self, items: Vec<MarkedItem>) -> Result<Analysis, GraphError> {
        self.input.needs_steps = items.iter().any(|item| item.contract.steps);
        if items.iter().any(|item| item.contract.no_block) {
            self.assumptions.insert(Assumption::UnseenWaits);
        }
        if items.iter().any(|item| item.contract.deterministic) {
            self.assumptions.insert(Assumption::UnlistedVariation);
        }
        for item in items {
            let entry = match self.start(item.def_id.to_def_id(), &item.path, item.form) {
                Ok(id) => id,
                Err(form) => self.unsupported_root(&item, form)?,
            };
            self.builder.add_root(Root {
                path: item.path,
                contract: item.contract,
                entry,
            });
        }

        self.expand_all()?;
        self.finish()
    }

    fn start(
        &mut self,
        root: DefId,
        path: &RootPath,
        form: RootForm,
    ) -> Result<NodeId, &'static str> {
        let (instance, context) = match form {
            RootForm::Concrete => (Instance::mono(self.tcx, root), Context::Concrete),
            RootForm::Generic => {
                let args = ty::GenericArgs::identity_for_item(self.tcx, root);
                (
                    Instance::new_raw(root, args),
                    self.open_root(root, path.clone()),
                )
            }
            RootForm::Unsupported(reason) => return Err(reason),
        };
        Ok(self.intern(Invocation {
            context,
            instance,
            inputs: Inputs::root(self.tcx, instance),
        }))
    }

    fn expand_all(&mut self) -> Result<(), GraphError> {
        let mut expanded = 0;
        while let Some((call, node)) = self.queue.pop_front() {
            let (mut body, rule) =
                if expanded >= self.limits.instances || self.edges >= self.limits.edges {
                    (opaque(Vec::new(), UnknownReason::ExpansionCap), None)
                } else {
                    let rule = self.invocation_rule(call);
                    (self.expand(call, rule.as_ref()), rule)
                };
            expanded += 1;
            self.input.complete(node, &body, rule);
            self.input.observe(node, &mut body);
            self.builder.describe(node, body)?;
        }

        Ok(())
    }

    fn finish(self) -> Result<Analysis, GraphError> {
        Ok(Analysis {
            input: self.input,
            graph: self.builder.finish()?,
            assumptions: self.assumptions,
            callers: self
                .callers
                .into_values()
                .map(|caller| (caller.path, caller.operations))
                .collect(),
        })
    }

    pub(super) fn node(
        &self,
        context: Context,
        instance: Instance<'tcx>,
        inputs: Inputs<'tcx>,
    ) -> NodeId {
        self.nodes[&Invocation {
            context,
            instance,
            inputs,
        }]
    }

    fn unsupported_root(
        &mut self,
        item: &MarkedItem,
        form: &'static str,
    ) -> Result<NodeId, GraphError> {
        let label = format!("{} (contract on {form})", item.path);
        let node = self.builder.intern(label, Owner::Local);
        let body = opaque(Vec::new(), UnknownReason::UnsupportedRoot);
        self.input.complete(node, &body, None);
        self.builder.describe(node, body)?;

        Ok(node)
    }

    /// Returns the node of an instance and queues it when it is new
    fn intern(&mut self, call: Invocation<'tcx>) -> NodeId {
        let instance = call.instance;
        let env = self.env(call.context);
        match self.nodes.entry(call) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let owner = match instance.def {
                    InstanceKind::Item(id) if id.is_local() && !self.tcx.is_foreign_item(id) => {
                        Owner::Local
                    }
                    _ if self.rules.is_standard(instance.def_id()) => Owner::StandardLibrary,
                    _ => Owner::Dependency,
                };
                let node = self.builder.intern(label(instance), owner);
                if let InstanceKind::Item(id) = instance.def
                    && matches!(self.tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn)
                    && self
                        .tcx
                        .codegen_fn_attrs(id)
                        .flags
                        .contains(CodegenFnAttrFlags::COLD)
                {
                    self.input.cold.insert(node);
                }
                if let Some(key) = self.rules.trusted_key(instance.def_id()) {
                    let decision = super::copies::collections::classify(
                        self.tcx,
                        env,
                        &self.rules,
                        instance,
                        &self.copy_inventory,
                        &key,
                    );
                    self.input.identify(node, key, decision);
                }
                self.queue.push_back((call, node));
                *entry.insert(node)
            }
        }
    }

    /// Reserves one edge to an instance, unless the run would outgrow its limits
    pub fn connect(
        &mut self,
        context: Context,
        instance: Instance<'tcx>,
        inputs: Inputs<'tcx>,
    ) -> Result<NodeId, CapReached> {
        let context = match context {
            Context::Generic(_, None)
                if !instance.has_non_region_param()
                    && !inputs
                        .object
                        .is_some_and(|binding| binding.table.has_non_region_param()) =>
            {
                Context::Helper
            }
            _ => context,
        };
        let call = Invocation {
            context,
            instance,
            inputs,
        };
        let is_new = !self.nodes.contains_key(&call);
        if self.edges >= self.limits.edges || (is_new && self.nodes.len() >= self.limits.instances)
        {
            return Err(CapReached);
        }
        self.edges += 1;

        Ok(self.intern(call))
    }

    /// Keeps the boundary visible without introducing a fictitious graph node
    pub fn record(&mut self, root: DefId, operation: CallerOperation) {
        self.callers
            .get_mut(&root)
            .expect("registered generic root")
            .operations
            .insert(operation);
    }

    fn invocation_rule(&self, call: Invocation<'tcx>) -> Option<RuleMatch> {
        let instance = call.instance;
        let mut rule = self.rules.find(instance);
        if let Some((parameter, Failure::Fallible)) = call.inputs.failure
            && parameter.as_usize() == 1
            && let Some(rule) = &mut rule
            && self.rules.is_table_error(instance.def_id())
        {
            rule.may_exhaust = false;
            rule.assumptions = &[];
        }
        if call.inputs.accounted.contains(Exposure::Intrinsic)
            && let Some(rule) = &mut rule
        {
            rule.variation = Variation::Never;
        }
        rule
    }

    fn expand(&mut self, call: Invocation<'tcx>, rule: Option<&RuleMatch>) -> NodeBody {
        let context = call.context;
        let instance = call.instance;
        if let Some(rule) = rule {
            self.assumptions.extend(rule.assumptions);
            match rule.coverage {
                Coverage::Complete | Coverage::ExceptArguments => {
                    return NodeBody::Reviewed(ReviewedLeaf {
                        rule: rule.id.clone(),
                        services: rule.services,
                        may_allocate: rule.may_allocate,
                        may_exhaust: rule.may_exhaust,
                        waiting: rule.waiting(),
                        variation: rule.variation,
                    });
                }
                Coverage::Invoke(callback) => {
                    return self.invoke_callback(call, callback);
                }
                Coverage::LazyFunction => {
                    return opaque(facts(rule, None), UnknownReason::FunctionPointer);
                }
                Coverage::Missing(reason) => return opaque(facts(rule, None), reason),
                Coverage::Partial
                | Coverage::PartialAddress
                | Coverage::PartialThreadLocal
                | Coverage::FormatArgument => {}
            }
        }

        // a partial rule was already recorded at the call, but an opaque body must not lose it
        let known = || rule.map_or_else(Vec::new, |rule| facts(rule, None));
        let body = match self.code(context, instance) {
            Ok(body) => body,
            Err(BodyGap::Inert) => {
                return NodeBody::Analyzed {
                    observations: Vec::new(),
                    edges: Vec::new(),
                };
            }
            Err(BodyGap::Selects(callee)) => {
                let id = instance.def_id();
                let site = self.locate(self.tcx.def_span(id), Operation::Intrinsic(id));
                let mut visit = BodyVisit::new(self, context, instance, call.inputs);
                return match visit.link(callee, EdgeKind::Call, EdgePath::Normal, site) {
                    Ok(()) => visit.finish(),
                    Err(CapReached) => opaque(visit.into_known(), UnknownReason::ExpansionCap),
                };
            }
            Err(BodyGap::Missing(reason)) => return opaque(known(), reason),
        };

        // metadata skips rustc's monomorphization pass. Use the same required constants
        // and evaluator for concrete instances reached by a contract
        let env = self.env(context);
        for operand in body.required_consts.iter().flatten() {
            if let Ok(value) = instance.try_instantiate_mir_and_normalize_erasing_regions(
                self.tcx,
                env,
                EarlyBinder::bind(self.tcx, operand.const_),
            ) && let Err(error @ ErrorHandled::Reported(..)) =
                value.eval(self.tcx, env, operand.span)
            {
                error.emit_note(self.tcx);
            }
        }

        let is_argument = rule.is_some_and(|rule| rule.coverage == Coverage::FormatArgument);
        let mut visit = BodyVisit::new(self, context, instance, call.inputs);
        if is_argument {
            visit.expect_callback();
        }
        match visit.run(&body) {
            Ok(()) => visit.finish(),
            Err(CapReached) => opaque(visit.into_known(), UnknownReason::ExpansionCap),
        }
    }

    /// Resolve the single method of the callback bound with the actual argument types
    fn invoke_callback(&mut self, invocation: Invocation<'tcx>, callback: Callback) -> NodeBody {
        let Invocation {
            context,
            instance,
            inputs,
        } = invocation;
        let tcx = self.tcx;
        let id = instance.def_id();
        let Some((method, args)) = (|| {
            let trait_id = match callback {
                Callback::UnixPath => tcx.get_diagnostic_item(sym::AsRef)?,
                Callback::Once | Callback::Local | Callback::Catch => {
                    tcx.lang_items().fn_once_trait()?
                }
            };
            let method = tcx
                .associated_items(trait_id)
                .in_definition_order()
                .find(|it| it.is_fn())?
                .def_id;
            let bound = tcx
                .param_env(id)
                .caller_bounds()
                .all_clauses(tcx)
                .iter()
                .filter_map(|clause| clause.as_trait_clause())
                .find(|bound| bound.skip_binder().def_id() == trait_id)?;
            let bound = tcx.instantiate_bound_regions_with_erased(bound);
            let args =
                ty::EarlyBinder::bind(tcx, bound.trait_ref.args).instantiate(tcx, instance.args);
            let args = tcx
                .try_normalize_erasing_regions(self.env(context), args)
                .ok()?;
            Some((method, args))
        })() else {
            return opaque(Vec::new(), UnknownReason::UnresolvedGeneric);
        };
        let call = (
            self.resolve(context, method, args),
            EdgeKind::Call,
            Operation::Call(Ty::new_fn_def(tcx, method, ty::Binder::dummy(args))),
        );
        let dropped = |ty| {
            (
                self.resolve_glue(context, ty),
                EdgeKind::Drop,
                Operation::Drop(ty),
            )
        };
        // a completed Once drops the unused initializer. Socket operations borrow the
        // path for the conversion and then drop it, even when the system call fails
        let argument = (callback != Callback::Catch).then(|| dropped(args.type_at(0)));
        // a recursive initializer can install a value while the outer one runs
        let replaced = (callback == Callback::Local).then(|| dropped(instance.args.type_at(0)));
        let span = tcx.def_span(id);
        let links = [Some(call), argument, replaced].map(|link| {
            link.map(|(callee, kind, operation)| (callee, kind, self.locate(span, operation)))
        });
        let mut visit = BodyVisit::new(self, context, instance, inputs);
        for (callee, kind, site) in links.into_iter().flatten() {
            if visit.link(callee, kind, EdgePath::Normal, site).is_err() {
                return opaque(visit.into_known(), UnknownReason::ExpansionCap);
            }
        }
        visit.finish()
    }

    /// Registers a generic definition whose parameters the caller supplies
    pub(super) fn open_root(&mut self, root: DefId, path: RootPath) -> Context {
        self.callers
            .entry(root)
            .or_insert_with(|| Caller::new(self.tcx, root, path));
        Context::Generic(root, None)
    }

    /// Returns the code of an instance, with the drop glue of an open type built for its root
    pub(super) fn code(
        &self,
        context: Context,
        instance: Instance<'tcx>,
    ) -> Result<Cow<'tcx, Body<'tcx>>, BodyGap<'tcx>> {
        match instance.def {
            // the standard shim query uses the environment of drop_glue, not the root's bounds
            InstanceKind::Shim(ShimKind::DropGlue(id, Some(ty)))
                if ty.has_non_region_param() && !ty.is_coroutine() =>
            {
                Ok(Cow::Owned(build_drop_shim(
                    self.tcx,
                    id,
                    Some(ty),
                    self.env(context),
                )))
            }
            _ => self.body_of(instance, context).map(Cow::Borrowed),
        }
    }

    /// Returns the MIR of an instance, or why there is none to visit
    fn body_of(
        &self,
        instance: Instance<'tcx>,
        context: Context,
    ) -> Result<&'tcx Body<'tcx>, BodyGap<'tcx>> {
        let tcx = self.tcx;
        match instance.def {
            InstanceKind::Item(def_id) => {
                // a constructor only stores its arguments
                if tcx.is_constructor(def_id) {
                    return Err(BodyGap::Inert);
                }
                if tcx.is_foreign_item(def_id) {
                    return Err(BodyGap::Missing(UnknownReason::RawFfi));
                }
                if tcx.is_coroutine(def_id) {
                    return Err(BodyGap::Missing(UnknownReason::Coroutine));
                }
                if !tcx.is_mir_available(def_id) {
                    return Err(BodyGap::Missing(UnknownReason::OpaqueDependency));
                }
            }
            InstanceKind::Intrinsic(def_id) => {
                return Err(self.intrinsic_gap(def_id, instance, context));
            }
            InstanceKind::LlvmIntrinsic(_) => {
                return Err(BodyGap::Missing(UnknownReason::UnmodeledIntrinsic));
            }
            InstanceKind::Virtual(..) => {
                return Err(BodyGap::Missing(UnknownReason::DynamicDispatch));
            }
            InstanceKind::Shim(shim) => match shim {
                ShimKind::DropGlue(_, None) => return Err(BodyGap::Inert),
                ShimKind::DropGlue(_, Some(ty)) if ty.is_coroutine() => {
                    return Err(BodyGap::Missing(UnknownReason::Coroutine));
                }
                ShimKind::DropGlue(..)
                | ShimKind::VTable(_)
                | ShimKind::Reify(..)
                | ShimKind::FnPtr(..)
                | ShimKind::ClosureOnce { .. }
                | ShimKind::Clone(..)
                | ShimKind::FnPtrAsPtr(..)
                | ShimKind::FnPtrFromPtr(..) => {}
                ShimKind::ThreadLocal(_) => {
                    return Err(BodyGap::Missing(UnknownReason::TlsInit));
                }
                ShimKind::ConstructCoroutineInClosure { .. }
                | ShimKind::FutureDropPoll(..)
                | ShimKind::AsyncDropGlueCtor(..)
                | ShimKind::AsyncDropGlue(..) => {
                    return Err(BodyGap::Missing(UnknownReason::UnsupportedShim));
                }
            },
        }

        Ok(tcx.instance_mir(instance.def))
    }

    fn intrinsic_gap(
        &self,
        def_id: DefId,
        instance: Instance<'tcx>,
        context: Context,
    ) -> BodyGap<'tcx> {
        let name = self.tcx.intrinsic(def_id).map(|intrinsic| intrinsic.name);
        match name.as_ref().map(|name| name.as_str()) {
            // compiled code always takes the third argument, the runtime function
            Some("const_eval_select") => match instance.args.types().nth(2) {
                Some(runtime) => BodyGap::Selects(self.resolve_type(context, runtime)),
                None => BodyGap::Missing(UnknownReason::UnmodeledIntrinsic),
            },
            Some("catch_unwind") => BodyGap::Missing(UnknownReason::FunctionPointer),
            _ => BodyGap::Missing(UnknownReason::UnmodeledIntrinsic),
        }
    }

    /// Resolves a value in call position after substitution in the root environment
    pub fn resolve_type(&self, context: Context, ty: Ty<'tcx>) -> Callee<'tcx> {
        match ty.kind() {
            ty::FnDef(def_id, args) => {
                let Some(args) = args.no_bound_vars() else {
                    return Callee::Unresolved(UnknownReason::UnresolvedGeneric, printed(ty));
                };
                self.resolve(context, *def_id, args)
            }
            ty::FnPtr(..) => Callee::Unresolved(
                UnknownReason::FunctionPointer,
                format!("call through {}", printed(ty)),
            ),
            _ => Callee::Unresolved(UnknownReason::UnsupportedOperation, printed(ty)),
        }
    }

    pub(super) fn resolve(
        &self,
        context: Context,
        def_id: DefId,
        args: ty::GenericArgs<'tcx>,
    ) -> Callee<'tcx> {
        if self.tcx.is_lang_item(def_id, LangItem::DropGlue) {
            return self.resolve_glue(context, args.type_at(0));
        }
        let env = self.env(context);
        match Instance::try_resolve(self.tcx, env, def_id, args) {
            Ok(Some(instance)) => match instance.def {
                InstanceKind::Virtual(method, slot) => Callee::Virtual {
                    slot,
                    method,
                    args,
                    operation: format!("dynamic call of {}", label(instance)),
                },
                InstanceKind::Shim(ShimKind::DropGlue(_, Some(ty))) => {
                    self.resolve_glue(context, ty)
                }
                InstanceKind::Shim(ShimKind::DropGlue(_, None)) => Callee::Nothing,
                _ => Callee::Known(instance),
            },
            Ok(None)
                if let Context::Generic(..) = context
                    && let Some(instance) = self.sized_impl(context, def_id, args) =>
            {
                Callee::Known(instance)
            }
            Ok(None)
                if let Context::Generic(root, _) = context
                    && let Some(operation) = self.callers[&root].method(self.tcx, def_id, args) =>
            {
                Callee::CallerMethod {
                    root,
                    operation,
                    method: def_id,
                    args,
                }
            }
            Ok(None) | Err(_)
                if let Context::Generic(root, _) = context
                    && let Some(input) = self.callers[&root].callback_input(args) =>
            {
                Callee::Unresolved(
                    UnknownReason::HandedOver,
                    format!(
                        "{} with callback input {input}",
                        printed_path(self.tcx, def_id)
                    ),
                )
            }
            Ok(None) if let Some(targets) = self.specializations(context, def_id, args) => {
                Callee::Alternatives(targets)
            }
            Ok(None) | Err(_) => Callee::Unresolved(
                UnknownReason::UnresolvedGeneric,
                printed_path(self.tcx, def_id),
            ),
        }
    }

    /// The compiler can leave a blanket implementation for `?Sized` unresolved when a trait
    /// object could supply another method. A `Sized` receiver excludes that case
    fn sized_impl(
        &self,
        context: Context,
        method: DefId,
        args: GenericArgs<'tcx>,
    ) -> Option<Instance<'tcx>> {
        let tcx = self.tcx;
        let trait_id = tcx.trait_of_assoc(method)?;
        let reference = ty::TraitRef::from_assoc(tcx, trait_id, args);
        let env = self.env(context);
        if reference.self_ty().is_known_rigid() || !reference.self_ty().is_sized(tcx, env) {
            return None;
        }
        let ImplSource::UserDefined(selected) = tcx
            .codegen_select_candidate(env.as_query_input(reference))
            .ok()?
        else {
            return None;
        };
        let leaf = tcx
            .trait_def(trait_id)
            .ancestors(tcx, selected.impl_def_id)
            .ok()?
            .leaf_def(tcx, method)?;
        // inherited methods can need a different substitution, and a non-final
        // implementation could change at a concrete call
        if !leaf.is_final()
            || !matches!(leaf.defining_node, ImplNode::Impl(id) if id == selected.impl_def_id)
        {
            return None;
        }
        let args = args.rebase_onto(tcx, trait_id, selected.args);
        let args = tcx.erase_and_anonymize_regions(args);
        tcx.check_args_compatible(leaf.item.def_id, args)
            .then(|| Instance::new_raw(leaf.item.def_id, args))
    }

    /// Check wrappers even when their fields come from the caller
    pub fn resolve_glue(&self, context: Context, ty: Ty<'tcx>) -> Callee<'tcx> {
        if matches!(ty.kind(), ty::Dynamic(..)) {
            let operation = format!("dynamic drop of {}", printed(ty));
            return Callee::Unresolved(UnknownReason::DynamicDispatch, operation);
        }

        let tcx = self.tcx;
        let missing = || {
            Callee::Unresolved(
                UnknownReason::MissingDropGlue,
                format!("drop of {}", printed(ty)),
            )
        };
        let Some(glue) = tcx.lang_items().get(LangItem::DropGlue) else {
            return missing();
        };
        let env = self.env(context);
        if matches!(context, Context::Library(_))
            && matches!(ty.kind(), ty::Param(_) | ty::Alias(..))
        {
            return if ty.needs_drop(tcx, env) {
                missing()
            } else {
                Callee::Nothing
            };
        }
        if let Context::Generic(root, _) = context
            && (matches!(ty.kind(), ty::Param(_))
                || self.callers[&root].projection(tcx, ty).is_some())
        {
            return if ty.needs_drop(tcx, env) {
                Callee::CallerDrop(root, self.callers[&root].display(tcx, ty))
            } else {
                Callee::Nothing
            };
        }
        match Instance::try_resolve(tcx, env, glue, tcx.mk_args(&[ty.into()])) {
            Ok(Some(instance)) => match instance.def {
                InstanceKind::Shim(ShimKind::DropGlue(_, None)) => Callee::Nothing,
                InstanceKind::Shim(ShimKind::DropGlue(_, Some(_))) => Callee::Known(instance),
                _ => missing(),
            },
            Ok(None) | Err(_) => missing(),
        }
    }

    /// Identifies an operation before folding its displayed position to the macro invocation
    pub fn locate(&mut self, original: Span, operation: Operation<'tcx>) -> Option<Site> {
        let location = self.location(original)?;

        // distinct destructors and the calls of a for loop can share the very same span
        let next = PlaceId(self.places.len());
        let id = *self.places.entry((original, operation)).or_insert(next);
        Some(Site { id, location })
    }

    pub(super) fn location(&self, original: Span) -> Option<SourceLocation> {
        let span = original.source_callsite();
        if span.is_dummy() {
            return None;
        }
        let position = self.tcx.sess.source_map().lookup_char_pos(span.lo());
        Some(SourceLocation {
            file: position
                .file
                .name
                .prefer_local_unconditionally()
                .to_string(),
            line: u32::try_from(position.line).ok()?.try_into().ok()?,
            column: u32::try_from(position.col.0 + 1).ok()?.try_into().ok()?,
        })
    }
}

/// Why an instance has no body to visit
pub(super) enum BodyGap<'tcx> {
    /// It does nothing
    Inert,
    /// It only calls something else
    Selects(Callee<'tcx>),
    /// Its behavior is not visible
    Missing(UnknownReason),
}

fn opaque(known: Vec<Observation>, reason: UnknownReason) -> NodeBody {
    NodeBody::Opaque {
        known,
        missing: Unknown {
            reason,
            dimension: UNKNOWN_DIMENSION,
        },
    }
}

/// Turns everything that a rule states into observations
///
/// Where the rule stands in for a body, a fact that nobody reviewed is a gap of its own
pub fn facts(rule: &RuleMatch, site: Option<Site>) -> Vec<Observation> {
    let observe = |fact, id: &RuleId| Observation {
        fact,
        rule: Some(id.clone()),
        operation: rule.operation.clone(),
        site: site.clone(),
    };

    let hides_body = match rule.coverage {
        Coverage::Complete | Coverage::ExceptArguments | Coverage::Invoke(_) => true,
        Coverage::Partial
        | Coverage::PartialAddress
        | Coverage::PartialThreadLocal
        | Coverage::LazyFunction
        | Coverage::FormatArgument
        | Coverage::Missing(_) => false,
    };
    let waiting = match rule.waiting() {
        Waiting::Possible => Some(Fact::MayWait),
        Waiting::Unreviewed if hides_body => Some(Fact::Unknown(UNREVIEWED_WAIT)),
        Waiting::Never | Waiting::Unreviewed => None,
    };
    let variation = match rule.variation {
        Variation::Possible => Some(Fact::MayVary),
        Variation::Unreviewed if hides_body => Some(Fact::Unknown(UNREVIEWED_VARIATION)),
        Variation::Never | Variation::Unreviewed => None,
    };

    rule.services
        .iter()
        .map(Fact::Service)
        .chain(rule.may_allocate.then_some(Fact::MayAllocate))
        .chain(rule.may_exhaust.then_some(Fact::MayExhaust))
        .chain(waiting)
        .chain(variation)
        .map(|fact| observe(fact, &rule.id))
        .collect()
}

/// Names an instance by its definition, so an import alias never shows up
pub fn label(instance: Instance<'_>) -> String {
    with_no_visible_paths!(with_resolve_crate_name!(match instance.def {
        InstanceKind::Shim(ShimKind::DropGlue(_, Some(ty))) => format!("drop of {ty}"),
        _ => instance.to_string(),
    }))
}

/// Names a type like [`label`]
pub fn printed(ty: Ty<'_>) -> String {
    with_no_visible_paths!(with_resolve_crate_name!(ty.to_string()))
}

/// Names a definition like [`label`]
pub fn printed_path(tcx: TyCtxt<'_>, def_id: DefId) -> String {
    with_no_visible_paths!(with_resolve_crate_name!(tcx.def_path_str(def_id)))
}
