//! Reviewed classification of operations in the pinned standard library and the bloodlust runtime
//!
//! A rule names one definition by its crate and definition path. The crate must be a
//! reviewed library loaded from the compiler's own sysroot, or a verified build of the reviewed
//! runtime. A user function, module or crate with the same name never matches

#[path = "rules/exposures.rs"]
pub(super) mod exposures;
#[path = "rules/facts.rs"]
pub mod facts;
#[path = "rules/intrinsics.rs"]
pub(super) mod intrinsics;
#[path = "rules/inventory.rs"]
mod inventory;
#[path = "rules/services.rs"]
mod services;
#[path = "rules/variation.rs"]
mod variation;
use services::SERVICES;

use self::{
    intrinsics::INTRINSICS,
    inventory::{
        ADOPTIONS, ALLOCATOR, EXHAUSTION_RULE, EXIT_RULE, HANDLES, HEAPS, INTRINSIC_RULE, NONE,
        PANIC_RULE, RULES, RUNTIME_RULES, STREAM_METHODS, STRING_WRITE, UNKNOWN_DESCRIPTOR, inert,
        rule,
    },
};
use std::{cell::RefCell, collections::HashMap};

use bloodlust_checker::{
    graph::{UnknownDimension, UnknownReason, Variation},
    policy::{RuleId, Service, ServiceSet},
    report::Assumption,
};
use rustc_attr_ir::lang_items::LangItem;
use rustc_hir::def::DefKind;
use rustc_hir_id::definitions::DefPathData;
use rustc_middle::ty::{
    self, CallerBoundsIterator, Instance, InstanceKind, ShimKind, Ty, TyCtxt, TypeVisitableExt,
};
use rustc_span::def_id::{CrateNum, DefId, LOCAL_CRATE};

use super::{runtime, standard};

/// Table error handler whose behavior depends on the request mode
const TABLE_ERROR: &str = "hashbrown::raw::Fallibility::alloc_err";

/// Code that also runs at a callback boundary
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callback {
    /// Invoke the closure once inside the panic boundary
    Catch,
    /// Invoke or drop the initializer
    Once,
    /// Invoke or drop the initializer and drop a recursively initialized value
    Local,
    /// Borrow a Unix socket path through AsRef and drop the owned argument
    UnixPath,
}

/// How much of an operation a rule accounts for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Everything about services and allocation, so the body is not visited
    ///
    /// Every other fact has a review of its own
    Complete,
    /// Everything except the formatting callbacks inside the last argument, a `fmt::Arguments`
    ExceptArguments,
    /// Only the stated facts, so the body is visited as well
    Partial,
    /// Everything when the address type belongs to the standard library, otherwise like `Partial`
    PartialAddress,
    /// Only the stated facts, and the visited body can start lazy thread-local initialization
    PartialThreadLocal,
    /// The library operation is known except for the callback and associated drops
    Invoke(Callback),
    /// The initializer is a pointer stored in an immutable static
    LazyFunction,
    /// Stores the formatting function of its type parameter, which a sink calls later
    FormatArgument,
    /// Only the stated facts, and the body is not visited for this reason
    Missing(UnknownReason),
}

/// What happens when an operation finds no storage left
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shortage {
    /// A visited body shows it, and unvisited library code that allocates is taken to give up
    Derived,
    /// The caller gets the failure
    Returned,
    /// The operation is the allocation error handler, or always ends in it
    Fatal,
}

/// Classification of one definition
///
/// `may_allocate` always means the heap. It never holds for a definition with an allocator of its
/// own choice, see [`RuleBook::storage_of`]
#[derive(Debug, Clone, Copy)]
struct Rule {
    path: &'static str,
    id: &'static str,
    services: &'static [Service],
    may_allocate: bool,
    shortage: Shortage,
    coverage: Coverage,
}

/// Rule that applies to an instance
#[derive(Debug, Clone)]
pub struct RuleMatch {
    /// Identity of the rule
    pub id: RuleId,
    /// Operation as shown to a user
    pub operation: String,
    /// Services that the operation can use
    pub services: ServiceSet,
    /// Whether the operation can request heap storage
    pub may_allocate: bool,
    /// Whether the operation can end in the allocation error handler
    pub may_exhaust: bool,
    /// Whether the operation is a source of variation
    pub variation: Variation,
    /// What the rule accounts for
    pub coverage: Coverage,
    /// Boundaries that the rule relies on
    pub assumptions: &'static [Assumption],
}

/// Who supplies the storage that an operation can ask for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Storage {
    /// The operation has no allocator parameter, so its rule holds for every use
    Fixed,
    /// Every allocator parameter is `Global` or `System` itself
    Heap,
    /// At least one allocator is any other type, whose own code decides
    Other,
}

/// Dimension of a call or a form that the walk cannot follow, which can do anything
pub const UNKNOWN_DIMENSION: UnknownDimension = UnknownDimension::All;

/// Rules, bound to the crates of one compilation
pub struct RuleBook<'tcx> {
    tcx: TyCtxt<'tcx>,
    standard: HashMap<&'static str, &'static Rule>,
    runtime: HashMap<&'static str, &'static Rule>,
    origins: RefCell<HashMap<CrateNum, Origin>>,
}

/// Verified provenance of a crate
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// Reviewed library from the sysroot of this compiler
    Standard,
    /// Verified dependency compiled from the reviewed runtime
    Runtime,
    /// Everything else, analyzed without any exemption
    Other,
}

impl<'tcx> RuleBook<'tcx> {
    /// Binds the inventory to one compilation
    pub fn new(tcx: TyCtxt<'tcx>) -> Self {
        let index = |rules: &'static [Rule]| rules.iter().map(|rule| (rule.path, rule)).collect();

        Self {
            tcx,
            standard: RULES
                .iter()
                .chain(SERVICES)
                .map(|rule| (rule.path, rule))
                .collect(),
            runtime: index(RUNTIME_RULES),
            origins: RefCell::default(),
        }
    }

    /// Returns the rule of an instance, looking at its definition and receiver
    pub fn find(&self, instance: Instance<'tcx>) -> Option<RuleMatch> {
        match instance.def {
            InstanceKind::Item(def_id) => self.find_item(def_id, instance),
            InstanceKind::Intrinsic(def_id) => self.find_intrinsic(def_id, instance),
            InstanceKind::Shim(ShimKind::DropGlue(_, Some(ty))) => self.find_drop(ty),
            InstanceKind::LlvmIntrinsic(id) if self.origin(id.krate) == Origin::Standard => {
                let symbol = self.tcx.codegen_fn_attrs(id).symbol_name?;
                intrinsics::X86
                    .binary_search(&symbol.as_str())
                    .is_ok()
                    .then(|| matched(&inert("", INTRINSIC_RULE), symbol.to_string(), &[]))
            }
            InstanceKind::LlvmIntrinsic(_) | InstanceKind::Virtual(..) | InstanceKind::Shim(_) => {
                None
            }
        }
    }

    /// Returns whether an instance builds formatting arguments from visible parts
    pub fn builds_arguments(&self, def_id: DefId) -> bool {
        self.origin(def_id.krate) == Origin::Standard
            && matches!(
                self.definition_key(def_id).as_str(),
                "core::fmt::Arguments::new"
                    | "core::fmt::Arguments::from_str"
                    | "core::fmt::Arguments::from_str_nonconst"
            )
    }

    pub(super) fn implemented_trait(&self, id: DefId) -> Option<ty::TraitRef<'tcx>> {
        let implementation = self.tcx.trait_impl_of_assoc(id)?;
        Some(self.tcx.impl_trait_ref(implementation).skip_binder())
    }

    pub(super) fn trusted_key(&self, id: DefId) -> Option<String> {
        match self.origin(id.krate) {
            Origin::Standard | Origin::Runtime => Some(self.definition_key(id)),
            Origin::Other => None,
        }
    }

    fn find_item(&self, def_id: DefId, instance: Instance<'tcx>) -> Option<RuleMatch> {
        match self.origin(def_id.krate) {
            Origin::Standard => {}
            Origin::Runtime => {
                let key = self.definition_key(def_id);
                let rule = self.runtime.get(key.as_str())?;
                return Some(matched(rule, key, &[Assumption::MeterInstrumentation]));
            }
            Origin::Other => return None,
        }

        let key = self.definition_key(def_id);
        if key == "alloc::io::copy::copy" {
            // concrete handles use kernel transfer or the fixed stack buffer. Other
            // readers and writers can run arbitrary callbacks, so follow their MIR
            let mut services = instance
                .args
                .types()
                .map(|ty| self.handle_service(ty.peel_refs()));
            return Some(RuleMatch {
                id: rule_id("support::stream-copy"),
                operation: key,
                services: ServiceSet::from_iter([services.next()??, services.next()??]),
                may_allocate: false,
                may_exhaust: false,
                // both handles belong to a host service
                variation: Variation::Possible,
                coverage: Coverage::Complete,
                assumptions: &[],
            });
        }
        if let Some(rule) = self.zero_sized(&key, instance) {
            return Some(matched(&rule, key, &[Assumption::PanicMachinery]));
        }
        if let Some(rule) = self.standard.get(key.as_str()) {
            // the code of any other allocator says what it does, so nothing is stated for it
            if self.storage_of(def_id, instance) == Storage::Other {
                return None;
            }
            let parameter = instance.args.types().next();
            if rule.coverage == Coverage::LazyFunction && !instance.args.types().nth(1)?.is_fn_ptr()
            {
                return None;
            }
            let is_complete = match rule.coverage {
                Coverage::FormatArgument => self.is_builtin_format(parameter?),
                Coverage::PartialAddress => self.is_standard_address(parameter?),
                _ => false,
            };
            let coverage = if is_complete {
                Coverage::Complete
            } else {
                rule.coverage
            };
            let may_allocate = if rule.coverage == Coverage::Invoke(Callback::Local) {
                let state = instance.args.types().nth(1)?;
                if !state.is_unit() && !state.is_never() {
                    return None;
                }
                state.is_unit()
            } else if rule.coverage == Coverage::PartialAddress && is_complete {
                self.resolves_name(parameter?)
            } else {
                rule.may_allocate
            };
            let rule = &Rule {
                coverage,
                may_allocate,
                ..**rule
            };
            let assumptions: &[Assumption] = match rule.id {
                PANIC_RULE
                | "support::catch-unwind"
                | "support::once"
                | "support::lazy"
                | "fs::hash-seed" => &[Assumption::PanicMachinery],
                EXIT_RULE => &[Assumption::ProcessTermination],
                EXHAUSTION_RULE => &[Assumption::PanicMachinery, Assumption::ProcessTermination],
                id if id.starts_with("alloc::") || id == "support::deallocate" => {
                    &[Assumption::AllocatorInternals]
                }
                _ => &[],
            };
            return Some(matched(rule, key, assumptions));
        }

        self.find_adoption(def_id)
            .or_else(|| self.find_stream(def_id, instance))
            .or_else(|| self.find_panic(def_id, key))
    }

    /// Stops at the last typed storage operation, before RawVecInner erases the element
    fn zero_sized(&self, key: &str, instance: Instance<'tcx>) -> Option<Rule> {
        let coverage = match key {
            // the outer methods still clone and drop elements, including on overflow
            "alloc::vec::Vec::push"
            | "alloc::vec::Vec::extend_from_slice"
            | "alloc::vec::Vec::resize"
            | "alloc::slice::[]::to_vec"
            | "alloc::slice::[]::to_vec_in" => Coverage::Partial,
            "alloc::boxed::Box::new"
            | "alloc::boxed::Box::new_uninit"
            | "alloc::boxed::Box::try_new_uninit_in"
            | "alloc::boxed::Box::try_new_zeroed_in"
            | "alloc::boxed::Box::try_new_uninit_slice_in"
            | "alloc::boxed::Box::try_new_zeroed_slice_in"
            | "alloc::vec::Vec::with_capacity"
            | "alloc::vec::Vec::reserve"
            | "alloc::vec::Vec::reserve_exact"
            | "alloc::raw_vec::RawVec::with_capacity"
            | "alloc::raw_vec::RawVec::with_capacity_in"
            | "alloc::raw_vec::RawVec::with_capacity_zeroed"
            | "alloc::raw_vec::RawVec::with_capacity_zeroed_in"
            | "alloc::raw_vec::RawVec::try_with_capacity_in"
            | "alloc::raw_vec::RawVec::grow_one"
            | "alloc::raw_vec::RawVec::reserve"
            | "alloc::raw_vec::RawVec::reserve_exact"
            | "alloc::raw_vec::RawVec::try_reserve"
            | "alloc::raw_vec::RawVec::try_reserve_exact"
            | "alloc::raw_vec::RawVec::shrink_to_fit"
            | "<alloc::boxed::Box as core::ops::drop::Drop>::drop"
            | "<alloc::raw_vec::RawVec as core::ops::drop::Drop>::drop" => Coverage::Complete,
            _ => return None,
        };
        let element = instance.args.types().next()?;
        if element.has_non_region_param() {
            return None;
        }
        let layout = self
            .tcx
            .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(element))
            .ok()?;
        // unsized layouts give the size of the prefix, not the whole value
        (layout.is_sized() && layout.size.bytes() == 0)
            .then(|| rule("", "support::zero-sized", NONE, false, coverage))
    }

    /// Finds out who supplies the storage of an operation, from the bounds of its definition
    ///
    /// A rule cannot leave this out, because no entry of the inventory says it
    fn storage_of(&self, def_id: DefId, instance: Instance<'tcx>) -> Storage {
        let mut allocators = self
            .allocator_parameters(def_id)
            .map(|index| instance.args.type_at(index))
            .peekable();

        if allocators.peek().is_none() {
            Storage::Fixed
        } else if allocators.all(|allocator| self.is_heap(allocator)) {
            Storage::Heap
        } else {
            Storage::Other
        }
    }

    /// Lists the type parameters of a definition and its parents that are bound by `Allocator`
    fn allocator_parameters(&self, def_id: DefId) -> impl Iterator<Item = usize> {
        let bounds = self.tcx.param_env(def_id).caller_bounds();
        let bounds = bounds.all_clauses(self.tcx).iter();
        bounds.filter_map(|bound| {
            let bound = bound.as_trait_clause()?.skip_binder();
            let ty::Param(parameter) = bound.self_ty().kind() else {
                return None;
            };
            self.is_definition(bound.def_id(), ALLOCATOR)
                .then_some(parameter.index as usize)
        })
    }

    /// Returns whether an allocator is one of the two that stand for the heap
    ///
    /// A reference to one is not, because the walk reaches the heap through it anyway
    fn is_heap(&self, ty: Ty<'tcx>) -> bool {
        ty.ty_adt_def()
            .is_some_and(|adt| HEAPS.iter().any(|heap| self.is_definition(adt.did(), heap)))
    }

    /// Only this error handler can return when the first argument is Fallible
    pub(super) fn is_table_error(&self, id: DefId) -> bool {
        self.is_definition(id, TABLE_ERROR)
    }

    /// Returns whether a definition of the standard library has a path
    pub(super) fn is_definition(&self, def_id: DefId, path: &str) -> bool {
        self.origin(def_id.krate) == Origin::Standard && self.definition_key(def_id) == path
    }

    /// On the pinned library, a slice traversal and its maps can invoke the stored
    /// mappers through `next`, folds or unchecked access. With primitive items they
    /// have no further user operations except those the recipient supplies itself
    pub fn slice_traversal(
        &self,
        env: ty::TypingEnv<'tcx>,
        mut reference: ty::TraitRef<'tcx>,
    ) -> bool {
        let tcx = self.tcx;
        if !tcx.is_lang_item(reference.def_id, LangItem::Iterator) {
            return false;
        }
        let Some(item) = tcx.get_diagnostic_item(rustc_span::sym::IteratorItem) else {
            return false;
        };
        loop {
            let ty::Adt(adt, args) = *reference.self_ty().kind() else {
                return false;
            };
            let projection =
                Ty::new_projection_from_args(tcx, ty::IsRigid::No, item, reference.args);
            let Ok(output) =
                tcx.try_normalize_erasing_regions(env, ty::Unnormalized::new_wip(projection))
            else {
                return false;
            };
            if !output.peel_refs().is_primitive() {
                return false;
            }
            if !self.is_definition(adt.did(), "core::iter::adapters::map::Map") {
                return self.is_definition(adt.did(), "core::slice::iter::Iter")
                    || self.is_definition(adt.did(), "core::slice::iter::IterMut");
            }
            reference = ty::TraitRef::new(tcx, reference.def_id, [args.type_at(0)]);
        }
    }

    /// Matches the conversion of a bare descriptor into a handle
    ///
    /// The type of the new handle would otherwise state a service that the descriptor never had
    fn find_adoption(&self, def_id: DefId) -> Option<RuleMatch> {
        let tcx = self.tcx;
        let impl_id = tcx.trait_impl_of_assoc(def_id)?;
        let handle = tcx.type_of(impl_id).skip_binder();
        self.handle_service(handle)?;
        let method = self.definition_key(tcx.trait_item_of(def_id)?);
        if !ADOPTIONS.contains(&method.as_str()) {
            return None;
        }
        let rule = rule(
            "",
            "support::adopt-descriptor",
            NONE,
            false,
            UNKNOWN_DESCRIPTOR,
        );
        let operation = format!("<{} as {method}>", self.type_key(handle));

        Some(matched(&rule, operation, &[]))
    }

    /// Matches a stream method by its trait definition and receiver type
    fn find_stream(&self, def_id: DefId, instance: Instance<'tcx>) -> Option<RuleMatch> {
        let tcx = self.tcx;
        let (method, receiver) = match tcx.trait_impl_of_assoc(def_id) {
            Some(impl_id) => (
                tcx.trait_item_of(def_id)?,
                tcx.type_of(impl_id).skip_binder(),
            ),
            None => {
                tcx.trait_of_assoc(def_id)?;
                (def_id, instance.args.types().next()?)
            }
        };
        if self.origin(method.krate) != Origin::Standard {
            return None;
        }
        let method = self.definition_key(method);
        if method == "std::net::socket_addr::ToSocketAddrs::to_socket_addrs"
            && self.is_standard_address(receiver)
        {
            let resolves = self.resolves_name(receiver);
            let rule = if resolves {
                rule("", "net::resolve", inventory::NET, true, Coverage::Complete)
            } else {
                inert("", "support::numeric-address")
            };
            return Some(matched(&rule, self.definition_key(def_id), &[]));
        }
        if method == STRING_WRITE && self.is_string(receiver.peel_refs()) {
            let rule = rule(
                "",
                "alloc::string-format",
                NONE,
                true,
                Coverage::ExceptArguments,
            );
            let operation = format!("<alloc::string::String as {STRING_WRITE}>");
            return Some(matched(&rule, operation, &[Assumption::AllocatorInternals]));
        }
        let (name, may_allocate, coverage) =
            STREAM_METHODS.iter().find(|(name, ..)| *name == method)?;
        if receiver.peel_refs().ty_adt_def().is_some_and(|adt| {
            [
                "std::io::pipe::PipeReader",
                "std::io::pipe::PipeWriter",
                "std::os::fd::owned::OwnedFd",
                "std::os::fd::owned::BorrowedFd",
            ]
            .iter()
            .any(|path| self.is_definition(adt.did(), path))
        }) {
            return Some(matched(
                &rule(
                    "",
                    "support::bare-descriptor",
                    NONE,
                    *may_allocate,
                    UNKNOWN_DESCRIPTOR,
                ),
                self.definition_key(def_id),
                &[],
            ));
        }
        let service = self.handle_service(receiver.peel_refs())?;
        let operation = format!("<{} as {name}>", self.type_key(receiver.peel_refs()),);

        Some(RuleMatch {
            id: rule_id(match service {
                Service::Fs => "fs::handle-io",
                Service::Net => "net::handle-io",
                Service::Stdio => "stdio::handle-io",
                _ => "process::pipe-io",
            }),
            operation,
            services: ServiceSet::from_iter([service]),
            may_allocate: *may_allocate,
            may_exhaust: *may_allocate,
            variation: Variation::Possible,
            coverage: *coverage,
            assumptions: &[],
        })
    }

    /// Matches the panic and abort functions of `core` and `alloc` by their declared `!` result
    ///
    /// Neither crate can reach the host. Every diverging definition at this pin was listed and
    /// ends in the panic entry point, an abort or undefined behavior. A generic one owns or formats
    /// a caller's value, so its body is visited and leads to a function that this rule covers
    fn find_panic(&self, def_id: DefId, key: String) -> Option<RuleMatch> {
        let tcx = self.tcx;
        let is_low_level = matches!(tcx.crate_name(def_id.krate).as_str(), "core" | "alloc");
        if !is_low_level || !matches!(tcx.def_kind(def_id), DefKind::Fn | DefKind::AssocFn) {
            return None;
        }
        if tcx.generics_of(def_id).requires_monomorphization(tcx) {
            return None;
        }
        let output = tcx.fn_sig(def_id).skip_binder().output().skip_binder();

        output
            .is_never()
            .then(|| matched(&inert("", PANIC_RULE), key, &[Assumption::PanicMachinery]))
    }

    fn find_intrinsic(&self, def_id: DefId, instance: Instance<'tcx>) -> Option<RuleMatch> {
        // an unstable crate can declare its own, with any fallback body
        if self.origin(def_id.krate) != Origin::Standard {
            return None;
        }
        let name = self.tcx.intrinsic(def_id)?.name;
        let operation = format!("core::intrinsics::{name}");
        if name.as_str() == "abort_immediate" {
            let assumptions = &[Assumption::ProcessTermination];
            return Some(matched(&inert("", EXIT_RULE), operation, assumptions));
        }

        INTRINSICS.contains(&name.as_str()).then(|| RuleMatch {
            variation: variation::intrinsic(self.tcx, name.as_str(), instance.args),
            ..matched(&inert("", INTRINSIC_RULE), operation, &[])
        })
    }

    /// States the service of closing a handle
    ///
    /// The rule is complete, because a handle owns nothing but descriptors or lock guards of its
    /// service. Its fields must not be visited, since a bare descriptor no longer has one
    fn find_drop(&self, ty: Ty<'tcx>) -> Option<RuleMatch> {
        let service = self.handle_service(ty)?;

        Some(RuleMatch {
            id: rule_id(match service {
                Service::Fs => "fs::handle-drop",
                Service::Net => "net::handle-drop",
                Service::Stdio => "stdio::handle-drop",
                _ => "process::pipe-drop",
            }),
            operation: format!("drop of {}", self.type_key(ty)),
            services: ServiceSet::from_iter([service]),
            may_allocate: false,
            may_exhaust: false,
            variation: Variation::Possible,
            coverage: Coverage::Complete,
            assumptions: &[],
        })
    }

    fn is_string(&self, ty: Ty<'tcx>) -> bool {
        ty.ty_adt_def()
            .is_some_and(|adt| self.tcx.is_lang_item(adt.did(), LangItem::String))
    }

    /// Returns whether formatting a type runs only code of `core` and `alloc`
    fn is_builtin_format(&self, ty: Ty<'tcx>) -> bool {
        let ty = ty.peel_refs();

        ty.is_primitive() || ty.is_str() || self.is_string(ty)
    }

    /// The standard thread_local macro generates native storage and an accessor together
    pub fn native_tls(&self, id: DefId) -> bool {
        self.tcx
            .def_span(id)
            .macro_backtrace()
            .filter_map(|expansion| expansion.macro_def_id)
            .any(|id| self.is_definition(id, "std::sys::thread_local::native::thread_local_inner"))
    }

    /// A supplied initial value bypasses the macro initializer, even on the first access
    pub fn supplied_local(
        &self,
        method: Instance<'tcx>,
        accessor: Instance<'tcx>,
    ) -> Option<RuleMatch> {
        if !self.is_definition(method.def_id(), "std::thread::local::LocalKey::set")
            || method.args.type_at(0).has_non_region_param()
            || !matches!(accessor.args.types().next()?.kind(),ty::Closure(id,_) if self.native_tls(*id))
        {
            return None;
        }
        let registers = method
            .args
            .type_at(0)
            .needs_drop(self.tcx, ty::TypingEnv::fully_monomorphized());
        let rule = rule("", "tls::register", NONE, registers, Coverage::Complete);
        Some(matched(&rule, self.definition_key(method.def_id()), &[]))
    }

    fn resolves_name(&self, ty: Ty<'tcx>) -> bool {
        let ty = ty.peel_refs();
        ty.is_str()
            || self.is_string(ty)
            || matches!(ty.kind(),ty::Tuple(parts) if parts.iter().any(|part|self.resolves_name(part)))
    }

    /// Returns whether resolving an address runs only code of the standard library
    fn is_standard_address(&self, ty: Ty<'tcx>) -> bool {
        match ty.peel_refs().kind() {
            ty::Str => true,
            ty::Tuple(parts) => parts
                .iter()
                .all(|part| part.is_primitive() || self.is_standard_address(part)),
            ty::Slice(address) => self.is_standard_address(*address),
            ty::Adt(adt, _) => {
                self.is_string(ty.peel_refs())
                    || (self.origin(adt.did().krate) == Origin::Standard
                        && matches!(
                            self.definition_key(adt.did()).as_str(),
                            "core::net::socket_addr::SocketAddr"
                                | "core::net::socket_addr::SocketAddrV4"
                                | "core::net::socket_addr::SocketAddrV6"
                                | "core::net::ip_addr::IpAddr"
                                | "core::net::ip_addr::Ipv4Addr"
                                | "core::net::ip_addr::Ipv6Addr"
                        ))
            }
            _ => false,
        }
    }

    fn handle_service(&self, ty: Ty<'tcx>) -> Option<Service> {
        let adt = ty.ty_adt_def()?;
        if self.origin(adt.did().krate) != Origin::Standard {
            return None;
        }
        let key = self.definition_key(adt.did());

        HANDLES
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, service)| *service)
    }

    /// Whether this definition belongs to a reviewed library from the compiler's sysroot
    pub fn is_standard(&self, id: DefId) -> bool {
        self.origin(id.krate) == Origin::Standard
    }

    /// Returns where a crate was loaded from, never judging by its name alone
    fn origin(&self, krate: CrateNum) -> Origin {
        if let Some(origin) = self.origins.borrow().get(&krate) {
            return *origin;
        }
        let origin = self.trace_origin(krate);
        self.origins.borrow_mut().insert(krate, origin);

        origin
    }

    fn trace_origin(&self, krate: CrateNum) -> Origin {
        let tcx = self.tcx;
        let name = tcx.crate_name(krate);
        if krate != LOCAL_CRATE && name.as_str() == "bloodlust" {
            return if runtime::verified(tcx.used_crate_source(krate).paths()) {
                Origin::Runtime
            } else {
                Origin::Other
            };
        }
        if krate != LOCAL_CRATE && standard::reviewed(tcx, krate) {
            Origin::Standard
        } else {
            Origin::Other
        }
    }

    /// Spells out a definition path, naming an impl by its receiver and trait
    pub fn definition_key(&self, def_id: DefId) -> String {
        let tcx = self.tcx;
        let Some(parent) = tcx.opt_parent(def_id) else {
            return tcx.crate_name(def_id.krate).to_string();
        };
        let data = tcx.def_key(def_id).disambiguated_data;
        match data.data {
            DefPathData::Impl => {
                let receiver = self.type_key(tcx.type_of(def_id).skip_binder());
                match tcx.impl_opt_trait_ref(def_id) {
                    Some(implemented) => {
                        let implemented = implemented.skip_binder().def_id;
                        format!("<{receiver} as {}>", self.definition_key(implemented))
                    }
                    // a primitive has no path, so its impl keeps the module it is written in
                    None if receiver.contains("::") => receiver,
                    None => format!("{}::{receiver}", self.definition_key(parent)),
                }
            }
            DefPathData::ForeignMod => self.definition_key(parent),
            name => {
                let name = match name.get_opt_name() {
                    Some(name) => name.to_string(),
                    None => format!("{{{}}}", data.disambiguator),
                };
                format!("{}::{name}", self.definition_key(parent))
            }
        }
    }

    fn type_key(&self, ty: Ty<'tcx>) -> String {
        match ty.kind() {
            ty::Adt(adt, _) => self.definition_key(adt.did()),
            ty::Ref(_, inner, _) => format!("&{}", self.type_key(*inner)),
            ty::Slice(_) => "[]".to_owned(),
            ty::Array(..) => "[;]".to_owned(),
            _ if ty.is_primitive() || ty.is_str() => ty.to_string(),
            _ => "_".to_owned(),
        }
    }
}

fn matched(rule: &Rule, operation: String, assumptions: &'static [Assumption]) -> RuleMatch {
    let may_exhaust = match (rule.shortage, rule.coverage) {
        (Shortage::Returned, _) => false,
        (Shortage::Fatal, _) => true,
        (
            Shortage::Derived,
            Coverage::Complete
            | Coverage::ExceptArguments
            | Coverage::Invoke(_)
            | Coverage::Missing(_),
        ) => rule.may_allocate,
        (
            Shortage::Derived,
            Coverage::Partial
            | Coverage::PartialAddress
            | Coverage::PartialThreadLocal
            | Coverage::LazyFunction
            | Coverage::FormatArgument,
        ) => false,
    };

    let services = rule.services.iter().copied().collect();
    RuleMatch {
        id: rule_id(rule.id),
        variation: facts::variation(rule.id, &operation, services),
        operation,
        services,
        may_allocate: rule.may_allocate,
        may_exhaust,
        coverage: rule.coverage,
        assumptions,
    }
}

fn rule_id(id: &'static str) -> RuleId {
    id.parse().expect("the inventory only has valid rule IDs")
}

/// Lists what a rule can name in the standard library
#[cfg(test)]
pub(super) fn definitions(book: &RuleBook<'_>) -> impl Iterator<Item = (DefId, String)> {
    use rustc_span::def_id::DefIndex;

    let tcx = book.tcx;
    tcx.crates(())
        .iter()
        .filter(|krate| book.origin(**krate) == Origin::Standard)
        .flat_map(move |krate| {
            (0..tcx.num_extern_def_ids(*krate)).map(|index| DefId {
                krate: *krate,
                index: DefIndex::from_usize(index),
            })
        })
        .filter(move |def_id| {
            matches!(
                tcx.def_kind(*def_id),
                DefKind::Fn
                    | DefKind::AssocFn
                    | DefKind::Struct
                    | DefKind::Trait
                    | DefKind::Closure
            )
        })
        .map(|def_id| (def_id, book.definition_key(def_id)))
}

/// Returns the paths named by the inventory that no definition of the sysroot has
#[cfg(test)]
pub fn unbound_paths(tcx: TyCtxt<'_>) -> Vec<&'static str> {
    let book = RuleBook::new(tcx);
    let keys = definitions(&book)
        .map(|(_, key)| key)
        .collect::<std::collections::HashSet<_>>();
    let methods = STREAM_METHODS
        .iter()
        .map(|(path, ..)| *path)
        .chain([STRING_WRITE])
        .chain(ADOPTIONS);
    let handles = HANDLES.iter().map(|(path, _)| *path);

    RULES
        .iter()
        .chain(SERVICES)
        .map(|rule| rule.path)
        .chain(methods)
        .chain(handles)
        .chain(HEAPS.iter().copied())
        .chain([ALLOCATOR])
        // the library itself is not a part of the sysroot
        .chain(exposures::reviewed_paths().filter(|path| !path.contains("bloodlust::")))
        .filter(|path| !keys.contains(*path))
        .collect()
}

/// Returns the rules whose definition has an allocator parameter
///
/// # Panics
///
/// Panics when such a rule states more than heap storage, because it is dropped for other allocators
#[cfg(test)]
pub fn allocator_rules(tcx: TyCtxt<'_>) -> Vec<&'static str> {
    let book = RuleBook::new(tcx);
    let mut paths = definitions(&book)
        .filter(|(def_id, _)| book.allocator_parameters(*def_id).next().is_some())
        .filter_map(|(_, key)| book.standard.get(key.as_str()))
        .map(|rule| {
            assert!(rule.services.is_empty(), "{rule:?}");
            assert_eq!(rule.coverage, Coverage::Partial, "{rule:?}");
            rule.path
        })
        .collect::<Vec<_>>();
    paths.sort_unstable();

    paths
}

/// Returns every function of `alloc` that [`RuleBook::find_panic`] takes for a panic
#[cfg(test)]
pub fn panics_of_alloc(tcx: TyCtxt<'_>) -> Vec<String> {
    let book = RuleBook::new(tcx);
    let mut paths = definitions(&book)
        .filter(|(def_id, key)| {
            tcx.crate_name(def_id.krate).as_str() == "alloc"
                && !tcx.is_closure_like(*def_id)
                && !book.standard.contains_key(key.as_str())
        })
        .filter_map(|(def_id, key)| book.find_panic(def_id, key))
        .map(|rule| rule.operation)
        .collect::<Vec<_>>();
    paths.sort_unstable();

    paths
}

#[cfg(test)]
mod test_support {
    use super::{RuleBook, intrinsics::X86};

    impl RuleBook<'_> {
        /// Removes one rule so the public API test can prove that it detects a missing body
        pub fn remove_for_test(&mut self, path: &str) {
            assert!(self.standard.remove(path).is_some());
        }
    }

    #[test]
    fn each_x86_operation_can_be_found_by_symbol() {
        assert!(X86.binary_search(&"llvm.x86.addcarry.64").is_ok());
        assert!(X86.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
