//! Visits the statements and terminators of one instantiated body
//!
//! Every statement, value and terminator kind is matched by name. A kind that a later compiler
//! adds therefore breaks this build instead of passing unseen

#[path = "constants.rs"]
mod constants;

use std::collections::{HashMap, HashSet, VecDeque};

use bloodlust_checker::{
    graph::{
        Edge, EdgeKind, EdgePath, Fact, NodeBody, Observation, SourceLocation, Unknown,
        UnknownReason,
    },
    report::{Assumption, CallerOperation},
};
use rustc_middle::{
    mir::{
        BasicBlock, Body, BorrowKind, CastKind, ConstOperand, Local, Location, Operand, Rvalue,
        SourceInfo, SourceScope, StatementKind, Terminator, TerminatorKind, interpret::GlobalAlloc,
        visit::Visitor,
    },
    ty::{self, EarlyBinder, Instance, TyCtxt, TypeFoldable, adjustment::PointerCoercion},
};
use rustc_span::{Span, Spanned};

use self::constants::Constants;
use super::{
    caller::Context,
    rules::{Coverage, UNKNOWN_DIMENSION},
    walk::{Callee, CapReached, Walker, facts, label, printed, printed_path},
};

/// Visit of one instantiated body
pub struct BodyVisit<'a, 'tcx> {
    walker: &'a mut Walker<'tcx>,
    context: Context,
    instance: Instance<'tcx>,
    observations: Vec<Observation>,
    edges: Vec<Edge>,
    /// Scopes that were already reconstructed, and whether a complete rule accounts for each
    scopes: HashMap<SourceScope, bool>,
    formatting: Formatting,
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
    pub fn new(walker: &'a mut Walker<'tcx>, context: Context, instance: Instance<'tcx>) -> Self {
        Self {
            walker,
            context,
            instance,
            observations: Vec::new(),
            edges: Vec::new(),
            scopes: HashMap::new(),
            formatting: Formatting::Ordinary,
        }
    }

    /// Includes the function stored by a formatting argument as a call
    pub fn expect_callback(&mut self) {
        self.formatting = Formatting::NeedsCallback;
    }

    /// Describes the node after a complete visit
    pub fn finish(self) -> NodeBody {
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
        let mut seen = HashSet::from([BasicBlock::from_u32(0)]);
        let mut pending = VecDeque::from([BasicBlock::from_u32(0)]);
        let mut constants = Constants::default();
        while let Some(block) = pending.pop_front() {
            let data = &body.basic_blocks[block];
            let path = if data.is_cleanup {
                EdgePath::Cleanup
            } else {
                EdgePath::Normal
            };
            for (statement_index, statement) in data.statements.iter().enumerate() {
                if !self.is_reviewed(body, statement.source_info.scope) {
                    if self.context != Context::Concrete {
                        constants.visit_statement(
                            statement,
                            Location {
                                block,
                                statement_index,
                            },
                        );
                        constants.link(self, path)?;
                    }
                    self.statement(body, &statement.kind, statement.source_info, path)?;
                }
            }
            let terminator = data.terminator();
            if !self.is_reviewed(body, terminator.source_info.scope) {
                if self.context != Context::Concrete {
                    constants.visit_terminator(
                        terminator,
                        Location {
                            block,
                            statement_index: data.statements.len(),
                        },
                    );
                    constants.link(self, path)?;
                }
                self.terminator(body, terminator, path)?;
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

        Ok(())
    }

    /// Recovers rules of calls that were inlined before the standard library was shipped
    ///
    /// Returns whether one of them accounts for everything in the scope. Its code is then skipped,
    /// just like the body behind an ordinary call of the same operation
    fn is_reviewed(&mut self, body: &Body<'tcx>, scope: SourceScope) -> bool {
        if let Some(is_reviewed) = self.scopes.get(&scope) {
            return *is_reviewed;
        }
        let data = &body.source_scopes[scope];
        let parent = data.inlined_parent_scope.or(data.parent_scope);
        let is_reviewed = parent.is_some_and(|parent| self.is_reviewed(body, parent))
            || data
                .inlined
                .is_some_and(|(callee, span)| self.inlined_call(callee, span));
        self.scopes.insert(scope, is_reviewed);

        is_reviewed
    }

    /// Records the rule of an inlined call, and returns whether it is complete
    fn inlined_call(&mut self, callee: Instance<'tcx>, span: Span) -> bool {
        let site = self.walker.locate(span);
        let Some(callee) = self.instantiate(callee) else {
            let operation = label(callee);
            self.unknown(UnknownReason::InlinedCallLoss, operation, site);
            return false;
        };
        let Some(rule) = self.walker.rules.find(callee) else {
            return false;
        };
        self.walker.assumptions.extend(rule.assumptions);
        self.observations.extend(facts(&rule, site.clone()));
        match rule.coverage {
            Coverage::Complete => return true,
            Coverage::Partial | Coverage::PartialAddress => {}
            Coverage::PartialThreadLocal => {
                self.unknown(UnknownReason::TlsInit, rule.operation, site);
            }
            Coverage::ExceptArguments | Coverage::FormatArgument => {
                self.unknown(UnknownReason::InlinedCallLoss, rule.operation, site);
            }
            Coverage::Missing(reason) => self.unknown(reason, rule.operation, site),
        }

        false
    }

    fn statement(
        &mut self,
        body: &Body<'tcx>,
        kind: &StatementKind<'tcx>,
        info: SourceInfo,
        path: EdgePath,
    ) -> Result<(), CapReached> {
        match kind {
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

    fn rvalue(
        &mut self,
        body: &Body<'tcx>,
        value: &Rvalue<'tcx>,
        info: SourceInfo,
        path: EdgePath,
    ) -> Result<(), CapReached> {
        match value {
            Rvalue::ThreadLocalRef(def_id) => {
                let operation = format!("thread local {}", printed_path(self.walker.tcx, *def_id));
                let site = self.walker.locate(info.span);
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
                let site = self.walker.locate(info.span);
                if self.context != Context::Concrete {
                    let result = self
                        .instantiate(*target)
                        .map(|ptr| ptr.fn_sig(self.walker.tcx));
                    self.callback_result(result, path, site.clone())?;
                }
                self.link(callee, EdgeKind::Call, path, site)
            }
            Rvalue::Cast(
                CastKind::PointerCoercion(PointerCoercion::Unsize, _),
                operand,
                target,
            ) if self.context != Context::Concrete => {
                let source = operand.ty(&body.local_decls, self.walker.tcx);
                let site = self.walker.locate(info.span);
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
            // a concrete root judges the pointer where it is called
            Rvalue::Cast(
                CastKind::PointerExposeProvenance
                | CastKind::PointerWithExposedProvenance
                | CastKind::PointerCoercion(..)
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
    ) -> Result<(), CapReached> {
        let site = self.walker.locate(terminator.source_info.span);
        match &terminator.kind {
            TerminatorKind::Call { func, args, .. } => {
                self.call(body, func, args, EdgeKind::Call, path, site)
            }
            TerminatorKind::TailCall { func, args, .. } => {
                self.call(body, func, args, EdgeKind::TailCall, path, site)
            }
            TerminatorKind::Drop {
                place, drop: None, ..
            } => {
                let ty = place.ty(&body.local_decls, self.walker.tcx).ty;
                let callee = match self.instantiate(ty) {
                    Some(ty) => self.walker.resolve_glue(self.context, ty),
                    None => Callee::Unresolved(
                        UnknownReason::MissingDropGlue,
                        format!("drop of {}", printed(ty)),
                    ),
                };
                self.link(callee, EdgeKind::Drop, path, site)
            }
            TerminatorKind::Drop { drop: Some(_), .. } => {
                self.unknown(UnknownReason::Coroutine, "async drop".to_owned(), site);
                Ok(())
            }
            TerminatorKind::Yield { .. } | TerminatorKind::CoroutineDrop => {
                self.unknown(
                    UnknownReason::Coroutine,
                    "suspension point".to_owned(),
                    site,
                );
                Ok(())
            }
            TerminatorKind::InlineAsm { .. } => {
                let operation = "inline assembly".to_owned();
                self.unknown(UnknownReason::InlineAssembly, operation, site);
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
        }
    }

    fn call(
        &mut self,
        body: &Body<'tcx>,
        func: &Operand<'tcx>,
        args: &[Spanned<Operand<'tcx>>],
        kind: EdgeKind,
        path: EdgePath,
        site: Option<SourceLocation>,
    ) -> Result<(), CapReached> {
        let callee = self.callee(body, func);
        if let Callee::Known(instance) = callee
            && let Some(rule) = self.walker.rules.find(instance)
            && rule.coverage == Coverage::ExceptArguments
        {
            let argument = args.last().map(|argument| &argument.node);
            if !argument.is_some_and(|argument| self.has_visible_arguments(body, argument)) {
                self.unknown(
                    UnknownReason::FunctionPointer,
                    format!("formatting callbacks of {}", rule.operation),
                    site.clone(),
                );
            }
        }

        self.link(callee, kind, path, site)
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
            Some(ty) if ty.is_fn_ptr() => match self.constant_function(body, func) {
                Some(instance) => Callee::Known(instance),
                None => self.walker.resolve_type(self.context, ty),
            },
            Some(ty) => self.walker.resolve_type(self.context, ty),
            None => Callee::Unresolved(UnknownReason::UnresolvedGeneric, printed(ty)),
        }
    }

    /// Returns the function behind a pointer that is a constant of this instance
    ///
    /// The compiler evaluates the constant exactly like it does for the finished program
    fn constant_function(
        &self,
        body: &Body<'tcx>,
        pointer: &Operand<'tcx>,
    ) -> Option<Instance<'tcx>> {
        let Some(Definition::Constant(constant)) = trace(body, pointer) else {
            return None;
        };
        let tcx = self.walker.tcx;
        let value = self
            .instantiate(constant.const_)?
            .try_eval_scalar(tcx, self.walker.env(self.context))?;
        let (provenance, offset) = value.to_pointer(&tcx).into_raw_parts();
        match tcx.global_alloc(provenance?.alloc_id()) {
            GlobalAlloc::Function { instance } if offset.bytes() == 0 => Some(instance),
            _ => None,
        }
    }

    /// A recipient can discard the result of a pointer or vtable call
    fn callback_result(
        &mut self,
        signature: Option<ty::PolyFnSig<'tcx>>,
        path: EdgePath,
        site: Option<SourceLocation>,
    ) -> Result<(), CapReached> {
        let Some(signature) = signature else {
            self.unknown(
                UnknownReason::HandedOver,
                "callback result".to_owned(),
                site,
            );
            return Ok(());
        };
        let output = self
            .walker
            .tcx
            .instantiate_bound_regions_with_erased(signature)
            .output();
        let glue = self.walker.resolve_glue(self.context, output);
        self.link(glue, EdgeKind::Drop, path, site)
    }

    /// Records a resolved call as an edge and an unresolved one as an unknown
    pub fn link(
        &mut self,
        callee: Callee<'tcx>,
        kind: EdgeKind,
        path: EdgePath,
        site: Option<SourceLocation>,
    ) -> Result<(), CapReached> {
        let instance = match callee {
            Callee::Known(instance) => instance,
            Callee::Nothing => return Ok(()),
            Callee::CallerMethod {
                root,
                operation,
                method,
                args,
            } => {
                self.walker.record(root, CallerOperation::Call(operation));
                for (kind, callee) in self.walker.handed(root, method, args) {
                    self.link(callee, kind, path, site.clone())?;
                }
                return Ok(());
            }
            Callee::CallerDrop(root, ty) => {
                self.walker.record(root, CallerOperation::Drop(ty));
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
                Coverage::Partial | Coverage::PartialAddress => {
                    self.observations.extend(facts(&rule, site.clone()))
                }
                Coverage::PartialThreadLocal => {
                    self.unknown(UnknownReason::TlsInit, rule.operation, site.clone());
                }
                Coverage::Complete
                | Coverage::ExceptArguments
                | Coverage::FormatArgument
                | Coverage::Missing(_) => {}
            }
        }

        let callee = self.walker.connect(self.context, instance)?;
        self.edges.push(Edge {
            callee,
            kind,
            path,
            site,
        });

        Ok(())
    }

    fn unknown(&mut self, reason: UnknownReason, operation: String, site: Option<SourceLocation>) {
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
        let tcx = self.walker.tcx;

        self.instance
            .try_instantiate_mir_and_normalize_erasing_regions(
                tcx,
                self.walker.env(self.context),
                EarlyBinder::bind(tcx, value),
            )
            .ok()
    }
}

/// The only assignment of a local
enum Definition<'a, 'tcx> {
    Copy(Local),
    Constant(&'a ConstOperand<'tcx>),
    Call(&'a Operand<'tcx>),
}

/// Follows a value through copies to the constant or call that it comes from
///
/// Returns nothing when it is a parameter, or when any step has more than one origin
fn trace<'a, 'tcx>(
    body: &'a Body<'tcx>,
    operand: &'a Operand<'tcx>,
) -> Option<Definition<'a, 'tcx>> {
    if let Operand::Constant(constant) = operand {
        return Some(Definition::Constant(constant));
    }
    let mut local = operand.place()?.as_local()?;
    let mut seen = HashSet::new();
    while seen.insert(local) && local.as_usize() > body.arg_count {
        match definition(body, local)? {
            Definition::Copy(source) => local = source,
            origin => return Some(origin),
        }
    }

    None
}

/// Finds the single definition of a local
///
/// Returns nothing when the local has several, another kind, or can change through a pointer
fn definition<'a, 'tcx>(body: &'a Body<'tcx>, local: Local) -> Option<Definition<'a, 'tcx>> {
    let mut definitions = Vec::new();
    for data in body.basic_blocks.iter() {
        for statement in &data.statements {
            let StatementKind::Assign(assignment) = &statement.kind else {
                continue;
            };
            let (target, value) = &**assignment;
            if let Rvalue::Ref(_, BorrowKind::Mut { .. }, place) | Rvalue::RawPtr(_, place) = value
                && place.local == local
            {
                return None;
            }
            if target.local == local {
                definitions.push(match value {
                    Rvalue::Use(Operand::Constant(constant), _) if target.as_local().is_some() => {
                        Definition::Constant(constant)
                    }
                    Rvalue::Use(source, _) if target.as_local().is_some() => {
                        Definition::Copy(source.place()?.as_local()?)
                    }
                    _ => return None,
                });
            }
        }
        if let TerminatorKind::Call {
            func, destination, ..
        } = &data.terminator().kind
            && destination.local == local
        {
            destination.as_local()?;
            definitions.push(Definition::Call(func));
        }
    }

    match definitions.len() {
        1 => definitions.pop(),
        _ => None,
    }
}
