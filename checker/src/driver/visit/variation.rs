//! Finds the sources of variation that no call shows
//!
//! An address, a byte of padding and the bits of a new NaN can differ between two calls with the
//! same input. The statements that show one are found by the types of their operands. The standard
//! library uses some of them without passing on what they show, so its functions are reviewed one
//! by one in [`crate::driver::rules`]

use std::collections::HashSet;

use bloodlust_checker::graph::{Fact, Observation, Site, Unknown, UnknownDimension, UnknownReason};
use bloodlust_checker::report::CallerOperation;
use rustc_attr_ir::lang_items::LangItem;
use rustc_middle::{
    mir::{
        AssertKind, BasicBlock, BinOp, Body, BorrowKind, CastKind, Const, ConstOperand, ConstValue,
        Location, NonDivergingIntrinsic, Operand, Place, PlaceElem, Rvalue, SourceScope, Statement,
        StatementKind, Terminator, TerminatorKind, UnOp,
        interpret::{AllocId, GlobalAlloc, Scalar},
        visit::{PlaceContext, Visitor},
    },
    ty::{self, Instance, Ty, TyCtxt, TypingEnv},
};
use rustc_span::Span;

use super::{
    BodyVisit, Operation, Uses, printed, printed_path,
    shapes::{AtomicStorage, Shape, is_atomic},
};
use crate::driver::{
    rules::exposures::{Exposure, Exposures, Frame},
    walk::Walker,
};

/// Something that one statement shows, in the words of a report
enum Shown<'tcx> {
    Source(Exposure, String),
    Raw(Access, Ty<'tcx>),
}

/// An operation that requires exclusive access if the storage holds an atomic
enum Access {
    Copy,
    Borrow,
    Exchange,
}

impl Access {
    fn describe(&self, value: &str) -> String {
        match self {
            Self::Copy => format!("copy of {value}"),
            Self::Borrow => format!("mutable reference to {value} from a raw pointer"),
            Self::Exchange => format!("raw exchange of {value}"),
        }
    }
}

/// Collects what the operands of one statement or terminator show
struct Operands<'b, 'a, 'tcx> {
    visit: &'b BodyVisit<'a, 'tcx>,
    body: &'b Body<'tcx>,
    shown: Vec<Shown<'tcx>>,
    constants: Vec<ConstOperand<'tcx>>,
}

impl<'tcx> Operands<'_, '_, 'tcx> {
    fn show(&mut self, exposure: Exposure, operation: impl Into<String>) {
        self.shown.push(Shown::Source(exposure, operation.into()));
    }

    fn shape(&self, ty: Ty<'tcx>) -> Shape<'tcx> {
        let walker = &self.visit.walker;
        Shape::of(walker.tcx, walker.env(self.visit.context), ty)
    }

    fn cast(&mut self, kind: &CastKind, operand: &Operand<'tcx>, target: Ty<'tcx>) {
        let tcx = self.visit.walker.tcx;
        match kind {
            CastKind::PointerExposeProvenance | CastKind::PointerWithExposedProvenance => {
                self.show(Exposure::Address, "address of a pointer as a number");
            }
            CastKind::FloatToFloat => self.show(Exposure::Float, "conversion of a float"),
            CastKind::PtrToPtr
            | CastKind::FnPtrToPtr
            | CastKind::Transmute
            | CastKind::BoxDerefTransmute => {
                let types = (operand.ty(&self.body.local_decls, tcx), target);
                match self.visit.instantiate(types) {
                    Some((from, to)) => self.view(from, to, *kind),
                    None => self.show(
                        Exposure::Bytes,
                        format!("`{}` seen as `{}`", printed(types.0), printed(types.1)),
                    ),
                }
            }
            // a float that becomes an integer has one result, a NaN gives zero. The others keep the
            // value or the pointer
            CastKind::FloatToInt
            | CastKind::IntToFloat
            | CastKind::IntToInt
            | CastKind::Subtype
            | CastKind::PointerCoercion(..) => {}
        }
    }

    /// Judges a copy of storage behind a pointer, which can be shared with another thread
    fn copied(&mut self, ty: Ty<'tcx>) {
        self.shown.push(Shown::Raw(Access::Copy, ty));
    }

    /// Returns whether a number only ends in an assertion that the compiler added for the debug
    /// profile, which ends the process when unsafe code uses a pointer against the rules
    fn is_pointer_check(&self, target: &Place<'tcx>, block: BasicBlock) -> bool {
        let end = Location {
            block,
            statement_index: self.body.basic_blocks[block].statements.len(),
        };
        let is_check = matches!(
            &self.body.basic_blocks[block].terminator().kind,
            TerminatorKind::Assert { msg, .. } if matches!(
                **msg,
                AssertKind::MisalignedPointerDereference { .. }
                    | AssertKind::NullPointerDereference
                    | AssertKind::NullReferenceConstructed
            )
        );
        let mut pending = vec![target.as_local()];
        while let Some(local) = pending.pop() {
            let Some(local) = local.filter(|_| is_check) else {
                return false;
            };
            let mut uses = Uses {
                local,
                sites: Vec::new(),
            };
            uses.visit_body(self.body);
            for (context, location) in uses.sites {
                if context.is_place_assignment() || location == end {
                    continue;
                }
                let Some(StatementKind::Assign(assignment)) = self
                    .body
                    .stmt_at(location)
                    .left()
                    .filter(|_| location.block == block)
                    .map(|statement| &statement.kind)
                else {
                    return false;
                };
                match &assignment.1 {
                    Rvalue::BinaryOp(BinOp::BitAnd | BinOp::Eq, _)
                    | Rvalue::UnaryOp(UnOp::Not, _) => pending.push(assignment.0.as_local()),
                    _ => return false,
                }
            }
        }
        true
    }

    /// Judges a value or its storage that continues under another type
    fn view(&mut self, from: Ty<'tcx>, to: Ty<'tcx>, kind: CastKind) {
        let (source, target) = (self.shape(from), self.shape(to));
        let is_settled = match (&source, &target) {
            (Shape::Pointer(source, left), Shape::Pointer(target, right)) => {
                // only a direct pointer cast can discard metadata without reinterpreting it
                (left == right || (kind == CastKind::PtrToPtr && right.is_unit()))
                    && source.can_be_seen_as(target)
            }
            // a function has no contents to show, but its address can still become a number
            (Shape::Function, Shape::Pointer(target, metadata)) => {
                metadata.is_unit() && **target == Shape::Nothing
            }
            // a number that becomes a pointer shows nothing about the storage
            (Shape::Data, Shape::Pointer(..) | Shape::Function) => true,
            (Shape::Pointer(..) | Shape::Function, Shape::Data) => {
                return self.show(Exposure::Address, "address of a pointer as a number");
            }
            _ => source.agrees_with(&target),
        };
        if !is_settled {
            let operation = format!("`{}` seen as `{}`", printed(from), printed(to));
            self.show(Exposure::Bytes, operation);
        }
    }

    fn binary(&mut self, op: BinOp, operand: &Operand<'tcx>) {
        let ty = operand.ty(&self.body.local_decls, self.visit.walker.tcx);
        let ty = self.visit.instantiate(ty).unwrap_or(ty);
        match (op, ty.kind()) {
            (_, ty::Int(_) | ty::Uint(_) | ty::Bool | ty::Char) => {}
            (
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Cmp,
                ty::Float(_),
            ) => {}
            (_, ty::Float(_)) => self.show(Exposure::Float, "arithmetic with floats"),
            // a position inside one object, whatever the address of the object is
            (BinOp::Offset, _) => {}
            _ => self.show(Exposure::Order, "comparison of two addresses"),
        }
    }
}

impl<'tcx> Visitor<'tcx> for Operands<'_, '_, 'tcx> {
    fn visit_assign(&mut self, place: &Place<'tcx>, value: &Rvalue<'tcx>, location: Location) {
        if let Rvalue::Cast(CastKind::Transmute, Operand::Copy(_), target) = value
            && target.is_usize()
            && self.is_pointer_check(place, location.block)
        {
            return;
        }
        self.super_assign(place, value, location);
    }

    fn visit_rvalue(&mut self, value: &Rvalue<'tcx>, location: Location) {
        match value {
            Rvalue::Cast(kind, operand, target) => self.cast(kind, operand, *target),
            Rvalue::BinaryOp(op, operands) => self.binary(*op, &operands.0),
            // a raw pointer does not prove ownership, even if the next operation takes &mut
            Rvalue::Ref(_, BorrowKind::Mut { .. }, place)
                if place.is_indirect() && self.body.local_decls[place.local].ty.is_raw_ptr() =>
            {
                let tcx = self.visit.walker.tcx;
                let ty = place.ty(&self.body.local_decls, tcx).ty;
                self.shown.push(Shown::Raw(Access::Borrow, ty));
            }
            // a raw pointer can leave any enclosing field without another cast
            Rvalue::RawPtr(_, place) => {
                let tcx = self.visit.walker.tcx;
                for (base, projection) in place.iter_projections() {
                    if let PlaceElem::Field(_, field) = projection {
                        let owner = base.ty(&self.body.local_decls, tcx).ty;
                        if self
                            .visit
                            .instantiate((owner, field))
                            .is_none_or(|(owner, field)| {
                                // Atomic has a single field, judged separately as shared storage
                                !is_atomic(tcx, owner) && self.shape(owner) != self.shape(field)
                            })
                        {
                            self.show(
                                Exposure::Field,
                                format!("raw pointer to a field of `{}`", printed(owner)),
                            );
                            break;
                        }
                    }
                }
            }
            Rvalue::ThreadLocalRef(id) => {
                let name = printed_path(self.visit.walker.tcx, *id);
                self.show(Exposure::Shared, format!("thread local `{name}`"));
            }
            // these build, move or read a value under its own type
            Rvalue::Use(..)
            | Rvalue::Repeat(..)
            | Rvalue::Ref(..)
            | Rvalue::UnaryOp(..)
            | Rvalue::Discriminant(_)
            | Rvalue::Aggregate(..)
            | Rvalue::CopyForDeref(_)
            | Rvalue::WrapUnsafeBinder(..)
            | Rvalue::Reborrow(..) => {}
        }
        self.super_rvalue(value, location);
    }

    fn visit_projection_elem(
        &mut self,
        place: rustc_middle::mir::PlaceRef<'tcx>,
        element: PlaceElem<'tcx>,
        context: PlaceContext,
        location: Location,
    ) {
        if let PlaceElem::Field(..) = element {
            let tcx = self.visit.walker.tcx;
            let owner = place.ty(&self.body.local_decls, tcx).ty;
            let owner = self.visit.instantiate(owner).unwrap_or(owner);
            // a plain read of this storage finds what another thread left there
            if is_atomic(tcx, owner) {
                self.show(Exposure::Shared, "storage of an atomic");
            }
            if let ty::Adt(adt, args) = *owner.kind()
                && adt.is_union()
                && !tcx.is_lang_item(adt.did(), LangItem::MaybeUninit)
            {
                let env = self.visit.walker.env(self.visit.context);
                let mut shapes = adt.all_fields().map(|field| {
                    let ty = tcx.try_normalize_erasing_regions(env, field.ty(tcx, args));
                    ty.ok().map(|ty| self.shape(ty))
                });
                let first = shapes.next().flatten();
                if first.is_none() || shapes.any(|shape| shape != first) {
                    let operation = format!("field of the union `{}`", printed(owner));
                    self.show(Exposure::Bytes, operation);
                }
            }
        }
        self.super_projection_elem(place, element, context, location);
    }

    fn visit_operand(&mut self, operand: &Operand<'tcx>, location: Location) {
        // no atomic is `Copy`, so only unsafe code gets a second one out of the same storage
        if let Operand::Copy(place) = operand
            && place.is_indirect()
        {
            self.copied(place.ty(&self.body.local_decls, self.visit.walker.tcx).ty);
        }
        self.super_operand(operand, location);
    }

    fn visit_statement(&mut self, statement: &Statement<'tcx>, location: Location) {
        if let StatementKind::Intrinsic(operation) = &statement.kind
            && let NonDivergingIntrinsic::CopyNonOverlapping(copy) = &**operation
            && let Some(ty) = copy
                .src
                .ty(&self.body.local_decls, self.visit.walker.tcx)
                .builtin_deref(true)
        {
            self.copied(ty);
        }
        self.super_statement(statement, location);
    }

    fn visit_terminator(&mut self, terminator: &Terminator<'tcx>, location: Location) {
        let tcx = self.visit.walker.tcx;
        if let Some((id, args)) = match &terminator.kind {
            TerminatorKind::Call { func, .. } => func.const_fn_def(),
            _ => None,
        } && let Some(intrinsic) = tcx.intrinsic(id)
            && matches!(
                intrinsic.name.as_str(),
                "copy" | "copy_nonoverlapping" | "read_via_copy" | "typed_swap_nonoverlapping"
            )
        {
            self.copied(args.type_at(0));
        }
        self.super_terminator(terminator, location);
    }

    fn visit_const_operand(&mut self, constant: &ConstOperand<'tcx>, _: Location) {
        let ty = constant.const_.ty();
        // a function item has no storage, and a plain number no address
        if !ty.is_primitive() && !matches!(ty.kind(), ty::FnDef(..)) {
            self.constants.push(*constant);
        }
    }
}

/// Memory behind a constant that can change between two calls
#[derive(Debug, Clone)]
pub(in crate::driver) enum Storage {
    /// Every reachable byte keeps its first value
    Fixed,
    /// An address lies outside a pointer field of the declared type
    UnknownView,
    /// The program can change it
    Mutable(String),
    /// Another language defines it
    Foreign(String),
}

impl<'a, 'tcx> BodyVisit<'a, 'tcx> {
    /// Lists the inlined calls around a scope, from the inside out
    pub(super) fn enter(&mut self, body: &Body<'tcx>, scope: SourceScope) {
        if self.scope == Some(scope) {
            return;
        }
        self.scope = Some(scope);
        self.frames.clear();
        let mut next = Some(scope);
        while let Some(scope) = next {
            let data = &body.source_scopes[scope];
            self.frames
                .extend(data.inlined.map(|(instance, _)| instance));
            next = data.inlined_parent_scope.or(data.parent_scope);
        }
    }

    pub(super) fn statement_sources(
        &mut self,
        body: &Body<'tcx>,
        statement: &Statement<'tcx>,
        location: Location,
    ) {
        let mut operands = Operands {
            visit: self,
            body,
            shown: Vec::new(),
            constants: Vec::new(),
        };
        operands.visit_statement(statement, location);
        let Operands {
            shown, constants, ..
        } = operands;
        self.record_sources(shown, constants, statement.source_info.span);
    }

    pub(super) fn terminator_sources(
        &mut self,
        body: &Body<'tcx>,
        terminator: &Terminator<'tcx>,
        location: Location,
    ) {
        let mut operands = Operands {
            visit: self,
            body,
            shown: Vec::new(),
            constants: Vec::new(),
        };
        operands.visit_terminator(terminator, location);
        let Operands {
            shown, constants, ..
        } = operands;
        self.record_sources(shown, constants, terminator.source_info.span);
    }

    fn record_sources(
        &mut self,
        shown: Vec<Shown<'tcx>>,
        constants: Vec<ConstOperand<'tcx>>,
        span: Span,
    ) {
        for source in shown {
            match source {
                Shown::Source(exposure, operation) => {
                    let site = self.walker.locate(span, Operation::Source(exposure));
                    self.expose(exposure, operation, site);
                }
                Shown::Raw(access, ty) => {
                    let site = self
                        .walker
                        .locate(span, Operation::Source(Exposure::Shared));
                    self.raw_access(access, self.instantiate(ty), site);
                }
            }
        }
        for constant in constants {
            let raw = constant.const_;
            let value = self.instantiate(raw);
            let site = self
                .walker
                .locate(constant.span, Operation::Source(Exposure::Shared));
            match self
                .walker
                .storage(self.walker.env(self.context), value, constant.span)
            {
                Some(Storage::Fixed) => {}
                Some(Storage::UnknownView) => self.missing_source(
                    UnknownReason::UnsupportedOperation,
                    format!("pointer in constant `{raw}`"),
                    site,
                ),
                Some(Storage::Mutable(name)) => self.expose(Exposure::Shared, name, site),
                Some(Storage::Foreign(name)) => {
                    self.missing_source(UnknownReason::RawFfi, name, site);
                }
                None => {
                    let operation = format!("constant `{raw}`");
                    self.missing_source(UnknownReason::UnresolvedGeneric, operation, site);
                }
            }
        }
    }

    /// A caller supplies the layout of a parameter, but cannot hide an atomic in another field
    fn raw_access(&mut self, access: Access, ty: Option<Ty<'tcx>>, site: Option<Site>) {
        if self.keeps(Exposure::Shared) {
            return;
        }
        let tcx = self.walker.tcx;
        let caller = self.walker.caller(self.context);
        let storage = ty.map(|ty| {
            AtomicStorage::of(tcx, self.walker.env(self.context), ty, |field| {
                caller.is_some_and(|(_, caller)| caller.supplies_storage(tcx, field))
            })
        });
        match (storage, ty, caller) {
            (Some(AtomicStorage::Plain), _, _) => {}
            (Some(AtomicStorage::Present), _, _) => {
                self.observe_source(Fact::MayVary, access.describe("an atomic"), site)
            }
            (Some(AtomicStorage::Caller), Some(ty), Some((root, caller))) => {
                let operation = access.describe(&caller.display(tcx, ty));
                self.walker.record(root, CallerOperation::Call(operation));
            }
            _ => self.missing_source(
                UnknownReason::UnsupportedOperation,
                access.describe("unresolved storage"),
                site,
            ),
        }
    }

    /// Reports what an operation shows, unless a reviewed library function keeps it to itself
    pub(super) fn expose(&mut self, exposure: Exposure, operation: String, site: Option<Site>) {
        if self.keeps(exposure) {
            return;
        }
        let fact = match exposure {
            // the bytes may hold no padding and no address at all, which their type does not say
            Exposure::Bytes | Exposure::Field => Fact::Unknown(Unknown {
                reason: UnknownReason::UnsupportedOperation,
                dimension: UnknownDimension::Variation,
            }),
            Exposure::Address
            | Exposure::Order
            | Exposure::Float
            | Exposure::Shared
            | Exposure::Failure
            | Exposure::Table
            | Exposure::Intrinsic => Fact::MayVary,
        };
        self.observe_source(fact, operation, site);
    }

    fn missing_source(&mut self, reason: UnknownReason, operation: String, site: Option<Site>) {
        let unknown = Unknown {
            reason,
            dimension: UnknownDimension::Variation,
        };
        self.observe_source(Fact::Unknown(unknown), operation, site);
    }

    fn observe_source(&mut self, fact: Fact, operation: String, site: Option<Site>) {
        // one example explains a library function, and only local places can be edited
        if !self.instance.def_id().is_local() && self.observations.iter().any(|o| o.fact == fact) {
            return;
        }
        self.observations.push(Observation {
            fact,
            rule: None,
            operation,
            site,
        });
    }

    /// Returns whether every function around the current statement keeps an exposure to itself
    ///
    /// Small pointer functions pass on what they show, so their caller decides. That caller can be
    /// around them in the same body, or the one that called this node
    fn keeps(&self, exposure: Exposure) -> bool {
        for frame in &self.frames {
            match self.walker.rules.frame(*frame, exposure) {
                Frame::Keeps => return true,
                Frame::PassesOn => {}
                Frame::Shows => return false,
            }
        }
        match self.walker.rules.frame(self.instance, exposure) {
            Frame::Keeps => true,
            Frame::PassesOn => self.inputs.accounted.contains(exposure),
            Frame::Shows => false,
        }
    }

    /// Returns what the reviewed caller of an operation keeps to itself
    pub(super) fn accounted(&self, callee: Instance<'tcx>) -> Exposures {
        self.walker
            .rules
            .passed_on(callee)
            .kept_by(|exposure| self.keeps(exposure))
    }

    /// A lookup and a walk both depend on the seed and on where earlier entries ended up
    pub(super) fn expose_table(&mut self, table: Instance<'tcx>, site: Option<Site>) {
        let name = printed_path(self.walker.tcx, table.def_id());
        self.expose(Exposure::Table, format!("hash table `{name}`"), site);
    }

    /// Reports a call that shows something besides its inputs, whatever its body does
    ///
    /// An allocator of a user receives storage without the type of its contents, and can read the
    /// addresses in it as numbers. A result of the standard library can say how much storage is left
    pub(super) fn boundary(&mut self, callee: Instance<'tcx>, site: Option<Site>) {
        if self.walker.rules.receives_storage(callee) {
            let name = printed_path(self.walker.tcx, callee.def_id());
            let operation = format!("storage without its type, for the allocator `{name}`");
            self.missing_source(UnknownReason::UnsupportedOperation, operation, site.clone());
        }
        let env = self.walker.env(self.context);
        if let Some(ty) = self.walker.rules.exchanged(callee) {
            self.raw_access(Access::Exchange, Some(ty), site.clone());
        }
        if let Some(operation) = self.walker.rules.returns_failure(env, callee) {
            let caller = self.frames.first().copied().unwrap_or(self.instance);
            // a library function that reports the failure is judged in turn at its own call
            if self.walker.rules.returns_failure(env, caller).is_some() {
                return;
            }
            self.expose(Exposure::Failure, operation, site);
        }
    }
}

impl<'tcx> Walker<'tcx> {
    /// Follows a constant to the memory that it refers to
    ///
    /// Returns nothing when the value depends on a type of the caller and can refer to memory that
    /// changes
    fn storage(
        &mut self,
        env: TypingEnv<'tcx>,
        value: Option<Const<'tcx>>,
        span: Span,
    ) -> Option<Storage> {
        let value = value?;
        let evaluated = match value {
            Const::Val(value, _) => Some(value),
            Const::Ty(..) | Const::Unevaluated(..) => value.eval(self.tcx, env, span).ok(),
        };
        let storage = match evaluated {
            Some(ConstValue::Scalar(Scalar::Ptr(pointer, _))) => {
                Some(self.behind(pointer.provenance.alloc_id()))
            }
            Some(ConstValue::Indirect { alloc_id, .. } | ConstValue::Slice { alloc_id, .. }) => {
                Some(self.behind(alloc_id))
            }
            Some(ConstValue::ZeroSized | ConstValue::Scalar(Scalar::Int(_))) => {
                Some(Storage::Fixed)
            }
            None => is_fixed(self.tcx, env, value.ty()).then_some(Storage::Fixed),
        }?;
        if matches!(storage, Storage::Fixed)
            && let Some(evaluated) = evaluated
            && !super::stored::matches(self.tcx, env, value.ty(), evaluated)
        {
            return Some(Storage::UnknownView);
        }
        Some(storage)
    }

    fn behind(&mut self, first: AllocId) -> Storage {
        if let Some(storage) = self.storages.get(&first) {
            return storage.clone();
        }
        let storage = follow(self.tcx, first);
        self.storages.insert(first, storage.clone());
        storage
    }
}

fn follow(tcx: TyCtxt<'_>, first: AllocId) -> Storage {
    let mut seen = HashSet::new();
    let mut pending = vec![first];
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let memory = match tcx.global_alloc(id) {
            // the calls of a function are judged where they happen
            GlobalAlloc::Function { .. } | GlobalAlloc::VTable(..) | GlobalAlloc::TypeId { .. } => {
                continue;
            }
            GlobalAlloc::Memory(memory) => {
                if memory.inner().mutability.is_mut() {
                    return Storage::Mutable("mutable memory of a constant".to_owned());
                }
                memory
            }
            GlobalAlloc::Static(def) => {
                let name = format!("static `{}`", printed_path(tcx, def));
                if tcx.is_foreign_item(def) {
                    return Storage::Foreign(format!("foreign {name}"));
                }
                if tcx.is_thread_local_static(def) {
                    return Storage::Mutable(format!("thread local {name}"));
                }
                match tcx.eval_static_initializer(def) {
                    // a type with interior mutability makes its static mutable as well
                    Ok(memory) if !memory.inner().mutability.is_mut() => memory,
                    Ok(_) => return Storage::Mutable(format!("mutable {name}")),
                    Err(_) => return Storage::Foreign(name),
                }
            }
        };
        let pointers = memory.inner().provenance().ptrs().values();
        pending.extend(pointers.map(|pointer| pointer.alloc_id()));
    }
    Storage::Fixed
}

/// Returns whether no value of a type can refer to memory that changes
fn is_fixed<'tcx>(tcx: TyCtxt<'tcx>, env: TypingEnv<'tcx>, ty: Ty<'tcx>) -> bool {
    let mut seen = HashSet::new();
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        if !seen.insert(ty) {
            continue;
        }
        if !tcx.recursion_limit().value_within_limit(seen.len()) {
            return false;
        }
        match *ty.kind() {
            _ if ty.is_primitive() || ty.is_str() || ty.is_never() => {}
            // a function item has a fixed target
            ty::FnDef(..) => {}
            ty::Tuple(fields) => pending.extend(fields.iter()),
            ty::Array(inner, _) | ty::Slice(inner) | ty::Pat(inner, _) => pending.push(inner),
            ty::Adt(adt, args) if !adt.is_union() && !adt.is_unsafe_cell() => {
                for field in adt.all_fields() {
                    let field = field.ty(tcx, args);
                    let Ok(field) = tcx.try_normalize_erasing_regions(env, field) else {
                        return false;
                    };
                    pending.push(field);
                }
            }
            _ => return false,
        }
    }
    true
}
