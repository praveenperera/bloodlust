//! Visits the statements and terminators of one instantiated body
//!
//! Every statement, value and terminator kind is matched by name. A kind that a later compiler
//! adds therefore breaks this build instead of passing unseen

#[path = "visit/constant_returns.rs"]
mod constant_returns;
#[path = "constants.rs"]
mod constants;

#[path = "visit/initializers.rs"]
mod initializers;
#[path = "visit/shapes.rs"]
mod shapes;
#[path = "visit/stored.rs"]
mod stored;
#[path = "visit/tables.rs"]
mod tables;
#[path = "visit/variation.rs"]
pub(super) mod variation;

use std::collections::{HashMap, HashSet, VecDeque};

use bloodlust_checker::{
    graph::{Edge, EdgeKind, EdgePath, Fact, NodeBody, Observation, Site, Unknown, UnknownReason},
    report::{Assumption, CallerOperation},
};
use rustc_abi::FieldIdx;
use rustc_hir::def::DefKind;
use rustc_middle::{
    mir::{
        BasicBlock, Body, BorrowKind, CastKind, ConstOperand, ConstValue, Local, Location, Operand,
        Place, ProjectionElem, Rvalue, SourceInfo, SourceScope, StatementKind, Terminator,
        TerminatorKind,
        interpret::{GlobalAlloc, alloc_range},
        visit::{MutatingUseContext, PlaceContext, Visitor},
    },
    ty::{
        self, EarlyBinder, Instance, Ty, TyCtxt, TypeFoldable, TypeVisitableExt, TypingEnv,
        adjustment::PointerCoercion,
    },
};
use rustc_span::{Span, Spanned};

use self::constants::Constants;
pub(super) use self::constants::{StoredCode, may_store_code};
use super::{
    assembly::Assembly,
    caller::Context,
    rules::{Coverage, RuleMatch, UNKNOWN_DIMENSION},
    walk::{
        Binding, Callee, CapReached, Inputs, Links, Operation, Walker, facts, label, printed,
        printed_path,
    },
};

enum Transfer {
    Once,
    Alternatives,
    LocalKey,
    RehashBuckets,
}

/// Visit of one instantiated body
pub struct BodyVisit<'a, 'tcx> {
    walker: &'a mut Walker<'tcx>,
    context: Context,
    instance: Instance<'tcx>,
    /// Available only at direct calls with a proven argument
    pub inputs: Inputs<'tcx>,
    observations: Vec<Observation>,
    edges: Vec<Edge>,
    /// Scopes that were already reconstructed, and whether a complete rule accounts for each
    scopes: HashMap<SourceScope, Option<RuleMatch>>,
    /// Scopes whose code is still visited must also have a copy review
    partial: Vec<RuleMatch>,
    /// Rules reached without a body or a dedicated graph node
    substitutions: Vec<RuleMatch>,
    formatting: Formatting,
    /// Scope of the current statement, and the inlined calls around it from the inside out
    scope: Option<SourceScope>,
    frames: Vec<Instance<'tcx>>,
    /// A caller-selected operation can use its arguments any number of times
    through_caller: bool,
}

/// A generic formatting callback can be accounted for without adding a graph edge
#[derive(PartialEq, Eq)]
enum Formatting {
    Ordinary,
    NeedsCallback,
    FoundCallback,
}

impl<'a, 'tcx> BodyVisit<'a, 'tcx> {
    /// Starts a visit of the body of `instance`
    pub fn new(
        walker: &'a mut Walker<'tcx>,
        context: Context,
        instance: Instance<'tcx>,
        inputs: Inputs<'tcx>,
    ) -> Self {
        Self {
            walker,
            context,
            instance,
            inputs,
            observations: Vec::new(),
            edges: Vec::new(),
            scopes: HashMap::new(),
            substitutions: vec![],
            partial: vec![],
            formatting: Formatting::Ordinary,
            scope: None,
            frames: Vec::new(),
            through_caller: false,
        }
    }

    /// Includes the function stored by a formatting argument as a call
    pub fn expect_callback(&mut self) {
        self.formatting = Formatting::NeedsCallback;
    }

    /// Describes the node after a complete visit
    pub fn finish(self) -> NodeBody {
        // reviewed callbacks and compiler shims can have edges without MIR blocks
        if self.through_caller {
            let id = self.walker.node(self.context, self.instance, self.inputs);
            self.walker.input.caller_stub(id);
        }
        NodeBody::Analyzed {
            observations: self.observations,
            edges: self.edges,
        }
    }

    /// Returns what was seen before the visit had to stop
    pub fn into_known(self) -> Vec<Observation> {
        self.observations
    }

    /// Visits every block that is reachable without judging any condition
    pub fn run(&mut self, body: &Body<'tcx>) -> Result<(), CapReached> {
        let mut recording = super::extract::Recording::new(
            self.walker.node(self.context, self.instance, self.inputs),
            body.basic_blocks.len(),
        );
        let mut seen = HashSet::from([BasicBlock::from_u32(0)]);
        let mut pending = VecDeque::from([BasicBlock::from_u32(0)]);
        if self.walker.rules.is_table(self.instance) {
            self.expose_table(self.instance, None);
        }
        let mut constants = Constants::default();
        while let Some(block) = pending.pop_front() {
            let start = self.observations.len();
            let mut indirect = false;
            let data = &body.basic_blocks[block];
            let path = if data.is_cleanup {
                EdgePath::Cleanup
            } else {
                EdgePath::Normal
            };
            for (statement_index, statement) in data.statements.iter().enumerate() {
                let before = self.edges.len();
                if let Some(rule) = self.is_reviewed(body, statement.source_info.scope) {
                    recording.inline(block, &rule);
                    indirect |= self.edges.len() != before;
                } else {
                    let location = Location {
                        block,
                        statement_index,
                    };
                    self.enter(body, statement.source_info.scope);
                    self.statement_sources(body, statement, location);
                    if self.context != Context::Concrete {
                        constants.visit_statement(statement, location);
                        constants.link(self, path)?;
                    }
                    self.statement(body, &statement.kind, statement.source_info, path)?;
                }
            }
            let terminator = data.terminator();
            let before = self.edges.len();
            let review = self.is_reviewed(body, terminator.source_info.scope);
            indirect |= self.edges.len() != before;
            let location = Location {
                block,
                statement_index: data.statements.len(),
            };
            if review.is_none() {
                self.enter(body, terminator.source_info.scope);
                self.terminator_sources(body, terminator, location);
            }
            // a pointer stored in an operand is a possible service edge, not a call here
            if review.is_none() && self.context != Context::Concrete {
                constants.visit_terminator(terminator, location);
                constants.link(self, path)?;
            }
            let calls = self.edges.len();
            let transfer = if let Some(rule) = review {
                recording.inline(block, &rule);
                Transfer::Once
            } else {
                self.terminator(body, terminator, path)?
            };
            for rule in self.partial.drain(..) {
                recording.partial(block, &rule);
            }
            for rule in self.substitutions.drain(..) {
                recording.inline(block, &rule);
            }
            let calls_at_site = if std::mem::take(&mut self.through_caller) {
                recording.caller(block);
                &[][..]
            } else {
                &self.edges[calls..]
            };
            let (initializer, targets) = match (&transfer, calls_at_site) {
                (Transfer::Alternatives, [first, ..]) => (None, std::slice::from_ref(first)),
                (Transfer::LocalKey, [init, key]) => (Some(init), std::slice::from_ref(key)),
                _ => (None, calls_at_site),
            };
            recording.record(
                block,
                terminator,
                self.walker.location(terminator.source_info.span),
                &self.observations[start..],
                indirect || self.formatting != Formatting::Ordinary,
                targets,
            );
            if let Some(init) = initializer {
                recording.local_key(block, init.callee);
            }
            if let Transfer::Alternatives = transfer
                && calls_at_site.len() > 1
            {
                recording.alternatives(block, calls_at_site);
            }
            if let Transfer::RehashBuckets = transfer {
                recording.rehash_cleanup(block);
            }
            for successor in terminator.successors() {
                if seen.insert(successor) {
                    pending.push_back(successor);
                }
            }
        }

        // without the cast the stored function would vanish from the graph
        if self.formatting == Formatting::NeedsCallback {
            self.unknown(
                UnknownReason::FunctionPointer,
                "stored formatting function".to_owned(),
                None,
            );
        }

        recording.finish(self.walker, body, self.instance, self.context);
        Ok(())
    }

    /// Recovers rules of calls that were inlined before the standard library was shipped
    ///
    /// Returns whether one of them accounts for everything in the scope. Its code is then skipped,
    /// just like the body behind an ordinary call of the same operation
    fn is_reviewed(&mut self, body: &Body<'tcx>, scope: SourceScope) -> Option<RuleMatch> {
        if let Some(is_reviewed) = self.scopes.get(&scope) {
            return is_reviewed.clone();
        }
        let data = &body.source_scopes[scope];
        let parent = data.inlined_parent_scope.or(data.parent_scope);
        let is_reviewed = parent
            .and_then(|parent| self.is_reviewed(body, parent))
            .or_else(|| {
                let (callee, span) = data.inlined?;
                // the calling code decides what the inlined call may show
                if let Some(parent) = parent {
                    self.enter(body, parent);
                }
                self.inlined_call(callee, span)
            });
        self.scopes.insert(scope, is_reviewed.clone());

        is_reviewed
    }

    /// Records the rule of an inlined call, and returns whether it is complete
    fn inlined_call(&mut self, callee: Instance<'tcx>, span: Span) -> Option<RuleMatch> {
        let site = self.walker.locate(span, Operation::Inlined(callee));
        let Some(callee) = self.instantiate(callee) else {
            let operation = label(callee);
            self.unknown(UnknownReason::InlinedCallLoss, operation, site);
            return None;
        };
        self.boundary(callee, site.clone());
        if self.walker.rules.is_table(callee) {
            self.expose_table(callee, site.clone());
        }
        let rule = self.walker.rules.find(callee)?;
        self.walker.assumptions.extend(rule.assumptions);
        self.observations.extend(facts(&rule, site.clone()));
        match rule.coverage {
            Coverage::Complete => return Some(rule),
            Coverage::Invoke(_) => {
                if self
                    .connect(
                        callee,
                        Inputs::default(),
                        EdgeKind::Call,
                        EdgePath::Normal,
                        site.clone(),
                    )
                    .is_err()
                {
                    self.unknown(UnknownReason::ExpansionCap, rule.operation.clone(), site);
                }
                return Some(rule);
            }
            Coverage::LazyFunction => {
                self.unknown(UnknownReason::FunctionPointer, rule.operation, site)
            }
            Coverage::Partial | Coverage::PartialAddress => self.partial.push(rule),
            Coverage::PartialThreadLocal => {
                if self.inside_key() {
                    self.partial.push(rule);
                    return None;
                }
                self.unknown(UnknownReason::TlsInit, rule.operation, site);
            }
            Coverage::ExceptArguments | Coverage::FormatArgument => {
                self.unknown(UnknownReason::InlinedCallLoss, rule.operation, site);
            }
            Coverage::Missing(reason) => self.unknown(reason, rule.operation, site),
        }

        None
    }

    fn statement(
        &mut self,
        body: &Body<'tcx>,
        kind: &StatementKind<'tcx>,
        info: SourceInfo,
        path: EdgePath,
    ) -> Result<(), CapReached> {
        match kind {
            // an erased argument used only by reviewed panic machinery cannot
            // hand its vtable to an implementation selected by the caller
            StatementKind::Assign(assignment)
                if self.context != Context::Concrete
                    && matches!(assignment.1, Rvalue::Cast(CastKind::PointerCoercion(PointerCoercion::Unsize, _), _, target) if matches!(target.kind(), ty::Ref(_, obj, _) if obj.is_trait()))
                    && self.only_panic_argument(body, assignment.0) =>
            {
                Ok(())
            }
            StatementKind::Assign(assignment) => self.rvalue(body, &assignment.1, info, path),
            // markers for the borrow checker, storage, coverage and memory that is already owned
            StatementKind::FakeRead(_)
            | StatementKind::SetDiscriminant { .. }
            | StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_)
            | StatementKind::PlaceMention(_)
            | StatementKind::AscribeUserType(..)
            | StatementKind::Coverage(_)
            | StatementKind::Intrinsic(_)
            | StatementKind::ConstEvalCounter
            | StatementKind::Nop
            | StatementKind::BackwardIncompatibleDropHint { .. } => Ok(()),
        }
    }

    fn only_panic_argument(&self, body: &Body<'tcx>, place: Place<'tcx>) -> bool {
        let Some(local) = place.as_local() else {
            return false;
        };
        if local.as_usize() <= body.arg_count {
            return false;
        }
        let mut uses = Uses {
            local,
            sites: vec![],
        };
        uses.visit_body(body);
        let [a, b] = uses.sites.as_slice() else {
            return false;
        };
        let read = if a.0.is_place_assignment() { b } else { a };
        let block = &body.basic_blocks[read.1.block];
        if block.statements.len() != read.1.statement_index {
            return false;
        }
        let TerminatorKind::Call {
            func,
            args,
            target: None,
            ..
        } = &block.terminator().kind
        else {
            return false;
        };
        let Callee::Known(target) = self.callee(body, func) else {
            return false;
        };
        args.iter().any(|arg| arg.node.place() == Some(place))
            && self.walker.rules.find(target).is_some_and(|r| {
                r.assumptions.contains(&Assumption::PanicMachinery)
                    && r.coverage == Coverage::Complete
            })
    }

    fn rvalue(
        &mut self,
        body: &Body<'tcx>,
        value: &Rvalue<'tcx>,
        info: SourceInfo,
        path: EdgePath,
    ) -> Result<(), CapReached> {
        match value {
            Rvalue::ThreadLocalRef(def_id) => {
                let site = self
                    .walker
                    .locate(info.span, Operation::ThreadLocal(*def_id));
                if self.context != Context::Concrete {
                    let id = self.walker.tcx.reserve_and_set_static_alloc(*def_id);
                    self.link_all(self.walker.allocation(self.context, id), path, site.clone())?;
                }
                if self.walker.rules.native_tls(*def_id) {
                    return Ok(());
                }
                let operation = format!("thread local {}", printed_path(self.walker.tcx, *def_id));
                self.unknown(UnknownReason::TlsInit, operation, site);
                Ok(())
            }
            Rvalue::Cast(
                CastKind::PointerCoercion(
                    PointerCoercion::ReifyFnPointer(_) | PointerCoercion::ClosureFnPointer(_),
                    _,
                ),
                operand,
                target,
            ) if self.formatting != Formatting::Ordinary || self.context != Context::Concrete => {
                if self.formatting != Formatting::Ordinary {
                    self.formatting = Formatting::FoundCallback;
                }
                let ty = operand.ty(&body.local_decls, self.walker.tcx);
                let callee = match self.instantiate(ty) {
                    Some(ty) => self.walker.reified(self.context, ty),
                    None => Callee::Unresolved(
                        UnknownReason::HandedOver,
                        format!("function pointer to {ty}"),
                    ),
                };
                let site = self.walker.locate(info.span, Operation::Call(ty));
                if self.context != Context::Concrete {
                    let result = self
                        .instantiate(*target)
                        .map(|ptr| ptr.fn_sig(self.walker.tcx));
                    self.link_all(
                        self.walker.callback_result(self.context, result, None),
                        path,
                        site.clone(),
                    )?;
                }
                self.link(callee, EdgeKind::Call, path, site)
            }
            Rvalue::Cast(
                CastKind::PointerCoercion(PointerCoercion::Unsize, _),
                operand,
                target,
            ) if self.context != Context::Concrete => {
                let source = operand.ty(&body.local_decls, self.walker.tcx);
                let site = self.walker.locate(info.span, Operation::Call(source));
                match self.instantiate((source, *target)) {
                    Some((from, to)) => {
                        for (kind, callee) in self.walker.object(self.context, from, to) {
                            self.link(callee, kind, path, site.clone())?;
                        }
                    }
                    None => self.unknown(
                        UnknownReason::HandedOver,
                        format!("coercion from {source} to {target}"),
                        site,
                    ),
                }
                Ok(())
            }
            // concrete roots judge callbacks at calls. Other casts preserve a source or change data
            Rvalue::Cast(
                CastKind::PointerExposeProvenance
                | CastKind::PointerWithExposedProvenance
                | CastKind::PointerCoercion(
                    PointerCoercion::ReifyFnPointer(_)
                    | PointerCoercion::ClosureFnPointer(_)
                    | PointerCoercion::Unsize
                    | PointerCoercion::UnsafeFnPointer
                    | PointerCoercion::MutToConstPointer
                    | PointerCoercion::ArrayToPointer,
                    _,
                )
                | CastKind::IntToInt
                | CastKind::FloatToInt
                | CastKind::FloatToFloat
                | CastKind::IntToFloat
                | CastKind::PtrToPtr
                | CastKind::FnPtrToPtr
                | CastKind::Transmute
                | CastKind::BoxDerefTransmute
                | CastKind::Subtype,
                ..,
            ) => Ok(()),
            // these build or move data. The operand visitor checks their constant inputs
            Rvalue::Use(..)
            | Rvalue::Repeat(..)
            | Rvalue::Aggregate(..)
            | Rvalue::Ref(..)
            | Rvalue::RawPtr(..)
            | Rvalue::BinaryOp(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Discriminant(_)
            | Rvalue::CopyForDeref(_)
            | Rvalue::WrapUnsafeBinder(..)
            | Rvalue::Reborrow(..) => Ok(()),
        }
    }

    fn terminator(
        &mut self,
        body: &Body<'tcx>,
        terminator: &Terminator<'tcx>,
        path: EdgePath,
    ) -> Result<Transfer, CapReached> {
        let span = terminator.source_info.span;
        match &terminator.kind {
            TerminatorKind::Call { func, args, .. } => {
                return self.call(body, func, args, EdgeKind::Call, path, span);
            }
            TerminatorKind::TailCall { func, args, .. } => {
                return self.call(body, func, args, EdgeKind::TailCall, path, span);
            }
            TerminatorKind::Drop { place, drop, .. } => {
                let ty = place.ty(&body.local_decls, self.walker.tcx).ty;
                let site = self.walker.locate(span, Operation::Drop(ty));
                if drop.is_some() {
                    self.unknown(UnknownReason::Coroutine, "async drop".to_owned(), site);
                    return Ok(Transfer::Once);
                }
                let callee = match self.instantiate(ty) {
                    Some(ty) => {
                        if let Some(element) = self.rehash_element(ty) {
                            self.link(
                                self.walker.resolve_glue(self.context, element),
                                EdgeKind::Drop,
                                path,
                                site,
                            )?;
                            return Ok(Transfer::RehashBuckets);
                        }
                        self.walker.resolve_glue(self.context, ty)
                    }
                    None => Callee::Unresolved(
                        UnknownReason::MissingDropGlue,
                        format!("drop of {}", printed(ty)),
                    ),
                };
                self.link(callee, EdgeKind::Drop, path, site)
            }
            TerminatorKind::Yield { .. } | TerminatorKind::CoroutineDrop => {
                let site = self.walker.locate(span, Operation::Suspension);
                self.unknown(
                    UnknownReason::Coroutine,
                    "suspension point".to_owned(),
                    site,
                );
                Ok(())
            }
            TerminatorKind::InlineAsm { options, .. } => {
                let assembly = Assembly::read(*options);
                match assembly {
                    Assembly::Registers | Assembly::Pure => {
                        self.walker.assumptions.insert(Assumption::PureAssembly);
                    }
                    Assembly::Opaque => {}
                }
                let site = self.walker.locate(span, Operation::Assembly);
                for &dimension in assembly.hidden() {
                    self.observations.push(Observation {
                        fact: Fact::Unknown(Unknown {
                            reason: UnknownReason::InlineAssembly,
                            dimension,
                        }),
                        rule: None,
                        operation: "inline assembly".to_owned(),
                        site: site.clone(),
                    });
                }
                Ok(())
            }
            TerminatorKind::Assert { .. } | TerminatorKind::UnwindTerminate(_) => {
                self.walker.assumptions.insert(Assumption::PanicMachinery);
                Ok(())
            }
            // plain control flow, whose targets are visited like any other block
            TerminatorKind::Goto { .. }
            | TerminatorKind::SwitchInt { .. }
            | TerminatorKind::UnwindResume
            | TerminatorKind::Return
            | TerminatorKind::Unreachable
            | TerminatorKind::FalseEdge { .. }
            | TerminatorKind::FalseUnwind { .. } => Ok(()),
        }?;
        Ok(Transfer::Once)
    }

    fn call(
        &mut self,
        body: &Body<'tcx>,
        func: &Operand<'tcx>,
        args: &[Spanned<Operand<'tcx>>],
        kind: EdgeKind,
        path: EdgePath,
        span: Span,
    ) -> Result<Transfer, CapReached> {
        let ty = func.ty(&body.local_decls, self.walker.tcx);
        let site = self.walker.locate(span, Operation::Call(ty));
        let mut callee = self.callee(body, func);
        if let Callee::Known(instance) = callee
            && matches!(ty.kind(), ty::FnDef(..))
            && let Some(inputs) = self.inputs_for(body, instance, args)
            && (self.walker.rules.find(instance).is_none()
                || self.walker.rules.is_table_error(instance.def_id()))
        {
            self.connect(instance, inputs, kind, path, site)?;
            return Ok(Transfer::Once);
        }
        if let Callee::Virtual {
            slot,
            method,
            args: virtual_args,
            ..
        } = callee
            && let Some(receiver) = args.first()
            && let Some((object, table)) = self.vtable(body, &receiver.node)
        {
            let tcx = self.walker.tcx;
            if table.has_non_region_param() {
                // rustc builds vtable slots only after monomorphization. The coercion
                // still identifies Self, including for the selected supertrait method
                if virtual_args.type_at(0) == object {
                    let args = tcx.mk_args_from_iter(
                        std::iter::once(table.self_ty().into()).chain(virtual_args.iter().skip(1)),
                    );
                    callee = self.walker.vtable_method(self.context, method, args);
                }
            } else if let Some(ty::VtblEntry::Method(target)) = tcx.vtable_entries(table).get(slot)
            {
                callee = Callee::Known(*target);
            }
        }
        if let Callee::Known(instance) = callee
            && let Some(rule) = self.walker.rules.find(instance)
        {
            match rule.coverage {
                Coverage::LazyFunction => {
                    if let Some(init) = args
                        .first()
                        .and_then(|arg| self.initializer(body, &arg.node, "data"))
                    {
                        self.walker.assumptions.extend(rule.assumptions);
                        self.observations.extend(facts(&rule, site.clone()));
                        self.substitutions.push(rule);
                        self.link(Callee::Known(init), kind, path, site)?;
                        return Ok(Transfer::Once);
                    }
                }
                Coverage::PartialThreadLocal => {
                    if !self.inside_key() {
                        if let Some(init) = args
                            .first()
                            .and_then(|arg| self.initializer(body, &arg.node, "inner"))
                        {
                            if let Some(registration) =
                                self.walker.rules.supplied_local(instance, init)
                            {
                                self.observations.extend(facts(&registration, site.clone()));
                                self.substitutions.push(registration);
                            } else {
                                self.link(Callee::Known(init), kind, path, site.clone())?;
                            }
                        } else {
                            self.unknown(UnknownReason::TlsInit, rule.operation, site.clone());
                        }
                    }
                    self.connect(instance, Inputs::default(), kind, path, site)?;
                    return Ok(Transfer::LocalKey);
                }
                Coverage::ExceptArguments
                    if !args
                        .last()
                        .is_some_and(|arg| self.has_visible_arguments(body, &arg.node)) =>
                {
                    self.unknown(
                        UnknownReason::FunctionPointer,
                        format!("formatting callbacks of {}", rule.operation),
                        site.clone(),
                    );
                }
                _ => {}
            }
        }
        // the only direct pointer call in LocalKey is (self.inner)(...). The user's F
        // goes through its FnOnce implementation, including when F itself is a pointer
        if matches!(
            callee,
            Callee::Unresolved(UnknownReason::FunctionPointer, ..)
        ) && self.inside_key()
        {
            return Ok(Transfer::Once);
        }
        let transfer = if matches!(callee, Callee::Alternatives(_)) {
            Transfer::Alternatives
        } else {
            Transfer::Once
        };
        self.link(callee, kind, path, site)?;
        Ok(transfer)
    }

    /// Returns whether a `fmt::Arguments` was built in this body
    ///
    /// Then every formatting function it holds was stored by a visited `Argument::new_*` call. One
    /// that came from elsewhere can hold any function
    fn has_visible_arguments(&self, body: &Body<'tcx>, operand: &Operand<'tcx>) -> bool {
        let Some(Definition::Call(func)) = trace(body, operand) else {
            return false;
        };

        match func.ty(&body.local_decls, self.walker.tcx).kind() {
            ty::FnDef(def_id, _) => self.walker.rules.builds_arguments(*def_id),
            _ => false,
        }
    }

    fn callee(&self, body: &Body<'tcx>, func: &Operand<'tcx>) -> Callee<'tcx> {
        let ty = func.ty(&body.local_decls, self.walker.tcx);
        match self.instantiate(ty) {
            Some(ty) if ty.is_fn_ptr() => match self.constant_function(body, func, ty) {
                Some(instance) => Callee::Known(instance),
                None if let Some(Definition::Constant(c)) = trace(body, func)
                    && let Some(value) = self.instantiate(c.const_)
                    && let Some(targets) = self.walker.constant_returns(self.context, value)
                    && !targets.is_empty()
                    && targets.iter().all(|target| {
                        stored::compatible(
                            self.walker.tcx,
                            self.walker.env(self.context),
                            *target,
                            ty,
                        )
                    }) =>
                {
                    Callee::pointers(targets)
                }
                None => self.walker.resolve_type(self.context, ty),
            },
            Some(ty) => self.walker.resolve_type(self.context, ty),
            None => Callee::Unresolved(UnknownReason::UnresolvedGeneric, printed(ty)),
        }
    }

    /// Ordinary function arguments map to MIR locals in order. Shims can change the ABI
    fn inputs_for(
        &self,
        body: &Body<'tcx>,
        instance: Instance<'tcx>,
        args: &[Spanned<Operand<'tcx>>],
    ) -> Option<Inputs<'tcx>> {
        let ty::InstanceKind::Item(id) = instance.def else {
            return None;
        };
        let tcx = self.walker.tcx;
        if !matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn) {
            return None;
        }
        let object = args.iter().enumerate().find_map(|(index, arg)| {
            // a generic helper has a trait object here only after its type arguments are applied
            let (object, table) = self.vtable(body, &arg.node)?;
            Some(Binding {
                parameter: Local::from_usize(index + 1),
                object,
                table,
            })
        });
        let failure = self.table_failure(body, id, args);
        (object.is_some() || failure.is_some()).then_some(Inputs {
            object,
            failure,
            ..Inputs::default()
        })
    }

    /// The unsizing cast creates the table. Read the same slot that code generation uses,
    /// including methods of supertraits and compiler shims
    fn vtable(
        &self,
        body: &Body<'tcx>,
        receiver: &Operand<'tcx>,
    ) -> Option<(Ty<'tcx>, ty::TraitRef<'tcx>)> {
        let tcx = self.walker.tcx;
        let ty::Ref(_, object, _) = *self
            .instantiate(receiver.ty(&body.local_decls, tcx))?
            .kind()
        else {
            return None;
        };
        let ty::Dynamic(predicates, _) = *object.kind() else {
            return None;
        };
        let (source, target) = match trace(body, receiver)? {
            Definition::Parameter(local) => {
                let binding = self.inputs.object?;
                return (local == binding.parameter && object == binding.object)
                    .then_some((object, binding.table));
            }
            Definition::Unsize(source, target) => (source, target),
            _ => return None,
        };
        let ty::Ref(_, erased, _) = *self.instantiate(target)?.kind() else {
            return None;
        };
        let ty::Ref(_, concrete, _) = *self.instantiate(source.ty(&body.local_decls, tcx))?.kind()
        else {
            return None;
        };
        // an upcast starts with a trait object and may change the table
        if erased != object || !concrete.is_sized(tcx, self.walker.env(self.context)) {
            return None;
        }
        let principal = predicates.principal()?.with_self_ty(tcx, concrete);
        Some((object, tcx.instantiate_bound_regions_with_erased(principal)))
    }

    /// Returns the function behind a pointer that is a constant of this instance
    ///
    /// The compiler evaluates the constant exactly like it does for the finished program
    fn constant_function(
        &self,
        body: &Body<'tcx>,
        pointer: &Operand<'tcx>,
        ty: Ty<'tcx>,
    ) -> Option<Instance<'tcx>> {
        let tcx = self.walker.tcx;
        let env = self.walker.env(self.context);
        let value = match trace(body, pointer)? {
            Definition::Constant(c) => self.instantiate(c.const_)?.try_eval_scalar(tcx, env)?,
            Definition::Field(local, index) => {
                // require a single store of the whole constant and no writes to its fields
                let Definition::Constant(c) = definition(body, local)? else {
                    return None;
                };
                let constant = self.instantiate(c.const_)?;
                let ty = constant.ty();
                if ty != self.instantiate(body.local_decls[local].ty)?
                    || !(matches!(ty.kind(), ty::Tuple(_))
                        || ty.ty_adt_def().is_some_and(|adt| adt.is_struct()))
                {
                    return None;
                }
                let layout = tcx.layout_of(env.as_query_input(ty)).ok()?;
                let field = layout.fields.offset(index.as_usize());
                let size = tcx.data_layout.pointer_size();
                match constant.eval(tcx, env, c.span).ok()? {
                    ConstValue::Scalar(value) if field.bytes() == 0 && size == layout.size => value,
                    ConstValue::Indirect { alloc_id, offset } => tcx
                        .global_alloc(alloc_id)
                        .unwrap_memory()
                        .inner()
                        .read_scalar(&tcx, alloc_range(offset + field, size), true)
                        .ok()?,
                    // only a scalar pointer or an in-memory field can hold the target
                    ConstValue::ZeroSized | ConstValue::Slice { .. } | ConstValue::Scalar(_) => {
                        return None;
                    }
                }
            }
            Definition::Copy(_)
            | Definition::Parameter(_)
            | Definition::Call(_)
            | Definition::Unsize(..) => return None,
        };
        let (provenance, offset) = value.to_pointer(&tcx).into_raw_parts();
        match tcx.global_alloc(provenance?.alloc_id()) {
            GlobalAlloc::Function { instance }
                if offset.bytes() == 0 && stored::compatible(tcx, env, instance, ty) =>
            {
                Some(instance)
            }
            // only the start of a function proves a direct call target
            GlobalAlloc::Function { .. }
            | GlobalAlloc::Static(_)
            | GlobalAlloc::Memory(_)
            | GlobalAlloc::VTable(..)
            | GlobalAlloc::TypeId { .. } => None,
        }
    }

    /// Attributes all work exposed by a value to its original site
    fn link_all(
        &mut self,
        links: Links<'tcx>,
        path: EdgePath,
        site: Option<Site>,
    ) -> Result<(), CapReached> {
        for (kind, callee) in links {
            self.link(callee, kind, path, site.clone())?;
        }
        Ok(())
    }

    /// Records a resolved call as an edge and an unresolved one as an unknown
    pub fn link(
        &mut self,
        callee: Callee<'tcx>,
        kind: EdgeKind,
        path: EdgePath,
        site: Option<Site>,
    ) -> Result<(), CapReached> {
        let instance = match callee {
            Callee::Alternatives(targets) => {
                for target in targets {
                    let context = self.walker.branch(self.context, target.assumptions);
                    self.boundary(target.instance, site.clone());
                    let inputs = Inputs {
                        caller_location: self.forwards_location(target.instance),
                        ..Inputs::default()
                    };
                    let callee = self.walker.connect(context, target.instance, inputs)?;
                    self.edges.push(Edge {
                        callee,
                        kind,
                        path,
                        site: site.clone(),
                    });
                }
                return Ok(());
            }
            Callee::Known(instance) => instance,
            Callee::Nothing => return Ok(()),
            Callee::CallerMethod {
                root,
                operation,
                method,
                args,
            } => {
                self.through_caller = true;
                self.walker.record(root, CallerOperation::Call(operation));
                for (kind, callee) in self.walker.handed(self.context, method, args) {
                    self.link(callee, kind, path, site.clone())?;
                }
                return Ok(());
            }
            Callee::CallerDrop(root, ty) => {
                self.through_caller = true;
                self.walker.record(root, CallerOperation::Drop(ty));
                return Ok(());
            }
            Callee::Virtual { operation, .. } => {
                self.unknown(UnknownReason::DynamicDispatch, operation, site);
                return Ok(());
            }
            Callee::Unresolved(reason, operation) => {
                self.unknown(reason, operation, site);
                return Ok(());
            }
        };

        // the call site is what a user can change, so a partial rule is recorded here
        if let Some(rule) = self.walker.rules.find(instance) {
            match rule.coverage {
                Coverage::Invoke(_) | Coverage::Partial | Coverage::PartialAddress => {
                    self.observations.extend(facts(&rule, site.clone()))
                }
                Coverage::PartialThreadLocal => {
                    self.unknown(UnknownReason::TlsInit, rule.operation, site.clone());
                }
                Coverage::Complete
                | Coverage::ExceptArguments
                | Coverage::LazyFunction
                | Coverage::FormatArgument
                | Coverage::Missing(_) => {}
            }
        }

        self.connect(instance, Inputs::default(), kind, path, site)
    }

    fn connect(
        &mut self,
        instance: Instance<'tcx>,
        inputs: Inputs<'tcx>,
        kind: EdgeKind,
        path: EdgePath,
        site: Option<Site>,
    ) -> Result<(), CapReached> {
        self.boundary(instance, site.clone());
        let inputs = Inputs {
            caller_location: self.forwards_location(instance),
            accounted: self.accounted(instance),
            ..inputs
        };
        let callee = self.walker.connect(self.context, instance, inputs)?;
        self.edges.push(Edge {
            callee,
            kind,
            path,
            site,
        });

        Ok(())
    }

    fn unknown(&mut self, reason: UnknownReason, operation: String, site: Option<Site>) {
        self.observations.push(Observation {
            fact: Fact::Unknown(Unknown {
                reason,
                dimension: UNKNOWN_DIMENSION,
            }),
            rule: None,
            operation,
            site,
        });
    }

    fn instantiate<T>(&self, value: T) -> Option<T>
    where
        T: TypeFoldable<TyCtxt<'tcx>>,
    {
        instantiate(
            self.walker.tcx,
            self.walker.env(self.context),
            self.instance,
            value,
        )
    }
}

/// Use the walk's substitutions for inlined scopes and local types in the same body
pub(super) fn instantiate<'tcx, T: TypeFoldable<TyCtxt<'tcx>>>(
    tcx: TyCtxt<'tcx>,
    env: TypingEnv<'tcx>,
    owner: Instance<'tcx>,
    value: T,
) -> Option<T> {
    owner
        .try_instantiate_mir_and_normalize_erasing_regions(tcx, env, EarlyBinder::bind(tcx, value))
        .ok()
}

/// The only assignment of a local
pub(super) enum Definition<'a, 'tcx> {
    Copy(Local),
    Field(Local, FieldIdx),
    Parameter(Local),
    Unsize(&'a Operand<'tcx>, Ty<'tcx>),
    Constant(&'a ConstOperand<'tcx>),
    Call(&'a Operand<'tcx>),
}

/// A field of an owned value has no intervening dereference or dynamic index
fn copied<'a, 'tcx>(place: Place<'tcx>) -> Option<Definition<'a, 'tcx>> {
    match place.projection.as_ref() {
        [] => Some(Definition::Copy(place.local)),
        [ProjectionElem::Field(index, _)] => Some(Definition::Field(place.local, *index)),
        _ => None,
    }
}

/// Follows copies and reborrows back to the value that supplied the local
///
/// A parameter has an implicit initial value, so even one further write rules it out
pub(super) fn trace<'a, 'tcx>(
    body: &'a Body<'tcx>,
    operand: &'a Operand<'tcx>,
) -> Option<Definition<'a, 'tcx>> {
    let mut origin = match operand {
        Operand::Constant(constant) => Definition::Constant(constant),
        Operand::Copy(place) | Operand::Move(place) => copied(*place)?,
        Operand::RuntimeChecks(_) => return None,
    };
    let mut seen = HashSet::new();
    while let Definition::Copy(local) = origin {
        if local.as_usize() == 0 || !seen.insert(local) {
            return None;
        }
        origin = definition(body, local)?;
    }
    Some(origin)
}

struct Uses {
    local: Local,
    sites: Vec<(PlaceContext, Location)>,
}

impl<'tcx> Visitor<'tcx> for Uses {
    fn visit_local(&mut self, local: Local, context: PlaceContext, location: Location) {
        if local == self.local && context.is_use() {
            self.sites.push((context, location));
        }
    }
}

/// All potential writes, including outputs of assembly and writes through an alias
struct LocalWrites {
    local: Local,
    sites: Vec<(PlaceContext, Location)>,
}

impl<'tcx> Visitor<'tcx> for LocalWrites {
    fn visit_place(&mut self, place: &Place<'tcx>, context: PlaceContext, location: Location) {
        // reborrowing the pointee cannot replace the reference stored in this local
        if place.local == self.local
            && context == PlaceContext::MutatingUse(MutatingUseContext::Borrow)
            && matches!(place.projection.as_ref(), [ProjectionElem::Deref])
        {
            return;
        }
        // keep raw borrows of a field visible before super_place changes them to projections
        if context.is_address_of() && place.local == self.local {
            self.sites.push((context, location));
        } else {
            self.super_place(place, context, location);
        }
    }

    fn visit_local(&mut self, local: Local, context: PlaceContext, location: Location) {
        if local == self.local && context.is_mutating_use() {
            self.sites.push((context, location));
        }
    }
}

/// Only a single direct store or call result can establish an origin
fn definition<'a, 'tcx>(body: &'a Body<'tcx>, local: Local) -> Option<Definition<'a, 'tcx>> {
    let mut writes = LocalWrites {
        local,
        sites: Vec::new(),
    };
    writes.visit_body(body);
    if local.as_usize() <= body.arg_count {
        return writes
            .sites
            .is_empty()
            .then_some(Definition::Parameter(local));
    }
    match writes.sites.as_slice() {
        [(PlaceContext::MutatingUse(MutatingUseContext::Store), location)] => {
            let StatementKind::Assign(assignment) = &body.stmt_at(*location).left()?.kind else {
                return None;
            };
            match &assignment.1 {
                Rvalue::Use(Operand::Constant(constant), _) => Some(Definition::Constant(constant)),
                Rvalue::Cast(
                    CastKind::PointerCoercion(PointerCoercion::Unsize, _),
                    source,
                    target,
                ) => {
                    // forwarding a reference can emit another coercion to the identical type
                    if let Some(local) = source.place().and_then(|p| p.as_local())
                        && body.local_decls[local].ty == *target
                        && matches!(target.kind(), ty::Ref(_, object, _) if object.is_trait())
                    {
                        return Some(Definition::Copy(local));
                    }
                    Some(Definition::Unsize(source, *target))
                }
                Rvalue::Ref(_, BorrowKind::Shared | BorrowKind::Mut { .. }, place)
                    if matches!(place.projection.as_ref(), [ProjectionElem::Deref]) =>
                {
                    Some(Definition::Copy(place.local))
                }
                Rvalue::Use(source, _) => copied(source.place()?),
                // other producers cannot prove a unique unchanged argument
                Rvalue::Ref(..)
                | Rvalue::Cast(..)
                | Rvalue::ThreadLocalRef(_)
                | Rvalue::Repeat(..)
                | Rvalue::Aggregate(..)
                | Rvalue::RawPtr(..)
                | Rvalue::BinaryOp(..)
                | Rvalue::UnaryOp(..)
                | Rvalue::Discriminant(_)
                | Rvalue::CopyForDeref(_)
                | Rvalue::WrapUnsafeBinder(..)
                | Rvalue::Reborrow(..) => None,
            }
        }
        [(PlaceContext::MutatingUse(MutatingUseContext::Call), location)] => {
            let TerminatorKind::Call { func, .. } = &body.stmt_at(*location).right()?.kind else {
                return None;
            };
            Some(Definition::Call(func))
        }
        _ => None,
    }
}
