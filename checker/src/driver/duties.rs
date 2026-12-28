//! Describes every function of a crate that can hold a value that must be finished
//!
//! This walk is separate from the one of the contracts. It starts at every function instead of the
//! marked ones, and it visits library code that a contract rule would replace, because a rule about
//! services says nothing about ownership. What a function can do to such a value has three sources:
//!
//! | Source | Covers |
//! |---|---|
//! | Destructors in the compiler's own MIR | Every drop, also the ones that nobody wrote down |
//! | Moves into something without a destructor | `ManuallyDrop`, unions, raw memory, trait objects |
//! | [`library::summary`] | Operations of the standard library that use raw memory inside |

#[path = "duties/library.rs"]
pub(super) mod library;
#[path = "duties/types.rs"]
mod types;

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
};

use bloodlust_checker::{
    graph::{
        MAX_INSTANCES, NodeId, Owner, Site, SourceLocation, UnknownReason,
        duty::{Custody, CustodyBuilder, Escape, Loss, LossReason, Passage, Transfer},
    },
    policy::{Followed, MustFinish, Watch},
    report::{LostValue, Obligations, OpenObligation},
};
use rustc_hir::def::{DefKind, Res};
use rustc_middle::{
    mir::{
        AggregateKind, Body, CastKind, Const, ConstOperand, ConstValue, Local, Location,
        NonDivergingIntrinsic, Operand, Place, ProjectionElem, Promoted, Rvalue, SourceScope,
        Statement, StatementKind, Terminator, TerminatorKind, UnevaluatedConst, WithRetag,
        interpret::GlobalId, visit::Visitor,
    },
    ty::{
        self, GenericArgs, Instance, InstanceKind, ShimKind, TraitRef, Ty, TyCtxt, TypeFoldable,
        TypeVisitableExt, adjustment::PointerCoercion,
    },
};
use rustc_span::{
    Span,
    def_id::{CrateNum, DefId, LocalDefId},
};

use self::{
    library::{Summary, summary},
    types::{Types, View},
};
use super::{
    DriverError,
    caller::{Context, inherited},
    marker,
    visit::{StoredCode, instantiate, may_store_code},
    walk::{BodyGap, Callee, ExpansionLimits, Operation, Walker, label, printed, printed_path},
};

/// Runs the check when the crate handles a `Duty` or its manifest asks for another type
///
/// Every crate that depends on the runtime can name a `Duty`. One that never does gets no result, so
/// it pays for a look at its expression types and for nothing else. The exception is a crate with a
/// dependency that uses the runtime. That one can hand a value to code that never names it, so the
/// crate is searched, and only a finding becomes a result
pub fn check(
    tcx: TyCtxt<'_>,
    must_finish: &BTreeSet<MustFinish>,
    can_receive_duty: bool,
) -> Result<Option<Obligations>, DriverError> {
    let walker = Walker::new(tcx, ExpansionLimits::DEFAULT);
    let mut judged = Judged::default();
    let mut follow_duty = false;
    let mut seen = HashSet::new();
    // each definition gets a separate walk. A shorter route to another type must not hide a loss
    for duty in tcx
        .crates(())
        .iter()
        .filter_map(|&krate| find_duty(&walker, krate))
        .filter(|duty| seen.insert(duty.id))
    {
        let types = Types::new(tcx, duty.id, &walker.rules);
        let named = types.occur();
        if !named && !can_receive_duty {
            continue;
        }
        let mut walk = DutyWalk::new(tcx, types);
        if !duty.is_reviewed {
            walk.refuse_runtime(duty.id)?;
        }
        follow_duty |= walk.run(Followed::Duty, named, &mut judged)?;
    }
    for &name in must_finish {
        let id = tcx
            .crates(())
            .iter()
            .filter(|krate| tcx.crate_name(**krate).as_str() == "std")
            .filter(|krate| walker.rules.is_standard(krate.as_def_id()))
            .find_map(|&krate| find_export(tcx, krate, name.path()))
            .ok_or(DriverError::MissingType(name.path()))?;
        let types = Types::new(tcx, id, &walker.rules);
        DutyWalk::new(tcx, types).run(Followed::Library(name), true, &mut judged)?;
    }

    let Some(watch) = Watch::new(follow_duty, must_finish.clone()) else {
        return Ok(None);
    };
    let open = judged
        .open
        .into_iter()
        .filter(|(id, _)| !judged.used.contains(id))
        .map(|(id, operations)| OpenObligation {
            function: printed_path(tcx, id),
            operations,
        })
        .collect::<BTreeSet<_>>();
    let functions = tcx
        .mir_keys(())
        .iter()
        .filter(|id| !matches!(tcx.def_kind(**id), DefKind::Ctor(..)))
        .count();
    Ok(Some(Obligations::new(
        watch,
        functions as u64,
        judged.owners.len() as u64,
        judged.findings,
        open.into_iter().collect(),
    )?))
}

/// The union of the searches counts each function once, even if it holds several types
#[derive(Default)]
struct Judged {
    owners: HashSet<DefId>,
    findings: Vec<LostValue>,
    open: HashMap<DefId, BTreeSet<String>>,
    used: HashSet<DefId>,
}

/// The type behind `bloodlust::linear::Duty`
struct DutyType {
    id: DefId,
    /// Whether the crate is a verified build of the reviewed runtime
    is_reviewed: bool,
}

/// Finds the type by its definition in the runtime package, never by the name of a type
fn find_duty(walker: &Walker<'_>, krate: CrateNum) -> Option<DutyType> {
    let tcx = walker.tcx;
    if tcx.crate_name(krate).as_str() != "bloodlust" {
        return None;
    }
    let export = find_export(tcx, krate, "bloodlust::linear::Duty")?;
    let id = if tcx.def_kind(export) == DefKind::TyAlias {
        tcx.type_of(export)
            .skip_binder()
            .ty_adt_def()
            .map_or(export, |adt| adt.did())
    } else {
        export
    };
    // a generic destructor could be a different one for each argument
    let has_one_destructor = tcx.def_kind(id) == DefKind::Struct
        && tcx.adt_destructor(id).is_some()
        && tcx.generics_of(id).is_empty();

    Some(DutyType {
        id,
        is_reviewed: has_one_destructor
            && walker.rules.trusted_key(id).as_deref() == Some("bloodlust::linear::duty::Duty"),
    })
}

/// Follows a public path from the root of a crate, including reexports
fn find_export(tcx: TyCtxt<'_>, krate: CrateNum, path: &str) -> Option<DefId> {
    let (modules, name) = path.rsplit_once("::")?;
    let parent = modules
        .split("::")
        .skip(1)
        .try_fold(krate.as_def_id(), |module, part| {
            tcx.module_children(module)
                .iter()
                .find_map(|child| match child.res {
                    Res::Def(DefKind::Mod, id) if child.ident.name.as_str() == part => Some(id),
                    _ => None,
                })
        })?;
    tcx.module_children(parent)
        .iter()
        .find_map(|child| match child.res {
            Res::Def(DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::TyAlias, id)
                if child.ident.name.as_str() == name =>
            {
                Some(id)
            }
            _ => None,
        })
}

/// Whether raw memory in a body was reviewed
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Trust {
    /// Every move into something without a destructor counts
    Checked,
    /// A reviewed operation is on the stack, and it accounts for its own raw memory
    ///
    /// The review ends at code that the caller of the operation chose, such as a closure
    Reviewed,
}

/// The same function can be reached from a reviewed operation and from elsewhere
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Visit<'tcx> {
    context: Context,
    instance: Instance<'tcx>,
    trust: Trust,
}

/// Each promoted initializer has its own locals, scopes and result
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Main,
    Promoted(Promoted),
}

/// A closed associated constant needs a value only if a use reaches it
enum Closed<'tcx> {
    Deferred(Visit<'tcx>),
    Scheduled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Uses,
    UnusedConstants,
}

/// Which conversions to function pointers can reach a caller
enum Pointers {
    AllCasts,
    NoStorage,
    Stored(ConstValue),
}

struct DutyWalk<'tcx> {
    tcx: TyCtxt<'tcx>,
    walker: Walker<'tcx>,
    types: Types<'tcx>,
    builder: CustodyBuilder,
    nodes: HashMap<Visit<'tcx>, NodeId>,
    queue: VecDeque<(Visit<'tcx>, NodeId)>,
    /// What each generic definition leaves to its caller
    open: HashMap<DefId, BTreeSet<String>>,
    /// Generic definitions that were judged for a concrete use
    used: HashSet<DefId>,
    /// Items judged on their own, so callers need not follow them
    closed: HashMap<DefId, Closed<'tcx>>,
    /// What the failed start of a thread does to each closure
    refusals: HashMap<(Context, Ty<'tcx>), NodeId>,
    /// Functions that hold a value, also when that depends on a type argument
    owners: HashSet<DefId>,
}

impl<'tcx> DutyWalk<'tcx> {
    fn new(tcx: TyCtxt<'tcx>, types: Types<'tcx>) -> Self {
        Self {
            tcx,
            walker: Walker::new(tcx, ExpansionLimits::DEFAULT),
            types,
            builder: CustodyBuilder::default(),
            nodes: HashMap::new(),
            queue: VecDeque::new(),
            open: HashMap::new(),
            used: HashSet::new(),
            closed: HashMap::new(),
            refusals: HashMap::new(),
            owners: HashSet::new(),
        }
    }

    /// A search requested only by a dependency contributes nothing unless it finds a loss or gap
    fn run(
        mut self,
        subject: Followed,
        requested: bool,
        judged: &mut Judged,
    ) -> Result<bool, DriverError> {
        for id in self.tcx.mir_keys(()) {
            self.add_root(*id)?;
        }
        self.drain(Phase::Uses)?;
        // preserve the compiler's root order even when several constants have no use
        for id in self.tcx.mir_keys(()) {
            self.schedule_closed(id.to_def_id());
        }
        self.drain(Phase::UnusedConstants)?;

        let custody: Custody = self.builder.finish()?;
        let findings = custody.findings(subject);
        if !requested && findings.is_empty() {
            return Ok(false);
        }
        judged.owners.extend(self.owners);
        judged.findings.extend(findings);
        judged.used.extend(self.used);
        for (id, operations) in self.open {
            judged.open.entry(id).or_default().extend(operations);
        }
        Ok(true)
    }

    fn drain(&mut self, phase: Phase) -> Result<(), DriverError> {
        while let Some((visit, node)) = self.queue.pop_front() {
            let mut body = BodyWalk::new(self, visit, phase);
            body.run();
            let (transfers, losses) = (body.transfers, body.losses);
            self.builder.describe(node, transfers, losses)?;
        }
        Ok(())
    }

    /// A changed runtime can have any destructor, so nothing about its duty is known
    fn refuse_runtime(&mut self, id: DefId) -> Result<(), DriverError> {
        let node = self
            .builder
            .intern("the runtime library".to_owned(), Owner::Local);
        self.builder.add_root(node);
        let loss = Loss {
            reason: LossReason::Unknown(UnknownReason::OpaqueDependency),
            operation: format!(
                "an unreviewed build of the bloodlust library ({:016x})",
                self.tcx.stable_crate_id(id.krate).as_u64()
            ),
            site: None,
            origin: None,
        };

        Ok(self.builder.describe(node, Vec::new(), vec![loss])?)
    }

    /// Every function starts here once, also one that nothing calls
    fn add_root(&mut self, id: LocalDefId) -> Result<(), DriverError> {
        let tcx = self.tcx;
        let def_id = id.to_def_id();
        let kind = tcx.def_kind(def_id);
        // constructors only store their inputs, and literal constants have no body
        if matches!(kind, DefKind::Ctor(..)) || tcx.is_trivial_const(id) {
            return Ok(());
        }

        let owner = tcx.typeck_root_def_id(def_id);
        let is_open = tcx.generics_of(owner).requires_monomorphization(tcx);
        let context = if is_open {
            let path = marker::root_path(tcx, owner.expect_local())?;
            self.walker.open_root(owner, path)
        } else {
            Context::Concrete
        };
        let args = match *tcx
            .type_of(def_id)
            .instantiate_identity()
            .skip_norm_wip()
            .kind()
        {
            ty::Closure(_, args) | ty::Coroutine(_, args) | ty::CoroutineClosure(_, args)
                if kind == DefKind::Closure =>
            {
                args
            }
            _ => GenericArgs::identity_for_item(tcx, def_id),
        };
        let instance = Instance::new_raw(def_id, tcx.erase_and_anonymize_regions(args));
        let visit = Visit {
            context,
            instance,
            trust: Trust::Checked,
        };
        if !is_open {
            if kind == DefKind::AssocConst {
                self.closed.insert(def_id, Closed::Deferred(visit));
                return Ok(());
            }
            self.closed.insert(def_id, Closed::Scheduled);
        }
        let node = self.intern(visit);
        self.builder.add_root(node);

        Ok(())
    }

    fn intern(&mut self, visit: Visit<'tcx>) -> NodeId {
        if let Some(node) = self.nodes.get(&visit) {
            return *node;
        }
        let id = visit.instance.def_id();
        let owner = match visit.instance.def {
            InstanceKind::Item(_) if id.is_local() => Owner::Local,
            _ if self.walker.rules.is_standard(id) => Owner::StandardLibrary,
            _ => Owner::Dependency,
        };
        if !visit.instance.args.has_non_region_param() {
            self.mark_used(id);
        }
        let node = self.builder.intern(label(visit.instance), owner);
        self.nodes.insert(visit, node);
        self.queue.push_back((visit, node));

        node
    }

    /// Notes that a definition is judged with the types of a concrete use
    fn mark_used(&mut self, id: DefId) {
        if id.is_local() {
            self.used.insert(self.tcx.typeck_root_def_id(id));
        }
    }

    /// Schedule a deferred root at its first use, even for a plain result type
    fn schedule_closed(&mut self, id: DefId) -> bool {
        let Some(root) = self.closed.get_mut(&id) else {
            return false;
        };
        if let Closed::Deferred(visit) = *root {
            *root = Closed::Scheduled;
            let node = self.intern(visit);
            self.builder.add_root(node);
        }
        true
    }

    /// Constants have evaluation MIR even when there is no optimized body in the metadata
    fn code(
        &self,
        context: Context,
        instance: Instance<'tcx>,
    ) -> Result<Cow<'tcx, Body<'tcx>>, BodyGap<'tcx>> {
        if let InstanceKind::Item(id) = instance.def
            && matches!(
                self.tcx.def_kind(id),
                DefKind::Const | DefKind::AssocConst | DefKind::AnonConst | DefKind::Static { .. }
            )
        {
            return Ok(Cow::Borrowed(self.tcx.mir_for_ctfe(id)));
        }
        self.walker.code(context, instance)
    }
}

/// Visit of one body
struct BodyWalk<'a, 'tcx> {
    walk: &'a mut DutyWalk<'tcx>,
    visit: Visit<'tcx>,
    phase: Phase,
    pointers: Pointers,
    transfers: Vec<Transfer>,
    losses: Vec<Loss>,
    /// A scope can belong to blocks that unwind and to others, and only the others lose anything
    scopes: HashMap<(SourceScope, bool), Frame>,
}

/// The definition containing the call can differ from the owner of the optimized body
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Caller {
    owner: DefId,
    trust: Trust,
}

impl Caller {
    fn checked(self) -> Self {
        Self {
            trust: Trust::Checked,
            ..self
        }
    }
}

/// What the calls that were inlined into a scope say about it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    /// The code counts, with raw memory judged like this
    Visited(Caller),
    /// A summary stands in for the code
    Replaced,
}

/// Where a value is lost or handed on
#[derive(Clone)]
struct Point {
    site: Option<Site>,
    origin: Option<SourceLocation>,
    passage: Passage,
}

impl<'a, 'tcx> BodyWalk<'a, 'tcx> {
    fn new(walk: &'a mut DutyWalk<'tcx>, visit: Visit<'tcx>, phase: Phase) -> Self {
        Self {
            walk,
            visit,
            phase,
            pointers: Pointers::AllCasts,
            transfers: Vec::new(),
            losses: Vec::new(),
            scopes: HashMap::new(),
        }
    }

    fn run(&mut self) {
        let tcx = self.walk.tcx;
        let id = self.visit.instance.def_id();
        if let InstanceKind::Item(id) = self.visit.instance.def {
            if let DefKind::Static { .. } = tcx.def_kind(id) {
                self.reserve_static(id);
            }
            if tcx.is_coroutine(id) && self.refuse_coroutine(id) {
                return;
            }
        }
        let code = match self.visit.instance.def {
            InstanceKind::Item(id) if tcx.is_coroutine(id) => {
                Ok(Cow::Borrowed(tcx.instance_mir(self.visit.instance.def)))
            }
            _ => self.walk.code(self.visit.context, self.visit.instance),
        };
        let Ok(body) = code else {
            // callers only hand over instances with a body
            let site = self
                .walk
                .walker
                .locate(tcx.def_span(id), Operation::Suspension);
            self.lose(
                LossReason::Unknown(UnknownReason::OpaqueDependency),
                label(self.visit.instance),
                Point {
                    site,
                    origin: None,
                    passage: Passage::Same,
                },
            );
            return;
        };
        self.hidden_owner(id, &body);
        self.promotions(self.visit.instance, self.visit.trust, Passage::Same);
        self.inspect(&body, Part::Main);
    }

    /// Each initializer contributes to the same path as the item that contains it
    fn inspect(&mut self, body: &Body<'tcx>, part: Part) {
        let tcx = self.walk.tcx;
        let instance = self.visit.instance;
        let initializer = match (part, instance.def) {
            (Part::Promoted(index), _) => Some(GlobalId {
                instance,
                promoted: Some(index),
            }),
            (Part::Main, InstanceKind::Item(id))
                if matches!(
                    tcx.def_kind(id),
                    DefKind::Const | DefKind::AssocConst | DefKind::AnonConst
                ) =>
            {
                Some(GlobalId {
                    instance,
                    promoted: None,
                })
            }
            _ => None,
        };
        if let Some(global) = initializer {
            self.pointers = self.initializer_pointers(global, body.return_ty());
        }
        if let Pointers::Stored(result) = self.pointers {
            let ty = body.return_ty();
            let raw = Const::Unevaluated(
                UnevaluatedConst {
                    promoted: body.source.promoted,
                    ..UnevaluatedConst::from_instance(self.visit.instance)
                },
                ty,
            );
            self.follow_stored_code(
                Some(Const::Val(result, ty)),
                raw,
                self.caller(),
                Passage::Same,
                body.span,
            );
        }
        self.body(body);
    }

    /// Asking rustc for a value can issue a hard error even if the result is discarded
    fn may_evaluate(&self, instance: Instance<'tcx>) -> bool {
        if instance.args.has_non_region_param() {
            return false;
        }
        match self.walk.tcx.def_kind(instance.def_id()) {
            DefKind::AssocConst | DefKind::AnonConst => self.phase == Phase::Uses,
            // rustc already evaluates closed free constants and statics
            _ => true,
        }
    }

    /// An initializer can only pass on code that its result can store
    fn initializer_pointers(&self, global: GlobalId<'tcx>, ty: Ty<'tcx>) -> Pointers {
        let tcx = self.walk.tcx;
        if !may_store_code(tcx, ty) {
            return Pointers::NoStorage;
        }
        if !self.may_evaluate(global.instance) {
            return Pointers::AllCasts;
        }
        let env = self.walk.walker.env(self.visit.context);
        match tcx.const_eval_global_id(env, global, tcx.def_span(global.instance.def_id())) {
            Ok(result) => Pointers::Stored(result),
            Err(_) => Pointers::AllCasts,
        }
    }

    /// Optimization can remove the last operand that mentioned a promotion
    fn promotions(&mut self, instance: Instance<'tcx>, trust: Trust, passage: Passage) {
        let InstanceKind::Item(id) = instance.def else {
            return;
        };
        let tcx = self.walk.tcx;
        if tcx.is_trivial_const(id) {
            return;
        }
        let visit = Visit {
            context: self.visit.context,
            instance,
            trust,
        };
        for (index, body) in tcx.promoted_mir(id).iter_enumerated() {
            let mut part = BodyWalk::new(self.walk, visit, self.phase);
            part.inspect(body, Part::Promoted(index));
            // a pointer can be called later even if it was produced during cleanup
            if passage == Passage::Cleanup {
                for transfer in &mut part.transfers {
                    if transfer.passage == Passage::Same {
                        transfer.passage = Passage::Cleanup;
                    }
                }
            } else {
                self.losses.extend(part.losses);
            }
            self.transfers.extend(part.transfers);
        }
    }

    /// A constant or static can keep a value behind a type that does not mention it
    fn hidden_owner(&mut self, id: DefId, body: &Body<'tcx>) {
        let tcx = self.walk.tcx;
        // AnonConst includes inline const blocks on the pinned compiler
        if !matches!(
            tcx.def_kind(id),
            DefKind::Static { .. } | DefKind::Const | DefKind::AssocConst | DefKind::AnonConst
        ) {
            return;
        }
        // only an extended temporary survives initialization. Normal moves and calls in the
        // initializer are judged by the same walk as in a function
        let mut loss = None;
        'blocks: for (block, data) in body.basic_blocks.iter_enumerated() {
            if data.is_cleanup {
                continue;
            }
            for (statement_index, statement) in data.statements.iter().enumerate() {
                let StatementKind::Assign(assignment) = &statement.kind else {
                    continue;
                };
                let place = match &assignment.1 {
                    Rvalue::Ref(_, _, place)
                    | Rvalue::RawPtr(_, place)
                    | Rvalue::Reborrow(_, _, place) => place,
                    _ => continue,
                };
                let ty = self.instantiate(body.local_decls[place.local].ty);
                if ty.is_some_and(|ty| !self.asks_directly(ty, View::Holds)) {
                    continue;
                }
                let borrowed = Location {
                    block,
                    statement_index,
                };
                if storage_survives(body, place.local, borrowed) {
                    if ty.is_some() {
                        loss = Some(LossReason::Escaped(Escape::Static));
                        break 'blocks;
                    }
                    loss = Some(LossReason::Unknown(UnknownReason::UnsupportedOperation));
                }
            }
        }
        if let Some(reason) = loss {
            let site = self
                .walk
                .walker
                .locate(tcx.def_span(id), Operation::ThreadLocal(id));
            self.lose(
                reason,
                format!("constant {}", printed_path(tcx, id)),
                Point {
                    site,
                    origin: None,
                    passage: Passage::Same,
                },
            );
        }
    }

    fn caller(&self) -> Caller {
        Caller {
            owner: self.visit.instance.def_id(),
            trust: self.visit.trust,
        }
    }

    fn body(&mut self, body: &Body<'tcx>) {
        // rustc records unevaluated operands before promotion and keeps this list even when
        // the read disappears. The initializer can lose an owner even if it returns an integer
        if let Some(constants) = &body.required_consts {
            for constant in constants {
                self.initializer(constant);
            }
        } else if let InstanceKind::Item(id) = self.visit.instance.def {
            // generated shims have no source initializers of their own
            let site = self
                .walk
                .walker
                .locate(body.span, Operation::Constant(body.return_ty()));
            self.lose(
                LossReason::Unknown(UnknownReason::UnsupportedOperation),
                format!("missing constants of {}", printed_path(self.walk.tcx, id)),
                Point {
                    site,
                    origin: None,
                    passage: Passage::Same,
                },
            );
        }
        if self.visit.instance.def_id().is_local()
            && body
                .local_decls
                .iter()
                .any(|local| self.asks(local.ty, View::Holds))
        {
            self.walk.owners.insert(self.visit.instance.def_id());
        }
        for data in body.basic_blocks.iter() {
            let passage = if data.is_cleanup {
                Passage::Cleanup
            } else {
                Passage::Same
            };
            for statement in &data.statements {
                let span = statement.source_info.span;
                let Frame::Visited(caller) = self.frame(body, statement.source_info.scope, passage)
                else {
                    continue;
                };
                self.constants(
                    ConstantOperands::of_statement(statement),
                    caller,
                    passage,
                    span,
                );
                match &statement.kind {
                    StatementKind::Assign(assignment) => {
                        self.assign(body, assignment.0, &assignment.1, caller, passage, span);
                    }
                    StatementKind::Intrinsic(intrinsic) => match &**intrinsic {
                        NonDivergingIntrinsic::CopyNonOverlapping(copy) => {
                            // MIR gives both pointers the same element type
                            let src = copy.src.ty(&body.local_decls, self.walk.tcx);
                            if caller.trust == Trust::Checked && src.builtin_deref(true)
                                .is_none_or(|ty| self.asks(ty, View::Storage))
                            {
                                let point = self.point(body, span, passage, Operation::Constant(src), copy.src.place());
                                self.lose(LossReason::Unknown(UnknownReason::UnsupportedOperation),
                                    "copy_nonoverlapping".to_owned(), point);
                            }
                        }
                        NonDivergingIntrinsic::Assume(_) => {}
                    },
                    // tags do not move fields. Storage markers matter only to constant borrows
                    StatementKind::SetDiscriminant { .. }
                    | StatementKind::StorageLive(_)
                    | StatementKind::StorageDead(_)
                    // compiler bookkeeping and diagnostics have no run-time ownership effect
                    | StatementKind::FakeRead(_)
                    | StatementKind::PlaceMention(_)
                    | StatementKind::AscribeUserType(..)
                    | StatementKind::Coverage(_)
                    | StatementKind::ConstEvalCounter
                    | StatementKind::Nop
                    | StatementKind::BackwardIncompatibleDropHint { .. } => {}
                }
            }
            let terminator = data.terminator();
            if let Frame::Visited(caller) = self.frame(body, terminator.source_info.scope, passage)
            {
                self.constants(
                    ConstantOperands::of_terminator(terminator),
                    caller,
                    passage,
                    terminator.source_info.span,
                );
                self.terminator(
                    body,
                    &terminator.kind,
                    caller,
                    passage,
                    terminator.source_info.span,
                );
            }
        }
        // optimized library code can keep the scope of a call and none of its statements, although the
        // call gave a value away
        for scope in body.source_scopes.indices() {
            let is_judged = [false, true]
                .into_iter()
                .any(|is_cleanup| self.scopes.contains_key(&(scope, is_cleanup)));
            if !is_judged {
                self.frame(body, scope, Passage::Same);
            }
        }
    }

    /// Judges the calls that disappeared into this body before the library was shipped
    fn frame(&mut self, body: &Body<'tcx>, scope: SourceScope, passage: Passage) -> Frame {
        let key = (scope, passage == Passage::Cleanup);
        if let Some(frame) = self.scopes.get(&key) {
            return *frame;
        }
        let data = &body.source_scopes[scope];
        let outer = match data.inlined_parent_scope.or(data.parent_scope) {
            Some(parent) => self.frame(body, parent, passage),
            None => Frame::Visited(self.caller()),
        };
        let frame = match (outer, data.inlined) {
            (Frame::Visited(caller), Some((callee, span))) => {
                self.inlined(callee, span, caller, passage)
            }
            _ => outer,
        };
        self.scopes.insert(key, frame);
        frame
    }

    fn inlined(
        &mut self,
        callee: Instance<'tcx>,
        span: Span,
        caller: Caller,
        passage: Passage,
    ) -> Frame {
        let Some(callee) = self.instantiate(callee) else {
            let site = self.walk.walker.locate(span, Operation::Inlined(callee));
            self.lose(
                LossReason::Unknown(UnknownReason::UnresolvedGeneric),
                label(callee),
                Point {
                    site,
                    origin: None,
                    passage,
                },
            );
            return Frame::Visited(Caller {
                owner: callee.def_id(),
                ..caller
            });
        };
        let point = Point {
            site: self.walk.walker.locate(span, Operation::Inlined(callee)),
            origin: None,
            passage,
        };
        let inputs = self.inputs(callee);
        match self.apply(callee, &inputs, caller, &point) {
            Applied::Visit(trust) => {
                let tcx = self.walk.tcx;
                // constructors have evaluation MIR only and never have promotions
                if let InstanceKind::Item(id) = callee.def
                    && !tcx.is_constructor(id)
                    && !tcx.is_mir_available(id)
                {
                    self.lose(
                        LossReason::Unknown(UnknownReason::OpaqueDependency),
                        label(callee),
                        point,
                    );
                } else {
                    self.promotions(callee, trust, passage);
                }
                Frame::Visited(Caller {
                    owner: callee.def_id(),
                    trust,
                })
            }
            Applied::Done => Frame::Replaced,
        }
    }

    /// Lists the argument types of a function from its signature
    fn inputs(&self, instance: Instance<'tcx>) -> Vec<Ty<'tcx>> {
        let tcx = self.walk.tcx;
        let id = instance.def_id();
        if !matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn) {
            return Vec::new();
        }
        let env = self.walk.walker.env(self.visit.context);
        tcx.try_normalize_erasing_regions(env, tcx.fn_sig(id).instantiate(tcx, instance.args))
            .map(|signature| {
                tcx.instantiate_bound_regions_with_erased(signature)
                    .inputs()
                    .to_vec()
            })
            .unwrap_or_default()
    }

    fn assign(
        &mut self,
        body: &Body<'tcx>,
        place: Place<'tcx>,
        value: &Rvalue<'tcx>,
        caller: Caller,
        passage: Passage,
        span: Span,
    ) {
        let tcx = self.walk.tcx;
        match value {
            Rvalue::Cast(CastKind::PointerCoercion(coercion, _), operand, target) => {
                self.coerce(body, *coercion, operand, *target, caller, passage, span);
            }
            Rvalue::Cast(CastKind::Transmute, operand, target)
                if caller.trust == Trust::Checked =>
            {
                let source = operand.ty(&body.local_decls, tcx);
                // a different field can keep the target's destructor alive
                let loses_owner = match self.instantiate((source, *target)) {
                    Some((from, to)) if from == to => false,
                    Some((from, _)) => {
                        if let Context::Generic(root, _) = self.visit.context
                            && depends_on_caller(from)
                        {
                            self.leave_open(root, format!("transmute of {}", printed(from)));
                        }
                        self.asks_directly(from, View::Holds)
                    }
                    None => self.asks(source, View::Holds),
                };
                if loses_owner {
                    let point = self.point(
                        body,
                        span,
                        passage,
                        Operation::Constant(source),
                        operand.place(),
                    );
                    self.escape(Escape::RawOwnership, "transmute".to_owned(), point);
                }
            }
            Rvalue::Aggregate(kind, operands) if caller.trust == Trust::Checked => {
                let AggregateKind::Adt(id, ..) = **kind else {
                    return self.store(body, place, caller.trust, passage, span);
                };
                let adt = tcx.adt_def(id);
                if adt.is_union() || adt.is_manually_drop() {
                    for operand in operands {
                        let ty = operand.ty(&body.local_decls, tcx);
                        if self.asks(ty, View::Holds) {
                            let point = self.point(
                                body,
                                span,
                                passage,
                                Operation::Constant(ty),
                                operand.place(),
                            );
                            self.escape(Escape::Forgotten, printed_path(tcx, id), point);
                        }
                    }
                }
            }
            // reviewed moves, ordinary assignments and borrows keep the owner visible
            Rvalue::Aggregate(..)
            | Rvalue::Use(..)
            | Rvalue::Repeat(..)
            | Rvalue::Ref(..)
            | Rvalue::RawPtr(..)
            | Rvalue::Reborrow(..)
            | Rvalue::ThreadLocalRef(..)
            | Rvalue::CopyForDeref(..)
            | Rvalue::WrapUnsafeBinder(..)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Discriminant(_)
            | Rvalue::Cast(
                CastKind::Transmute
                | CastKind::PointerExposeProvenance
                | CastKind::PointerWithExposedProvenance
                | CastKind::IntToInt
                | CastKind::FloatToInt
                | CastKind::FloatToFloat
                | CastKind::IntToFloat
                | CastKind::PtrToPtr
                | CastKind::FnPtrToPtr
                | CastKind::BoxDerefTransmute
                | CastKind::Subtype,
                ..,
            ) => {}
        }
        self.store(body, place, caller.trust, passage, span);
    }

    /// A write through a raw pointer moves the value to memory that no destructor watches
    fn store(
        &mut self,
        body: &Body<'tcx>,
        place: Place<'tcx>,
        trust: Trust,
        passage: Passage,
        span: Span,
    ) {
        let tcx = self.walk.tcx;
        if trust == Trust::Reviewed {
            return;
        }
        let Some(target) = raw_target(tcx, body, place) else {
            return;
        };
        let (RawTarget::Value(ty) | RawTarget::Union(ty)) = target;
        let storage = self.instantiate(ty);
        if let Some(storage) = storage
            && !self.asks_directly(storage, View::Storage)
        {
            if let Context::Generic(root, _) = self.visit.context
                && depends_on_caller(storage)
            {
                self.leave_open(
                    root,
                    format!("write through a raw pointer to {}", printed(storage)),
                );
            }
            return;
        }
        let point = self.point(body, span, passage, Operation::Constant(ty), None);
        match target {
            RawTarget::Value(_) => self.raw_write(storage, "write through a raw pointer", &point),
            // an overlapping field can be overwritten even when the new value is just a number
            RawTarget::Union(_) => self.lose(
                LossReason::Unknown(UnknownReason::UnsupportedOperation),
                "write through a raw pointer to a union".to_owned(),
                point,
            ),
        }
    }

    /// An owner escapes on a move. A write of storage alone can overwrite a live owner
    fn raw_write(&mut self, ty: Option<Ty<'tcx>>, operation: &str, point: &Point) {
        if ty.is_some_and(|ty| self.asks_directly(ty, View::Holds)) {
            self.escape(Escape::RawOwnership, operation.to_owned(), point.clone());
        } else if ty.is_none_or(|ty| self.asks_directly(ty, View::Storage)) {
            self.lose(
                LossReason::Unknown(UnknownReason::UnsupportedOperation),
                operation.to_owned(),
                point.clone(),
            );
        }
    }

    /// Follows the code that a value carries once its type no longer shows it
    #[expect(clippy::too_many_arguments, reason = "the parts of one statement")]
    fn coerce(
        &mut self,
        body: &Body<'tcx>,
        coercion: PointerCoercion,
        operand: &Operand<'tcx>,
        target: Ty<'tcx>,
        caller: Caller,
        passage: Passage,
        span: Span,
    ) {
        let source = operand.ty(&body.local_decls, self.walk.tcx);
        let point = self.point(
            body,
            span,
            passage,
            Operation::Call(source),
            operand.place(),
        );
        match coercion {
            PointerCoercion::ReifyFnPointer(_) | PointerCoercion::ClosureFnPointer(_) => {
                // constant evaluation cannot call a function pointer. With open parameters
                // the result may still select any of the casts
                if !matches!(self.pointers, Pointers::AllCasts) {
                    return;
                }
                self.function_pointer(source, caller, point);
            }
            PointerCoercion::Unsize => {
                let context = self.visit.context;
                let later = Point {
                    passage: Passage::Thread,
                    ..point.clone()
                };
                let (Some(from), Some(to)) = (self.instantiate(source), self.instantiate(target))
                else {
                    return self.lose(
                        LossReason::Unknown(UnknownReason::HandedOver),
                        format!("coercion from {} to {}", printed(source), printed(target)),
                        point,
                    );
                };
                // only a lifetime changes
                if from == to {
                    return;
                }
                let env = self.walk.walker.env(context);
                let Some(Coercion {
                    value,
                    object,
                    is_lent,
                }) = Coercion::find(self.walk.tcx, env, from, to)
                else {
                    return self.lose(
                        LossReason::Unknown(UnknownReason::HandedOver),
                        format!("coercion from {} to {}", printed(from), printed(to)),
                        point,
                    );
                };
                let ty::Dynamic(predicates, _) = *object.kind() else {
                    return;
                };
                // only the changed tail is erased, regardless of what its siblings own
                let is_erased = !is_lent && self.asks_directly(value, View::Holds);
                if is_erased && caller.trust == Trust::Checked {
                    self.escape(Escape::TypeErasure, printed(to), point.clone());
                }
                // an object of another object has the methods that were judged when that was created
                if value.is_trait() {
                    return;
                }
                // nobody who has the object can see what its type does, so all of it is judged here
                // the end of a value inside was judged above, and nobody can end what is only lent
                if !is_erased && !is_lent {
                    let callee = self.walk.walker.resolve_glue(context, value);
                    self.call(callee, &[value], caller.checked(), &later);
                }
                if let Some(principal) = predicates.principal() {
                    let tcx = self.walk.tcx;
                    let implemented = principal.with_self_ty(tcx, value);
                    let implemented = tcx.instantiate_bound_regions_with_erased(implemented);
                    self.object_methods(implemented, caller, &later);
                }
            }
            PointerCoercion::UnsafeFnPointer
            | PointerCoercion::MutToConstPointer
            | PointerCoercion::ArrayToPointer => {}
        }
    }

    /// A pointer or assembly symbol can invoke the function later, outside the caller's review
    fn function_pointer(&mut self, source: Ty<'tcx>, caller: Caller, point: Point) {
        match self.instantiate(source) {
            Some(source) => {
                let callee = self.walk.walker.reified(self.visit.context, source);
                let later = Point {
                    passage: Passage::Thread,
                    ..point
                };
                self.call(callee, &[], caller.checked(), &later);
            }
            None => self.lose(
                LossReason::Unknown(UnknownReason::HandedOver),
                format!("function pointer to {}", printed(source)),
                point,
            ),
        }
    }

    /// Judges every method that an object offers, also the ones of supertraits
    fn object_methods(&mut self, implemented: TraitRef<'tcx>, caller: Caller, point: &Point) {
        let tcx = self.walk.tcx;
        let context = self.visit.context;
        let env = self.walk.walker.env(context);
        for reference in inherited(tcx, env, implemented) {
            let Some(reference) = reference else {
                self.lose(
                    LossReason::Unknown(UnknownReason::HandedOver),
                    format!("supertrait of {implemented}"),
                    point.clone(),
                );
                continue;
            };
            for &method in tcx.own_existential_vtable_entries(reference.def_id) {
                // a method of an object has no parameters of its own except lifetimes
                let args = reference
                    .args
                    .extend_to(tcx, method, |_, _| tcx.lifetimes.re_erased.into());
                // the compiler leaves the slot of a method empty when nobody can call it
                if tcx.instantiate_and_check_impossible_clauses((method, args)) {
                    continue;
                }
                let callee = self.walk.walker.resolve(context, method, args);
                self.call(callee, &[reference.self_ty()], caller.checked(), point);
            }
        }
    }

    /// Visits an initializer with the same substitutions as its use, including trait defaults
    fn initializer(&mut self, constant: &ConstOperand<'tcx>) {
        let Some(callee) = self.initializer_target(constant.const_) else {
            return;
        };
        let point = Point {
            site: self
                .walk
                .walker
                .locate(constant.span, Operation::Constant(constant.const_.ty())),
            origin: None,
            passage: Passage::Same,
        };
        self.call(callee, &[], self.caller(), &point);
    }

    fn initializer_target(&self, raw: Const<'tcx>) -> Option<Callee<'tcx>> {
        let (id, args) = match raw {
            Const::Unevaluated(value, _) if value.promoted.is_none() => {
                (value.def, self.instantiate(value.args))
            }
            Const::Ty(_, value) => {
                let ty::ConstKind::Alias(_, alias) = value.kind() else {
                    return None;
                };
                match alias.kind {
                    ty::AliasConstKind::Projection { def_id }
                    | ty::AliasConstKind::InherentImpl { def_id }
                    | ty::AliasConstKind::Free { def_id }
                    | ty::AliasConstKind::Anon { def_id } => (def_id, self.instantiate(alias.args)),
                    // Self is not a substitution for the parameters of the impl
                    ty::AliasConstKind::InherentSelf { def_id } => (def_id, None),
                }
            }
            // the enclosing item schedules all its promotions, even without a surviving operand
            Const::Unevaluated(..) | Const::Val(..) => return None,
        };
        Some(match args {
            Some(args) => self.walk.walker.resolve(self.visit.context, id, args),
            None => Callee::Unresolved(
                UnknownReason::UnresolvedGeneric,
                printed_path(self.walk.tcx, id),
            ),
        })
    }

    fn constants(
        &mut self,
        found: Vec<ConstOperand<'tcx>>,
        caller: Caller,
        passage: Passage,
        span: Span,
    ) {
        for constant in found {
            self.stored_code(&constant, caller, passage, span);
            self.foreign_static(&constant, passage, span);
        }
    }

    /// Follows the functions behind a constant, which no statement of a visited body turns into
    /// pointers
    fn stored_code(
        &mut self,
        constant: &ConstOperand<'tcx>,
        caller: Caller,
        passage: Passage,
        span: Span,
    ) {
        let raw = constant.const_;
        if matches!(raw, Const::Unevaluated(value, _) if value.promoted.is_some()) {
            return;
        }
        if !may_store_code(self.walk.tcx, raw.ty()) {
            return;
        }
        let value = self.instantiate(raw);
        if let Some(value) = value
            && value.ty() != raw.ty()
            && !may_store_code(self.walk.tcx, value.ty())
        {
            return;
        }
        let selects = match value {
            // the type of a table of callbacks can hide what the callbacks do
            Some(Const::Unevaluated(value, _)) => {
                self.walk.types.selects(value.def, value.args)
                    || value
                        .args
                        .types()
                        .any(|ty| self.asks_directly(ty, View::Names))
            }
            Some(Const::Ty(..) | Const::Val(..)) | None => false,
        };
        if !selects && !self.asks(raw.ty(), View::Names) {
            return;
        }
        self.follow_stored_code(value, raw, caller, passage, span);
    }

    /// Required constants are scheduled before the body reads its operands
    fn operand_code(
        &self,
        value: Option<Const<'tcx>>,
        raw: Const<'tcx>,
        span: Span,
    ) -> Vec<StoredCode<'tcx>> {
        let walker = &self.walk.walker;
        let context = self.visit.context;
        if matches!(value, Some(Const::Val(..))) {
            return walker.stored_code(context, value, raw, span);
        }
        if value.has_non_region_param() {
            return walker.unevaluated_code(context, value, raw);
        }
        match self.initializer_target(raw) {
            Some(Callee::Known(instance)) if !self.may_evaluate(instance) => {
                // a filtered or unresolved dependency cannot stand in for a checked initializer
                let visit = Visit {
                    instance,
                    context: Context::Concrete,
                    trust: Trust::Checked,
                };
                if self.walk.nodes.contains_key(&visit) {
                    return Vec::new();
                }
            }
            Some(Callee::Known(_)) => return walker.stored_code(context, value, raw, span),
            _ if self.phase == Phase::Uses => return walker.stored_code(context, value, raw, span),
            _ => {}
        }
        vec![StoredCode::Missing(format!(
            "constant {raw} of type {}",
            raw.ty()
        ))]
    }

    /// The review of a library operation covers the code that its constants select
    fn follow_stored_code(
        &mut self,
        value: Option<Const<'tcx>>,
        raw: Const<'tcx>,
        caller: Caller,
        passage: Passage,
        span: Span,
    ) {
        let point = Point {
            site: self.walk.walker.locate(span, Operation::Constant(raw.ty())),
            origin: None,
            passage,
        };
        let caller = match raw {
            Const::Unevaluated(value, _) if self.walk.walker.rules.is_standard(value.def) => caller,
            _ => caller.checked(),
        };
        // the code can run at any later time
        let later = Point {
            passage: Passage::Thread,
            ..point.clone()
        };
        for code in self.operand_code(value, raw, span) {
            match code {
                StoredCode::Function(instance) | StoredCode::Destructor(instance) => {
                    self.enter(self.visit.context, instance, &[], caller, &later);
                }
                StoredCode::Missing(operation) => match self.visit.context {
                    // the compiler has no value before the caller chose the types
                    Context::Generic(root, _) if value.has_non_region_param() => {
                        self.leave_open(root, operation);
                    }
                    _ => self.lose(
                        LossReason::Unknown(UnknownReason::FunctionPointer),
                        operation,
                        point.clone(),
                    ),
                },
            }
        }
    }

    /// A static of another crate can keep a value forever, like one of this crate
    fn foreign_static(&mut self, constant: &ConstOperand<'tcx>, passage: Passage, span: Span) {
        let tcx = self.walk.tcx;
        let Some(id) = constant.check_static_ptr(tcx) else {
            return;
        };
        if id.is_local() || self.walk.walker.rules.is_standard(id) {
            return;
        }
        let ty = tcx.type_of(id).instantiate_identity().skip_norm_wip();
        if self.asks(ty, View::Hands) {
            let site = self.walk.walker.locate(span, Operation::ThreadLocal(id));
            let point = Point {
                site,
                origin: None,
                passage,
            };
            self.escape(Escape::Static, printed_path(tcx, id), point);
        }
    }

    fn reserve_static(&mut self, id: DefId) {
        let tcx = self.walk.tcx;
        let ty = tcx.type_of(id).instantiate_identity().skip_norm_wip();
        if self.asks(ty, View::Hands) {
            let site = self
                .walk
                .walker
                .locate(tcx.def_span(id), Operation::ThreadLocal(id));
            self.lose(
                LossReason::Escaped(Escape::Static),
                format!("static {}", printed_path(tcx, id)),
                Point {
                    site,
                    origin: None,
                    passage: Passage::Same,
                },
            );
        }
    }

    /// The end of a suspended function with a value inside is outside the supported set
    fn refuse_coroutine(&mut self, id: DefId) -> bool {
        let tcx = self.walk.tcx;
        let ty = tcx.type_of(id).instantiate_identity().skip_norm_wip();
        let body = tcx.instance_mir(self.visit.instance.def);
        let is_owner = self.asks(ty, View::Hands)
            || body
                .local_decls
                .iter()
                .any(|local| self.asks(local.ty, View::Holds));
        if is_owner {
            self.walk.owners.insert(id);
            let site = self
                .walk
                .walker
                .locate(tcx.def_span(id), Operation::Suspension);
            self.lose(
                LossReason::Unknown(UnknownReason::Coroutine),
                "future that can be dropped before it finishes".to_owned(),
                Point {
                    site,
                    origin: None,
                    passage: Passage::Same,
                },
            );
        }

        is_owner
    }

    fn terminator(
        &mut self,
        body: &Body<'tcx>,
        kind: &TerminatorKind<'tcx>,
        caller: Caller,
        passage: Passage,
        span: Span,
    ) {
        let tcx = self.walk.tcx;
        match kind {
            TerminatorKind::Call { func, args, .. } | TerminatorKind::TailCall { func, args, .. } => {
                if let TerminatorKind::Call { destination, .. } = kind {
                    self.store(body, *destination, caller.trust, passage, span);
                }
                let ty = func.ty(&body.local_decls, tcx);
                if matches!(func, Operand::Constant(_)) && ty.is_fn_ptr() {
                    // the constant already led to the function behind it
                    return;
                }
                let caller = if is_chosen_by_caller(tcx, ty) {
                    caller.checked()
                } else {
                    caller
                };
                let inputs = args
                    .iter()
                    .filter_map(|arg| self.instantiate(arg.node.ty(&body.local_decls, tcx)))
                    .collect::<Vec<_>>();
                let value = args
                    .iter()
                    .zip(&inputs)
                    .find(|(_, ty)| self.asks_directly(**ty, View::Holds))
                    .and_then(|(arg, _)| arg.node.place());
                let point = self.point(body, span, passage, Operation::Call(ty), value);
                let callee = match self.instantiate(ty) {
                    Some(ty) => self.walk.walker.resolve_type(self.visit.context, ty),
                    None => Callee::Unresolved(UnknownReason::UnresolvedGeneric, printed(ty)),
                };
                self.call(callee, &inputs, caller, &point);
            }
            TerminatorKind::Drop { place, .. } => {
                let ty = place.ty(&body.local_decls, tcx).ty;
                let caller = if matches!(ty.kind(), ty::Param(_) | ty::Alias(..)) {
                    caller.checked()
                } else {
                    caller
                };
                let point = self.point(body, span, passage, Operation::Drop(ty), Some(*place));
                let callee = match self.instantiate(ty) {
                    Some(ty) => self.walk.walker.resolve_glue(self.visit.context, ty),
                    None => Callee::Unresolved(
                        UnknownReason::MissingDropGlue,
                        format!("drop of {}", printed(ty)),
                    ),
                };
                let inputs = self.instantiate(ty).into_iter().collect::<Vec<_>>();
                self.call(callee, &inputs, caller, &point);
            }
            TerminatorKind::InlineAsm { operands, .. } => {
                use rustc_middle::mir::InlineAsmOperand;

                for operand in operands {
                    if let InlineAsmOperand::SymFn { value } = operand {
                        let source = value.const_.ty();
                        let point = self.point(body, span, passage, Operation::Call(source), None);
                        self.function_pointer(source, caller, point);
                    }
                    if let InlineAsmOperand::Out { place: Some(place), .. }
                    | InlineAsmOperand::InOut { out_place: Some(place), .. } = operand
                    {
                        self.store(body, *place, caller.trust, passage, span);
                    }
                    if let InlineAsmOperand::In { value, .. }
                    | InlineAsmOperand::InOut {
                        in_value: value, ..
                    } = operand
                        && let ty = value.ty(&body.local_decls, tcx)
                        && self.asks(ty, View::Hands)
                    {
                        let point =
                            self.point(body, span, passage, Operation::Assembly, value.place());
                        self.lose(
                            LossReason::Unknown(UnknownReason::InlineAssembly),
                            "inline assembly".to_owned(),
                            point,
                        );
                    }
                }
            }
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::UnwindResume
            | TerminatorKind::UnwindTerminate(_)
            | TerminatorKind::Return
            | TerminatorKind::Unreachable
            | TerminatorKind::Assert { .. }
            | TerminatorKind::FalseEdge { .. }
            | TerminatorKind::FalseUnwind { .. }
            // the body of a coroutine is refused as a whole
            | TerminatorKind::Yield { .. }
            | TerminatorKind::CoroutineDrop => {}
        }
    }

    /// Hands values to a callee, or records why it cannot be followed
    fn call(&mut self, callee: Callee<'tcx>, inputs: &[Ty<'tcx>], caller: Caller, point: &Point) {
        match callee {
            Callee::Alternatives(targets) => {
                for target in targets {
                    let context = self
                        .walk
                        .walker
                        .branch(self.visit.context, target.assumptions);
                    self.enter(context, target.instance, inputs, caller, point);
                }
            }
            Callee::Known(instance) => {
                self.enter(self.visit.context, instance, inputs, caller, point);
            }
            Callee::Nothing => {}
            Callee::CallerMethod {
                root, operation, ..
            } => {
                if self.hands(inputs) || inputs.iter().any(|ty| depends_on_caller(*ty)) {
                    self.leave_open(root, operation);
                }
            }
            Callee::CallerDrop(root, ty) => self.leave_open(root, format!("drop of {ty}")),
            Callee::Virtual {
                method,
                args,
                operation,
                ..
            } => {
                // only this crate and those that use it can create such an object, and each one is
                // judged where it is created
                let is_ours = self
                    .walk
                    .tcx
                    .trait_of_assoc(method)
                    .is_some_and(|id| id.is_local())
                    || args.types().any(|ty| names_local(ty));
                if self.hands(inputs) && !is_ours {
                    self.lose(
                        LossReason::Unknown(UnknownReason::DynamicDispatch),
                        operation,
                        point.clone(),
                    );
                }
            }
            Callee::Unresolved(reason, operation) => {
                let is_judged = match reason {
                    // the code behind a pointer or an object was judged where that was created
                    UnknownReason::FunctionPointer => {
                        !self.hands(inputs) || inputs.iter().any(|ty| names_local(*ty))
                    }
                    UnknownReason::DynamicDispatch => !self.hands(inputs),
                    // each use of a generic function is judged again with the types it has there
                    _ => matches!(self.visit.context, Context::Generic(..)) && !self.hands(inputs),
                };
                if !is_judged {
                    self.lose(LossReason::Unknown(reason), operation, point.clone());
                }
            }
        }
    }

    fn leave_open(&mut self, root: DefId, operation: String) {
        self.walk.open.entry(root).or_default().insert(operation);
    }

    /// Whether a caller could supply a value that must be finished and that the callee then has
    ///
    /// A type parameter owns nothing itself, so the search does not follow such a call
    fn supplies_value(&self, instance: Instance<'tcx>, inputs: &[Ty<'tcx>]) -> bool {
        instance
            .args
            .types()
            .any(|ty| ty.has_non_region_param())
            // code outside of the library can also create the value itself
            && (!self.walk.walker.rules.is_standard(instance.def_id())
                || inputs.iter().any(|ty| depends_on_caller(*ty)))
    }

    fn enter(
        &mut self,
        context: Context,
        instance: Instance<'tcx>,
        inputs: &[Ty<'tcx>],
        caller: Caller,
        point: &Point,
    ) {
        if let InstanceKind::Item(id) = instance.def
            && self.walk.tcx.is_trivial_const(id)
        {
            return;
        }
        if let InstanceKind::Shim(ShimKind::DropGlue(_, Some(ty))) = instance.def
            && self.walk.types.is_seed(ty)
        {
            return self.lose(
                LossReason::Dropped,
                format!("drop of {}", printed(ty)),
                point.clone(),
            );
        }
        // a function pointer says nothing about its arguments, and the declaration names all of them
        let declared = self.inputs(instance);
        let inputs = if declared.is_empty() {
            inputs
        } else {
            &declared
        };
        if let Context::Generic(root, _) = context
            && self.supplies_value(instance, inputs)
        {
            let label = label(instance);
            let operation = match instance.def {
                InstanceKind::Shim(ShimKind::DropGlue(..)) => label,
                _ => format!("call of {label}"),
            };
            self.leave_open(root, operation);
        }
        let trust = match self.apply(instance, inputs, caller, point) {
            Applied::Visit(trust) => trust,
            Applied::Done => return,
        };
        // without a parameter left, the bounds of the caller say nothing more
        let context = if instance.args.has_non_region_param() {
            context
        } else {
            Context::Concrete
        };
        let env = self.walk.walker.env(context);
        if matches!(instance.def, InstanceKind::Item(id) if self.walk.schedule_closed(id))
            || !self.walk.types.concerns(context, env, instance)
        {
            return;
        }
        if let Err(gap) = self.walk.code(context, instance) {
            match gap {
                // a contract refuses every future, and here only one with a value inside
                BodyGap::Missing(UnknownReason::Coroutine) if !self.hands(inputs) => {
                    match instance.def {
                        InstanceKind::Shim(ShimKind::DropGlue(_, Some(ty))) => {
                            self.end_future(context, ty, caller, point);
                        }
                        _ => self.transfer(context, instance, trust, point),
                    }
                }
                BodyGap::Inert => {}
                BodyGap::Selects(callee) => {
                    self.call(callee, inputs, Caller { trust, ..caller }, point)
                }
                BodyGap::Missing(reason) => {
                    // unread code can receive a value, or create one and hand it to the crate's code
                    let is_hidden = match reason {
                        UnknownReason::UnsupportedShim => true,
                        UnknownReason::OpaqueDependency => {
                            self.walk.types.selects(instance.def_id(), instance.args)
                        }
                        _ => false,
                    };
                    if is_hidden || (trust == Trust::Checked && self.hands(inputs)) {
                        self.lose(LossReason::Unknown(reason), label(instance), point.clone());
                    }
                }
            }
            return;
        }
        self.transfer(context, instance, trust, point);
    }

    /// Drops everything that a future can hold at one of its stops
    fn end_future(&mut self, context: Context, future: Ty<'tcx>, caller: Caller, point: &Point) {
        let env = self.walk.walker.env(context);
        for part in types::held_by_future(self.walk.tcx, future) {
            let part = self
                .walk
                .tcx
                .try_normalize_erasing_regions(env, part)
                .unwrap_or_else(|_| part.skip_norm_wip());
            let callee = self.walk.walker.resolve_glue(context, part);
            self.call(callee, &[part], caller, point);
        }
    }

    /// Adds the way into an instance with a body, and visits it once
    fn transfer(
        &mut self,
        context: Context,
        instance: Instance<'tcx>,
        trust: Trust,
        point: &Point,
    ) {
        if self.walk.nodes.len() >= MAX_INSTANCES {
            return self.lose(
                LossReason::Unknown(UnknownReason::ExpansionCap),
                label(instance),
                point.clone(),
            );
        }
        let callee = self.walk.intern(Visit {
            context,
            instance,
            trust,
        });
        self.transfers.push(Transfer {
            callee,
            passage: point.passage,
            site: point.site.clone(),
            origin: point.origin.clone(),
        });
    }

    /// Applies the review of a callee, if it has one
    fn apply(
        &mut self,
        instance: Instance<'tcx>,
        inputs: &[Ty<'tcx>],
        caller: Caller,
        point: &Point,
    ) -> Applied {
        let trust = caller.trust;
        // a reification shim for a track_caller function has no caller of its own
        let (InstanceKind::Item(id)
        | InstanceKind::Intrinsic(id)
        | InstanceKind::Shim(ShimKind::Reify(id, _))) = instance.def
        else {
            // glue and shims continue the operation that needs them
            return Applied::Visit(trust);
        };
        let rules = &self.walk.walker.rules;
        let Some(key) = rules.trusted_key(id) else {
            return Applied::Visit(Trust::Checked);
        };
        if !rules.is_standard(id) {
            // the runtime itself was reviewed instead of analyzed
            return Applied::Visit(Trust::Reviewed);
        }
        let mut review = summary(self.walk.tcx, id, &key, |ty| self.walk.types.is_seed(ty));
        if matches!(review, None | Some(Summary::CopiesStorage))
            && trust == Trust::Checked
            && !rules.is_standard(caller.owner)
            && library::needs_review(self.walk.tcx, id, &key)
        {
            // an unsafe operation can copy the storage even through a shared reference
            if let Context::Generic(root, _) = self.visit.context
                && instance.args.types().any(|ty| ty.has_non_region_param())
            {
                self.leave_open(root, format!("call of {}", label(instance)));
            }
            if review.is_none()
                && instance
                    .args
                    .types()
                    .any(|ty| self.asks_directly(ty, View::Storage))
            {
                review = Some(Summary::Unreviewed);
            }
        }
        match review {
            None => Applied::Visit(trust),
            Some(Summary::Unreviewed) => {
                self.lose(
                    LossReason::Unknown(UnknownReason::UnsupportedOperation),
                    key,
                    point.clone(),
                );
                Applied::Visit(Trust::Checked)
            }
            Some(Summary::Keeps) => Applied::Visit(Trust::Reviewed),
            Some(Summary::CopiesStorage) => {
                if trust == Trust::Checked
                    && instance
                        .args
                        .types()
                        .any(|ty| self.asks_directly(ty, View::Storage))
                {
                    self.lose(
                        LossReason::Unknown(UnknownReason::UnsupportedOperation),
                        key,
                        point.clone(),
                    );
                }
                Applied::Done
            }
            Some(Summary::WritesStorage) => {
                if trust == Trust::Checked {
                    self.raw_write(instance.args.types().next(), &key, point);
                }
                Applied::Done
            }
            Some(Summary::Joins) => Applied::Done,
            Some(Summary::Escapes(escape)) => {
                if trust == Trust::Checked
                    && inputs.iter().any(|ty| self.asks_directly(*ty, View::Holds))
                {
                    self.escape(escape, key, point.clone());
                }
                Applied::Done
            }
            Some(Summary::Forgets) => {
                if trust == Trust::Checked && self.hands(inputs) {
                    self.escape(Escape::Forgotten, key, point.clone());
                }
                Applied::Done
            }
            Some(action @ (Summary::Catches | Summary::Spawns)) => {
                // the two catch_unwind definitions reverse their type parameters
                let Some(&closure) = inputs.last() else {
                    self.lose(
                        LossReason::Unknown(UnknownReason::HandedOver),
                        key,
                        point.clone(),
                    );
                    return Applied::Done;
                };
                let mut started = point.clone();
                if action == Summary::Spawns {
                    self.refuse_start(&key, closure, point);
                    started.passage = Passage::Thread;
                }
                self.invoke(closure, &started);
                Applied::Done
            }
        }
    }

    /// The system can refuse a new thread, and the closure is dropped then without a call
    fn refuse_start(&mut self, key: &str, closure: Ty<'tcx>, point: &Point) {
        let context = self.visit.context;
        let node = match self.walk.refusals.get(&(context, closure)) {
            Some(node) => *node,
            None => {
                let mut refusal = BodyWalk::new(self.walk, self.visit, self.phase);
                let callee = refusal.walk.walker.resolve_glue(context, closure);
                let inside = Point {
                    site: None,
                    origin: None,
                    passage: Passage::Same,
                };
                refusal.call(callee, &[closure], refusal.caller().checked(), &inside);
                let (transfers, losses) = (refusal.transfers, refusal.losses);
                let node = self.walk.builder.intern(
                    format!("{key}, when the thread cannot start"),
                    Owner::StandardLibrary,
                );
                self.walk
                    .builder
                    .describe(node, transfers, losses)
                    .expect("a new node has no description");
                self.walk.refusals.insert((context, closure), node);
                node
            }
        };
        self.transfers.push(Transfer {
            callee: node,
            passage: point.passage,
            site: point.site.clone(),
            origin: point.origin.clone(),
        });
    }

    /// Runs the closure supplied as a value
    fn invoke(&mut self, closure: Ty<'tcx>, point: &Point) {
        let tcx = self.walk.tcx;
        let method = tcx
            .lang_items()
            .fn_once_trait()
            .and_then(|id| {
                tcx.associated_items(id)
                    .in_definition_order()
                    .find(|item| item.is_fn())
            })
            .expect("the library defines FnOnce::call_once");
        let args = tcx.mk_args(&[closure.into(), tcx.types.unit.into()]);
        let callee = self
            .walk
            .walker
            .resolve(self.visit.context, method.def_id, args);
        self.call(callee, &[closure], self.caller().checked(), point);
    }

    fn hands(&mut self, inputs: &[Ty<'tcx>]) -> bool {
        inputs.iter().any(|ty| self.asks_directly(*ty, View::Hands))
    }

    /// Asks about a type as it is written in this body
    fn asks(&mut self, ty: Ty<'tcx>, view: View) -> bool {
        match self.instantiate(ty) {
            Some(ty) => self.asks_directly(ty, view),
            // a type without a normal form could be anything
            None => true,
        }
    }

    fn asks_directly(&mut self, ty: Ty<'tcx>, view: View) -> bool {
        let env = self.walk.walker.env(self.visit.context);
        self.walk.types.ask(self.visit.context, env, ty, view)
    }

    /// A definite escape in this crate is only a gap elsewhere, where nobody read the code around it
    fn escape(&mut self, escape: Escape, operation: String, point: Point) {
        let id = self.visit.instance.def_id();
        let reason = if id.is_local() && matches!(self.visit.instance.def, InstanceKind::Item(_)) {
            LossReason::Escaped(escape)
        } else {
            LossReason::Unknown(UnknownReason::OpaqueDependency)
        };
        self.lose(reason, operation, point);
    }

    /// Nothing is lost for good while the thread unwinds
    fn lose(&mut self, reason: LossReason, operation: String, point: Point) {
        if point.passage != Passage::Cleanup {
            self.losses.push(Loss {
                reason,
                operation,
                site: point.site,
                origin: point.origin,
            });
        }
    }

    fn point(
        &mut self,
        body: &Body<'tcx>,
        span: Span,
        passage: Passage,
        operation: Operation<'tcx>,
        value: Option<Place<'tcx>>,
    ) -> Point {
        let origin = value
            .filter(|_| self.visit.instance.def_id().is_local())
            .and_then(|place| origin(body, place.local))
            .and_then(|span| self.walk.walker.location(span));

        Point {
            site: self.walk.walker.locate(span, operation),
            origin,
            passage,
        }
    }

    fn instantiate<T: TypeFoldable<TyCtxt<'tcx>>>(&self, value: T) -> Option<T> {
        instantiate(
            self.walk.tcx,
            self.walk.walker.env(self.visit.context),
            self.visit.instance,
            value,
        )
    }
}

/// Whether a normal return can still point into this allocation
fn storage_survives(body: &Body<'_>, local: Local, borrowed: Location) -> bool {
    let mut pending = vec![borrowed];
    let mut seen = HashSet::new();
    while let Some(location) = pending.pop() {
        let block = &body.basic_blocks[location.block];
        if block.is_cleanup || !seen.insert(location) {
            continue;
        }
        // a new StorageLive starts a different allocation, even in a loop
        if block.statements[location.statement_index..].iter().any(|s| {
            matches!(s.kind, StatementKind::StorageDead(id) | StatementKind::StorageLive(id) if id == local)
        }) {
            continue;
        }
        let end = block.terminator();
        if matches!(end.kind, TerminatorKind::Return) {
            return true;
        }
        pending.extend(end.successors().map(|block| Location {
            block,
            statement_index: 0,
        }));
    }
    false
}

/// Whether a body still has to be visited after its review was applied
enum Applied {
    Visit(Trust),
    Done,
}

/// Change of the type behind one pointer, such as `Local` to `dyn Trait` in `Arc<Local>`
struct Coercion<'tcx> {
    value: Ty<'tcx>,
    object: Ty<'tcx>,
    /// Whether the pointer is a reference, which never ends the value
    is_lent: bool,
}

impl<'tcx> Coercion<'tcx> {
    fn find(
        tcx: TyCtxt<'tcx>,
        env: ty::TypingEnv<'tcx>,
        from: Ty<'tcx>,
        to: Ty<'tcx>,
    ) -> Option<Self> {
        match (from.kind(), to.kind()) {
            (
                &(ty::Ref(_, value, _) | ty::RawPtr(value, _)),
                &(ty::Ref(_, object, _) | ty::RawPtr(object, _)),
            ) => {
                // only the last field of a structure can become an object
                let (value, object) = tcx.struct_lockstep_tails_for_codegen(value, object, env);

                Some(Self {
                    value,
                    object,
                    is_lent: from.is_ref(),
                })
            }
            (ty::Pat(from, _), ty::Pat(to, _)) => Self::find(tcx, env, *from, *to),
            (ty::Adt(outer, from), ty::Adt(other, to)) if outer == other => {
                // exactly one field changes its type, apart from markers
                outer.all_fields().find_map(|field| {
                    let field_of = |args| {
                        tcx.try_normalize_erasing_regions(env, field.ty(tcx, args))
                            .ok()
                    };
                    let (from, to) = (field_of(*from)?, field_of(*to)?);
                    let is_marker = from.ty_adt_def().is_some_and(|adt| adt.is_phantom_data());
                    if from == to || is_marker {
                        return None;
                    }
                    Self::find(tcx, env, from, to)
                })
            }
            _ => None,
        }
    }
}

/// Returns whether a generic body calls whatever its type argument supplies
fn is_chosen_by_caller<'tcx>(tcx: TyCtxt<'tcx>, callee: Ty<'tcx>) -> bool {
    match callee.kind() {
        ty::FnDef(id, args) => {
            tcx.trait_of_assoc(*id).is_some()
                && matches!(
                    args.skip_binder().type_at(0).kind(),
                    ty::Param(_) | ty::Alias(..)
                )
        }
        _ => true,
    }
}

/// Whether a type parameter decides what a callee receives, other than to look at it
fn depends_on_caller(ty: Ty<'_>) -> bool {
    ty.has_non_region_param()
        && !matches!(ty.kind(), ty::Ref(_, _, mutability) if mutability.is_not())
}

/// Returns whether a type mentions a definition of the checked crate
fn names_local(ty: Ty<'_>) -> bool {
    ty.walk().any(|arg| {
        arg.as_type().is_some_and(|ty| match ty.kind() {
            ty::Adt(adt, _) => adt.did().is_local(),
            ty::Closure(id, _) => id.is_local(),
            _ => false,
        })
    })
}

/// Constants in every position that the compiler knows, such as the callee of a call
#[derive(Default)]
struct ConstantOperands<'tcx>(Vec<ConstOperand<'tcx>>);

impl<'tcx> ConstantOperands<'tcx> {
    fn of_statement(statement: &Statement<'tcx>) -> Vec<ConstOperand<'tcx>> {
        let mut found = Self::default();
        found.visit_statement(statement, Location::START);
        found.0
    }

    fn of_terminator(terminator: &Terminator<'tcx>) -> Vec<ConstOperand<'tcx>> {
        let mut found = Self::default();
        found.visit_terminator(terminator, Location::START);
        found.0
    }
}

impl<'tcx> Visitor<'tcx> for ConstantOperands<'tcx> {
    fn visit_const_operand(&mut self, constant: &ConstOperand<'tcx>, _: Location) {
        self.0.push(*constant);
    }
}

/// A union shares storage across all its fields
enum RawTarget<'tcx> {
    Value(Ty<'tcx>),
    Union(Ty<'tcx>),
}

/// The outermost union between the last dereference and the destination shares the written bytes
fn raw_target<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &Body<'tcx>,
    place: Place<'tcx>,
) -> Option<RawTarget<'tcx>> {
    if !place.is_indirect() {
        return None;
    }
    let mut union = None;
    for (base, element) in place.iter_projections().rev() {
        if element == ProjectionElem::Deref {
            if !through_raw_pointer(body, base.local) {
                return None;
            }
            return Some(match union {
                Some(ty) => RawTarget::Union(ty),
                None => RawTarget::Value(place.ty(&body.local_decls, tcx).ty),
            });
        }
        if matches!(element, ProjectionElem::Field(..)) {
            let parent = base.ty(&body.local_decls, tcx).ty;
            if parent.ty_adt_def().is_some_and(|adt| adt.is_union()) {
                union = Some(parent);
            }
        }
    }
    None
}

/// Each box adds a compiler pointer and can split one place across two temporaries
fn through_raw_pointer(body: &Body<'_>, pointer: Local) -> bool {
    if !body.local_decls[pointer].ty.is_raw_ptr() {
        return false;
    }
    let mut pending = vec![pointer];
    let mut seen = HashSet::new();
    // after dereference separation only the first projection can be a dereference
    while let Some(pointer) = pending.pop() {
        if !seen.insert(pointer) {
            continue;
        }
        let mut sources = assignments(body, pointer).peekable();
        if (1..=body.arg_count).contains(&pointer.as_usize()) || sources.peek().is_none() {
            return true;
        }
        for source in sources {
            let Rvalue::Cast(CastKind::BoxDerefTransmute, Operand::Copy(field), _) = source else {
                return true;
            };
            if field.is_indirect() {
                if body.local_decls[field.local].ty.is_raw_ptr() {
                    pending.push(field.local);
                }
                continue;
            }
            for value in assignments(body, field.local) {
                if let Rvalue::CopyForDeref(place)
                | Rvalue::Use(Operand::Copy(place), WithRetag::No) = value
                    && place.is_indirect()
                    && body.local_decls[place.local].ty.is_raw_ptr()
                {
                    pending.push(place.local);
                }
            }
        }
    }
    false
}

/// Optimization can duplicate the block that assigns a compiler temporary
fn assignments<'a, 'tcx>(
    body: &'a Body<'tcx>,
    local: Local,
) -> impl Iterator<Item = &'a Rvalue<'tcx>> {
    body.basic_blocks
        .iter()
        .flat_map(|data| &data.statements)
        .filter_map(move |statement| match &statement.kind {
            StatementKind::Assign(assignment) if assignment.0.as_local() == Some(local) => {
                Some(&assignment.1)
            }
            _ => None,
        })
}

/// Finds where a value entered a function, following moves from local to local
fn origin(body: &Body<'_>, value: Local) -> Option<Span> {
    let mut local = value;
    // a loop can move a value in a circle
    for _ in 0..16 {
        if local.as_usize() <= body.arg_count {
            return (local.as_usize() != 0).then(|| body.local_decls[local].source_info.span);
        }
        let mut sources = body.basic_blocks.iter().flat_map(|data| {
            let stored = data.statements.iter().filter_map(|statement| {
                let StatementKind::Assign(assignment) = &statement.kind else {
                    return None;
                };
                let moved = match &assignment.1 {
                    Rvalue::Use(Operand::Move(place), ..) => Some(place.local),
                    _ => None,
                };
                (assignment.0.as_local() == Some(local))
                    .then_some((statement.source_info.span, moved))
            });
            let returned = match &data.terminator().kind {
                TerminatorKind::Call { destination, .. }
                    if destination.as_local() == Some(local) =>
                {
                    Some((data.terminator().source_info.span, None))
                }
                _ => None,
            };
            stored.chain(returned)
        });
        match (sources.next(), sources.next()) {
            (Some((_, Some(moved))), None) => local = moved,
            (Some((span, None)), None) => return Some(span),
            // several stores have no single origin
            _ => return None,
        }
    }

    None
}
