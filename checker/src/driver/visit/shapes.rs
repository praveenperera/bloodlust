//! What the storage of a type holds, to judge a view of it through another type
//!
//! Rust leaves the padding of a value open, and a stored pointer holds an address. A view shows
//! neither when both types describe the same contents, or when both are nothing but data

use rustc_abi::{BackendRepr, Primitive, Scalar};
use rustc_attr_ir::lang_items::LangItem;
use rustc_middle::ty::{self, Ty, TyCtxt, TypingEnv};
use rustc_span::sym;

/// Nesting at which a type is only compared with itself
const MAX_DEPTH: usize = 16;

/// Contents of the storage of a type
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shape<'tcx> {
    /// Every byte is initialized and belongs to a number, a character or a flag
    Data,
    /// No storage, as behind an erased pointer
    Nothing,
    /// The contents behind an address and the type of its metadata (unit, length or vtable)
    Pointer(Box<Self>, Ty<'tcx>),
    /// The address of a function
    Function,
    /// Contents that only the type itself describes
    Exact(Ty<'tcx>),
}

impl<'tcx> Shape<'tcx> {
    pub(super) fn of(tcx: TyCtxt<'tcx>, env: TypingEnv<'tcx>, ty: Ty<'tcx>) -> Self {
        Shapes { tcx, env }.of(ty, 0)
    }

    /// Returns whether a view of this storage as `other` shows no byte that Rust leaves open
    pub(super) fn agrees_with(&self, other: &Self) -> bool {
        self == other
    }

    /// Returns whether a pointer to this storage can become one to `other`
    pub(super) fn can_be_seen_as(&self, other: &Self) -> bool {
        self.agrees_with(other) || *other == Self::Nothing
    }
}

/// Returns whether a type is an atomic of the standard library
pub(super) fn is_atomic<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    ty.ty_adt_def()
        .is_some_and(|adt| tcx.is_diagnostic_item(sym::Atomic, adt.did()))
}

/// The strongest finding across the fields of a value, excluding what pointers lead to
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AtomicStorage {
    Plain,
    Caller,
    Unknown,
    Present,
}

impl AtomicStorage {
    pub(super) fn of<'tcx>(
        tcx: TyCtxt<'tcx>,
        env: TypingEnv<'tcx>,
        ty: Ty<'tcx>,
        supplied: impl Fn(Ty<'tcx>) -> bool,
    ) -> Self {
        Shapes { tcx, env }.atomic_storage(ty, 0, &supplied)
    }
}

struct Shapes<'tcx> {
    tcx: TyCtxt<'tcx>,
    env: TypingEnv<'tcx>,
}

impl<'tcx> Shapes<'tcx> {
    fn of(&self, ty: Ty<'tcx>, depth: usize) -> Shape<'tcx> {
        let ty = self.contents(ty);
        if depth == MAX_DEPTH {
            return Shape::Exact(ty);
        }
        match *ty.kind() {
            ty::Ref(_, pointee, _) | ty::RawPtr(pointee, _) => {
                let metadata = if pointee.is_sized(self.tcx, self.env) {
                    self.tcx.types.unit
                } else {
                    ty.pointee_metadata_ty_or_projection(self.tcx)
                };
                Shape::Pointer(Box::new(self.of(pointee, depth + 1)), metadata)
            }
            ty::FnPtr(..) => Shape::Function,
            ty::Tuple(fields) if fields.is_empty() => Shape::Nothing,
            _ if self.is_data(ty, depth) => Shape::Data,
            _ => Shape::Exact(ty),
        }
    }

    /// Removes wrappers and repetition, which add no contents of their own
    fn contents(&self, mut ty: Ty<'tcx>) -> Ty<'tcx> {
        for _ in 0..MAX_DEPTH {
            ty = match *ty.kind() {
                ty::Array(element, _) | ty::Slice(element) | ty::Pat(element, _) => element,
                // storage that may be empty, where a read of the empty part is undefined behavior
                ty::Adt(adt, args) if self.tcx.is_lang_item(adt.did(), LangItem::MaybeUninit) => {
                    args.type_at(0)
                }
                // another thread can change it, so it is never the same as a plain number
                _ if is_atomic(self.tcx, ty) => return ty,
                ty::Adt(adt, args) if adt.is_struct() => match self.only_field(ty, adt, args) {
                    Some(field) => field,
                    None => return ty,
                },
                _ => return ty,
            };
        }
        ty
    }

    /// Returns the field that takes up the whole value, when there is one
    fn only_field(
        &self,
        ty: Ty<'tcx>,
        adt: ty::AdtDef<'tcx>,
        args: ty::GenericArgs<'tcx>,
    ) -> Option<Ty<'tcx>> {
        let mut only = None;
        for field in adt.all_fields() {
            let field = self.field(field, args)?;
            if self.size(field) == Some(0) {
                continue;
            }
            if only.replace(field).is_some() {
                return None;
            }
        }
        let field = only?;
        let is_whole = match (self.size(ty), self.size(field)) {
            (Some(whole), Some(part)) => whole == part,
            // an unsized or generic value has no known size, so its layout has to be promised
            _ => adt.repr().transparent() || adt.is_manually_drop(),
        };
        is_whole.then_some(field)
    }

    fn field(&self, field: &ty::FieldDef, args: ty::GenericArgs<'tcx>) -> Option<Ty<'tcx>> {
        self.tcx
            .try_normalize_erasing_regions(self.env, field.ty(self.tcx, args))
            .ok()
    }

    fn size(&self, ty: Ty<'tcx>) -> Option<u64> {
        let layout = self.tcx.layout_of(self.env.as_query_input(ty)).ok()?;
        layout.is_sized().then(|| layout.size.bytes())
    }

    fn atomic_storage(
        &self,
        ty: Ty<'tcx>,
        depth: usize,
        supplied: &impl Fn(Ty<'tcx>) -> bool,
    ) -> AtomicStorage {
        use AtomicStorage::{Caller, Plain, Present, Unknown};
        if ty.is_freeze(self.tcx, self.env) {
            return Plain;
        }
        if depth == MAX_DEPTH || is_atomic(self.tcx, ty) {
            return Present;
        }
        let within = |ty| self.atomic_storage(ty, depth + 1, supplied);
        match *ty.kind() {
            ty::Adt(adt, args) => adt
                .all_fields()
                .map(|field| self.field(field, args).map_or(Present, within))
                .max()
                .unwrap_or(Plain),
            ty::Array(element, _) | ty::Slice(element) | ty::Pat(element, _) => within(element),
            ty::Tuple(fields) => fields.iter().map(within).max().unwrap_or(Plain),
            ty::Closure(_, args) => args
                .as_closure()
                .upvar_tys()
                .iter()
                .map(within)
                .max()
                .unwrap_or(Plain),
            // a Copy type cannot contain an atomic by value
            ty::Param(_) | ty::Alias(..) if self.tcx.type_is_copy_modulo_regions(self.env, ty) => {
                Plain
            }
            ty::Param(_) | ty::Alias(..) if supplied(ty) => Caller,
            ty::Param(_) | ty::Alias(..) => Unknown,
            _ => Present,
        }
    }

    fn is_data(&self, ty: Ty<'tcx>, depth: usize) -> bool {
        if ty.is_str() {
            return true;
        }
        if is_atomic(self.tcx, ty) {
            return false;
        }
        let Ok(layout) = self.tcx.layout_of(self.env.as_query_input(ty)) else {
            return false;
        };
        if !layout.is_sized() {
            return false;
        }
        let is_number = |scalar: Scalar| {
            matches!(
                scalar,
                Scalar::Initialized {
                    value: Primitive::Int(..) | Primitive::Float(_),
                    ..
                }
            )
        };
        // an enum without other bytes than its tag or niche is such a scalar too. One around an
        // atomic has the same layout
        let is_plain = !ty.is_enum() || ty.is_freeze(self.tcx, self.env);
        if is_plain
            && let BackendRepr::Scalar(scalar) = layout.backend_repr
            && is_number(scalar)
            && scalar.size(&self.tcx) == layout.size
        {
            return true;
        }
        let fields: Vec<_> = match *ty.kind() {
            ty::Tuple(fields) => fields.iter().collect(),
            ty::Adt(adt, args) if adt.is_struct() => {
                let fields = adt.all_fields().map(|field| self.field(field, args));
                match fields.collect() {
                    Some(fields) => fields,
                    None => return false,
                }
            }
            _ => return false,
        };
        let mut covered = 0;
        for field in fields {
            let Some(size) = self.size(field) else {
                return false;
            };
            if size > 0 && self.of(field, depth + 1) != Shape::Data {
                return false;
            }
            covered += size;
        }
        // whatever the fields do not cover is padding
        covered == layout.size.bytes() && covered > 0
    }
}
