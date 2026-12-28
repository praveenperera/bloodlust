//! Checks constant storage against the type under which the program will use it
//!
//! MIR at the use has no cast from the initializer. Check each stored address at its offset,
//! including addresses in other allocations, without scanning the bytes between them

use std::collections::HashSet;

use rustc_abi::Size;
use rustc_middle::{
    mir::{
        ConstValue,
        interpret::{AllocId, GlobalAlloc, Scalar, alloc_range},
    },
    ty::{self, Instance, InstanceKind, ShimKind, Ty, TyCtxt, TypingEnv},
};

/// Only lifetimes and the coercion of a safe function to an unsafe one may differ
pub(super) fn compatible<'tcx>(
    tcx: TyCtxt<'tcx>,
    env: TypingEnv<'tcx>,
    instance: Instance<'tcx>,
    pointer: Ty<'tcx>,
) -> bool {
    if !pointer.is_fn_ptr() {
        return false;
    }
    let target = match instance.def {
        // the shim takes the closure and a tuple, the stored pointer takes its arguments
        InstanceKind::Shim(ShimKind::ClosureOnce { .. }) => instance.args.type_at(0),
        _ => instance.ty(tcx, env),
    };
    let actual = match *target.kind() {
        ty::Closure(_, args) => {
            let sig = args.as_closure().sig();
            tcx.signature_unclosure(sig, sig.safety())
        }
        ty::FnDef(..) | ty::FnPtr(..) => {
            let Ok(sig) = tcx.try_normalize_erasing_regions(env, target.unnormalized_fn_sig(tcx))
            else {
                return false;
            };
            sig
        }
        _ => return false,
    };
    let actual = tcx.instantiate_bound_regions_with_erased(actual);
    let expected = tcx.instantiate_bound_regions_with_erased(pointer.fn_sig(tcx));
    (actual.safety().is_safe() || expected.safety().is_unsafe())
        && actual.set_safety(expected.safety()) == expected
}

struct Pointers<'tcx> {
    tcx: TyCtxt<'tcx>,
    env: TypingEnv<'tcx>,
    pending: Vec<(AllocId, Ty<'tcx>, Size)>,
}

/// A cast can give two different views of the same allocation, even within one constant
pub(super) fn matches<'tcx>(
    tcx: TyCtxt<'tcx>,
    env: TypingEnv<'tcx>,
    ty: Ty<'tcx>,
    value: ConstValue,
) -> bool {
    let mut pointers = Pointers {
        tcx,
        env,
        pending: Vec::new(),
    };
    match value {
        ConstValue::Scalar(Scalar::Ptr(pointer, _)) => {
            let (prov, offset) = pointer.into_raw_parts();
            if !pointers.push(ty, Size::ZERO, prov.alloc_id(), offset) {
                return false;
            }
        }
        ConstValue::Indirect { alloc_id, offset } => pointers.pending.push((alloc_id, ty, offset)),
        ConstValue::Slice { alloc_id, .. } => {
            if !pointers.push(ty, Size::ZERO, alloc_id, Size::ZERO) {
                return false;
            }
        }
        ConstValue::ZeroSized | ConstValue::Scalar(Scalar::Int(_)) => return true,
    }
    pointers.check()
}

impl<'tcx> Pointers<'tcx> {
    fn check(&mut self) -> bool {
        let tcx = self.tcx;
        let mut seen = HashSet::new();
        while let Some((id, ty, base)) = self.pending.pop() {
            if !seen.insert((id, ty, base)) {
                continue;
            }
            let memory = match tcx.global_alloc(id) {
                GlobalAlloc::Memory(memory) => memory,
                GlobalAlloc::Static(def) if !tcx.is_foreign_item(def) => {
                    let Ok(memory) = tcx.eval_static_initializer(def) else {
                        return false;
                    };
                    memory
                }
                _ => return false,
            };
            let memory = memory.inner();
            for &(position, provenance) in memory.provenance().ptrs().iter() {
                // bytes outside the view can still be reached by pointer arithmetic
                if position < base {
                    return false;
                }
                let range = alloc_range(position, tcx.data_layout.pointer_size());
                let Ok(Scalar::Ptr(pointer, _)) = memory.read_scalar(&tcx, range, true) else {
                    return false;
                };
                let (_, offset) = pointer.into_raw_parts();
                if !self.push(ty, position - base, provenance.alloc_id(), offset) {
                    return false;
                }
            }
        }
        true
    }

    fn push(&mut self, ty: Ty<'tcx>, position: Size, id: AllocId, offset: Size) -> bool {
        let Some(slot) = self.slot(ty, position) else {
            return false;
        };
        if slot.is_fn_ptr() {
            return matches!(self.tcx.global_alloc(id), GlobalAlloc::Function { instance }
                if offset == Size::ZERO && compatible(self.tcx, self.env, instance, slot));
        }
        let Some(pointee) = slot.builtin_deref(true) else {
            return false;
        };
        self.pending.push((id, pointee, offset));
        true
    }

    /// Finds the type of a pointer that starts here. A union or an unknown variant has no
    /// single field that accounts for the address
    fn slot(&self, mut ty: Ty<'tcx>, mut position: Size) -> Option<Ty<'tcx>> {
        let tcx = self.tcx;
        let layout = |ty| tcx.layout_of(self.env.as_query_input(ty)).ok();
        for _ in 0..tcx.recursion_limit().0 {
            let whole = layout(ty)?;
            if whole.is_sized() && position >= whole.size {
                return None;
            }
            let fields: Vec<_> = match *ty.kind() {
                ty::FnPtr(..) | ty::RawPtr(..) | ty::Ref(..) => {
                    return (position == Size::ZERO).then_some(ty);
                }
                ty::Array(element, _) | ty::Slice(element) => {
                    position = Size::from_bytes(
                        position
                            .bytes()
                            .checked_rem(layout(element)?.size.bytes())?,
                    );
                    ty = element;
                    continue;
                }
                ty::Tuple(fields) => fields.iter().collect(),
                ty::Adt(adt, args) if adt.is_struct() => adt
                    .all_fields()
                    .map(|field| {
                        tcx.try_normalize_erasing_regions(self.env, field.ty(tcx, args))
                            .ok()
                    })
                    .collect::<Option<_>>()?,
                _ => return None,
            };
            (ty, position) = fields.into_iter().enumerate().find_map(|(index, field)| {
                let start = whole.fields.offset(index);
                (start <= position && position - start < layout(field)?.size)
                    .then(|| (field, position - start))
            })?;
        }
        None
    }
}
