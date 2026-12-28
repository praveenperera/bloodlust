//! Checks constant storage against the type under which the program will use it
//!
//! MIR at the use has no cast from the initializer. Check each stored address at its offset,
//! including addresses in other allocations, without scanning the bytes between them

use std::collections::HashSet;

use rustc_abi::Size;
use rustc_middle::{
    mir::{
        ConstValue,
        interpret::{AllocId, Allocation, GlobalAlloc, Scalar, alloc_range},
    },
    ty::{
        self, Instance, InstanceKind, ShimKind, Ty, TyCtxt, TypeVisitableExt, TypingEnv,
        layout::LayoutCx,
    },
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

/// The two words of a trait object need different checks
enum Slot<'tcx> {
    Pointer(Ty<'tcx>),
    ObjectData(Ty<'tcx>),
    MethodTable,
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
            if !pointers.push(ty, value, Size::ZERO, prov.alloc_id(), offset) {
                return false;
            }
        }
        ConstValue::Indirect { alloc_id, offset } => pointers.pending.push((alloc_id, ty, offset)),
        ConstValue::Slice { alloc_id, .. } => {
            if !pointers.push(ty, value, Size::ZERO, alloc_id, Size::ZERO) {
                return false;
            }
        }
        ConstValue::ZeroSized | ConstValue::Scalar(Scalar::Int(_)) => return true,
    }
    pointers.check()
}

impl<'tcx> Pointers<'tcx> {
    fn memory(&self, id: AllocId) -> Option<&'tcx Allocation> {
        match self.tcx.global_alloc(id) {
            GlobalAlloc::Memory(memory) => Some(memory.inner()),
            GlobalAlloc::Static(def) if !self.tcx.is_foreign_item(def) => {
                Some(self.tcx.eval_static_initializer(def).ok()?.inner())
            }
            _ => None,
        }
    }

    fn check(&mut self) -> bool {
        let tcx = self.tcx;
        let mut seen = HashSet::new();
        while let Some((id, ty, base)) = self.pending.pop() {
            if !seen.insert((id, ty, base)) {
                continue;
            }
            let Some(memory) = self.memory(id) else {
                return false;
            };
            if memory.provenance().ptrs().is_empty() {
                continue;
            }
            // a pointer into a table can reach earlier and later entries too. Check the
            // whole allocation under the same element type, starting at an element boundary
            let element = match *ty.kind() {
                ty::Slice(element) => element,
                _ => ty,
            };
            let Ok(layout) = tcx.layout_of(self.env.as_query_input(element)) else {
                return false;
            };
            let stride = layout.size.bytes();
            if !layout.is_sized()
                || stride == 0
                || !base.bytes().is_multiple_of(stride)
                || !memory.len().is_multiple_of(layout.size.bytes_usize())
            {
                return false;
            }
            for &(position, provenance) in memory.provenance().ptrs().iter() {
                let range = alloc_range(position, tcx.data_layout.pointer_size());
                let Ok(Scalar::Ptr(pointer, _)) = memory.read_scalar(&tcx, range, true) else {
                    return false;
                };
                let (_, offset) = pointer.into_raw_parts();
                let address = ConstValue::Indirect {
                    alloc_id: id,
                    offset: position,
                };
                let within = Size::from_bytes(position.bytes() % stride);
                if !self.push(element, address, within, provenance.alloc_id(), offset) {
                    return false;
                }
            }
        }
        true
    }

    fn push(
        &mut self,
        ty: Ty<'tcx>,
        address: ConstValue,
        position: Size,
        id: AllocId,
        offset: Size,
    ) -> bool {
        let pointee = match self.slot(ty, address, position) {
            None => return false,
            Some(Slot::MethodTable) => return true,
            Some(Slot::ObjectData(concrete)) => concrete,
            Some(Slot::Pointer(slot)) if slot.is_fn_ptr() => {
                return matches!(self.tcx.global_alloc(id), GlobalAlloc::Function { instance }
                    if offset == Size::ZERO && compatible(self.tcx, self.env, instance, slot));
            }
            Some(Slot::Pointer(slot)) => {
                let Some(pointee) = slot.builtin_deref(true) else {
                    return false;
                };
                // the compiler uses pointer provenance to identify a type, a hash at run time
                if matches!(self.tcx.global_alloc(id), GlobalAlloc::TypeId { .. }) {
                    return slot.is_raw_ptr() && pointee.is_unit();
                }
                pointee
            }
        };
        self.pending.push((id, pointee, offset));
        true
    }

    /// Reads the table paired with this data pointer, even inside a heterogeneous array
    fn object_slot(
        &self,
        address: ConstValue,
        position: Size,
        expected: &ty::List<ty::PolyExistentialPredicate<'tcx>>,
    ) -> Option<Slot<'tcx>> {
        let ConstValue::Indirect { alloc_id, offset } = address else {
            return None;
        };
        let word = self.tcx.data_layout.pointer_size();
        let table = offset - position + word;
        let memory = self.memory(alloc_id)?;
        if (table + word).bytes_usize() > memory.len() {
            return None;
        }
        let Scalar::Ptr(pointer, _) = memory
            .read_scalar(&self.tcx, alloc_range(table, word), true)
            .ok()?
        else {
            return None;
        };
        let (provenance, start) = pointer.into_raw_parts();
        let GlobalAlloc::VTable(concrete, actual) = self.tcx.global_alloc(provenance.alloc_id())
        else {
            return None;
        };
        // like rustc, ignore auto traits, which do not change the method table
        if start != Size::ZERO
            || !actual
                .without_auto_traits()
                .eq(expected.without_auto_traits())
        {
            return None;
        }
        if position == Size::ZERO {
            Some(Slot::ObjectData(concrete))
        } else {
            (position == word).then_some(Slot::MethodTable)
        }
    }

    /// Finds the type of a pointer that starts here. A union or an unknown variant has no
    /// single field that accounts for the address
    fn slot(
        &self,
        mut ty: Ty<'tcx>,
        address: ConstValue,
        mut position: Size,
    ) -> Option<Slot<'tcx>> {
        let tcx = self.tcx;
        let cx = LayoutCx::new(tcx, self.env);
        let layout = |ty| tcx.layout_of(self.env.as_query_input(ty)).ok();
        for _ in 0..tcx.recursion_limit().0 {
            let mut whole = layout(ty)?;
            if whole.is_sized() && position >= whole.size {
                return None;
            }
            match *ty.kind() {
                ty::RawPtr(target, _) | ty::Ref(_, target, _) => {
                    if let ty::Dynamic(expected, _) = *target.kind() {
                        return self.object_slot(address, position, expected);
                    }
                    return (position == Size::ZERO).then_some(Slot::Pointer(ty));
                }
                ty::FnPtr(..) => {
                    return (position == Size::ZERO).then_some(Slot::Pointer(ty));
                }
                ty::Pat(inner, _) => {
                    ty = inner;
                    continue;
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
                ty::Tuple(_) => {}
                ty::Adt(adt, _) if adt.is_struct() => {}
                ty::Adt(adt, _) if adt.is_enum() && !ty.has_non_region_param() => {
                    // rustc reads both explicit tags and niches, including pointer niches
                    let value = match address {
                        ConstValue::Indirect { alloc_id, offset } => ConstValue::Indirect {
                            alloc_id,
                            offset: offset - position,
                        },
                        immediate => immediate,
                    };
                    let variant = tcx
                        .try_destructure_mir_constant_for_user_output(value, ty)?
                        .variant?;
                    whole = whole.for_variant(&cx, variant);
                }
                _ => return None,
            }
            (ty, position) = (0..whole.fields.count()).find_map(|index| {
                let start = whole.fields.offset(index);
                let field = whole.field(&cx, index);
                (start <= position && position - start < field.size)
                    .then(|| (field.ty, position - start))
            })?;
        }
        None
    }
}
