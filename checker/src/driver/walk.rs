//! Expands every instance that a root can reach into one node of the graph

#[path = "handed.rs"]
mod handed;

use std::collections::{BTreeSet, HashMap, VecDeque, hash_map::Entry};

use bloodlust_checker::{
    graph::{
        EdgeKind, EdgePath, Fact, GraphBuilder, GraphError, MAX_EDGES, MAX_INSTANCES, NodeBody,
        NodeId, Observation, ReviewedLeaf, Root, SourceLocation, Unknown, UnknownReason,
    },
    policy::RuleId,
    report::{Assumption, CallerOperation},
};
use rustc_attr_ir::lang_items::LangItem;
use rustc_middle::{
    mir::Body,
    ty::{
        self, Instance, InstanceKind, ShimKind, Ty, TyCtxt, TypeVisitableExt,
        print::{with_no_visible_paths, with_resolve_crate_name},
    },
};
use rustc_mir_transform::build_drop_shim;
use rustc_span::{Span, def_id::DefId};

use super::{
    Analysis,
    caller::{Caller, Context},
    marker::{MarkedItem, RootForm},
    rules::{Coverage, RuleBook, RuleMatch, UNKNOWN_DIMENSION},
    visit::BodyVisit,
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
    /// Limits of a real check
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
    /// Boundaries that the graph relied on so far
    pub assumptions: BTreeSet<Assumption>,
    limits: ExpansionLimits,
    builder: GraphBuilder,
    callers: HashMap<DefId, Caller<'tcx>>,
    nodes: HashMap<(Context, Instance<'tcx>), NodeId>,
    queue: VecDeque<(Context, Instance<'tcx>, NodeId)>,
    edges: usize,
}

/// The run reached one of its [`ExpansionLimits`]
pub struct CapReached;

/// What a call operand or a destructor resolves to
pub enum Callee<'tcx> {
    /// Instance that gets its own node
    Known(Instance<'tcx>),
    /// The root's signature lets the caller supply this code
    CallerMethod {
        root: DefId,
        operation: String,
        method: DefId,
        args: ty::GenericArgs<'tcx>,
    },
    /// The caller selects the type being dropped
    CallerDrop(DefId, String),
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
            limits,
            builder: GraphBuilder::new(),
            callers: HashMap::new(),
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
            Context::Generic(root) => self.callers[&root].env,
        }
    }

    /// Describes everything that the marked items can reach
    pub fn walk(mut self, items: Vec<MarkedItem>) -> Result<Analysis, GraphError> {
        for item in items {
            let entry = match item.form {
                RootForm::Concrete => {
                    let instance = Instance::mono(self.tcx, item.def_id.to_def_id());
                    self.intern(Context::Concrete, instance)
                }
                RootForm::Generic => {
                    let root = item.def_id.to_def_id();
                    let args = ty::GenericArgs::identity_for_item(self.tcx, root);
                    self.callers
                        .insert(root, Caller::new(self.tcx, root, item.path.clone()));
                    self.intern(Context::Generic(root), Instance::new_raw(root, args))
                }
                RootForm::Unsupported(form) => self.unsupported_root(&item, form)?,
            };
            self.builder.add_root(Root {
                path: item.path,
                contract: item.contract,
                entry,
            });
        }

        let mut expanded = 0;
        while let Some((context, instance, node)) = self.queue.pop_front() {
            let body = if expanded >= self.limits.instances || self.edges >= self.limits.edges {
                opaque(Vec::new(), UnknownReason::ExpansionCap)
            } else {
                self.expand(context, instance)
            };
            expanded += 1;
            self.builder.describe(node, body)?;
        }

        Ok(Analysis {
            graph: self.builder.finish()?,
            assumptions: self.assumptions,
            callers: self
                .callers
                .into_values()
                .map(|caller| (caller.path, caller.operations))
                .collect(),
        })
    }

    fn unsupported_root(
        &mut self,
        item: &MarkedItem,
        form: &'static str,
    ) -> Result<NodeId, GraphError> {
        let label = format!("{} (contract on {form})", item.path);
        let node = self.builder.intern(label);
        self.builder
            .describe(node, opaque(Vec::new(), UnknownReason::UnsupportedRoot))?;

        Ok(node)
    }

    /// Returns the node of an instance and queues it when it is new
    fn intern(&mut self, context: Context, instance: Instance<'tcx>) -> NodeId {
        match self.nodes.entry((context, instance)) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let node = self.builder.intern(label(instance));
                self.queue.push_back((context, instance, node));
                *entry.insert(node)
            }
        }
    }

    /// Reserves one edge to an instance, unless the run would outgrow its limits
    pub fn connect(
        &mut self,
        context: Context,
        instance: Instance<'tcx>,
    ) -> Result<NodeId, CapReached> {
        // only a closed instance can be shared across unrelated root environments
        let context = match context {
            Context::Generic(_) if !instance.has_non_region_param() => Context::Helper,
            _ => context,
        };
        let is_new = !self.nodes.contains_key(&(context, instance));
        if self.edges >= self.limits.edges || (is_new && self.nodes.len() >= self.limits.instances)
        {
            return Err(CapReached);
        }
        self.edges += 1;

        Ok(self.intern(context, instance))
    }

    /// Keeps the boundary visible without introducing a fictitious graph node
    pub fn record(&mut self, root: DefId, operation: CallerOperation) {
        self.callers
            .get_mut(&root)
            .expect("registered generic root")
            .operations
            .insert(operation);
    }

    fn expand(&mut self, context: Context, instance: Instance<'tcx>) -> NodeBody {
        let rule = self.rules.find(instance);
        if let Some(rule) = &rule {
            self.assumptions.extend(rule.assumptions);
            match rule.coverage {
                Coverage::Complete | Coverage::ExceptArguments => {
                    return NodeBody::Reviewed(ReviewedLeaf {
                        rule: rule.id.clone(),
                        services: rule.services,
                        may_allocate: rule.may_allocate,
                        may_exhaust: rule.may_exhaust,
                    });
                }
                Coverage::Missing(reason) => return opaque(facts(rule, None), reason),
                Coverage::Partial
                | Coverage::PartialAddress
                | Coverage::PartialThreadLocal
                | Coverage::FormatArgument => {}
            }
        }

        // a partial rule was already recorded at the call, but an opaque body must not lose it
        let known = || {
            rule.as_ref()
                .map_or_else(Vec::new, |rule| facts(rule, None))
        };
        let generated;
        let body = match instance.def {
            // the standard shim query uses the environment of drop_glue, not the root's bounds
            InstanceKind::Shim(ShimKind::DropGlue(id, Some(ty)))
                if ty.has_non_region_param() && !ty.is_coroutine() =>
            {
                generated = build_drop_shim(self.tcx, id, Some(ty), self.env(context));
                Ok(&generated)
            }
            _ => self.body_of(instance, context),
        };
        let body = match body {
            Ok(body) => body,
            Err(BodyGap::Inert) => {
                return NodeBody::Analyzed {
                    observations: Vec::new(),
                    edges: Vec::new(),
                };
            }
            Err(BodyGap::Selects(callee)) => {
                let site = self.locate(self.tcx.def_span(instance.def_id()));
                let mut visit = BodyVisit::new(self, context, instance);
                return match visit.link(callee, EdgeKind::Call, EdgePath::Normal, site) {
                    Ok(()) => visit.finish(),
                    Err(CapReached) => opaque(visit.into_known(), UnknownReason::ExpansionCap),
                };
            }
            Err(BodyGap::Missing(reason)) => return opaque(known(), reason),
        };

        let is_argument = rule.is_some_and(|rule| rule.coverage == Coverage::FormatArgument);
        let mut visit = BodyVisit::new(self, context, instance);
        if is_argument {
            visit.expect_callback();
        }
        match visit.run(body) {
            Ok(()) => visit.finish(),
            Err(CapReached) => opaque(visit.into_known(), UnknownReason::ExpansionCap),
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

    fn resolve(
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
                InstanceKind::Virtual(..) => Callee::Unresolved(
                    UnknownReason::DynamicDispatch,
                    format!("dynamic call of {}", label(instance)),
                ),
                _ => Callee::Known(instance),
            },
            Ok(None)
                if let Context::Generic(root) = context
                    && let Some(operation) =
                        self.callers[&root].method(self.tcx, env, def_id, args) =>
            {
                Callee::CallerMethod {
                    root,
                    operation,
                    method: def_id,
                    args,
                }
            }
            Ok(None) | Err(_)
                if let Context::Generic(root) = context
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
            Ok(None) | Err(_) => Callee::Unresolved(
                UnknownReason::UnresolvedGeneric,
                printed_path(self.tcx, def_id),
            ),
        }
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
        if let Context::Generic(root) = context
            && (matches!(ty.kind(), ty::Param(_))
                || self.callers[&root].projection(tcx, env, ty).is_some())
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

    /// Converts a span to the position a user wrote, outside of any macro
    pub fn locate(&self, span: Span) -> Option<SourceLocation> {
        let span = span.source_callsite();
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
enum BodyGap<'tcx> {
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
pub fn facts(rule: &RuleMatch, site: Option<SourceLocation>) -> Vec<Observation> {
    let observe = |fact, id: &RuleId| Observation {
        fact,
        rule: Some(id.clone()),
        operation: rule.operation.clone(),
        site: site.clone(),
    };

    rule.services
        .iter()
        .map(Fact::Service)
        .chain(rule.may_allocate.then_some(Fact::MayAllocate))
        .chain(rule.may_exhaust.then_some(Fact::MayExhaust))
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
