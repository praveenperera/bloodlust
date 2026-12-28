//! Resolve the initializer at each use, before two keys of the same type can share a graph node

use super::{BodyVisit, Definition, trace};
use rustc_middle::{
    mir::{
        Body, Operand,
        interpret::{GlobalAlloc, alloc_range},
    },
    ty::{self, Instance},
};

impl<'tcx> BodyVisit<'_, 'tcx> {
    /// LocalKey methods forward the same receiver to try_with or initialize_with
    pub(super) fn inside_key(&self) -> bool {
        self.walker
            .rules
            .find(self.instance)
            .is_some_and(|r| r.coverage == super::Coverage::PartialThreadLocal)
    }

    /// Reads only the field that holds the function, never an arbitrary pointer in the value
    pub(super) fn initializer(
        &self,
        body: &Body<'tcx>,
        receiver: &Operand<'tcx>,
        field: &str,
    ) -> Option<Instance<'tcx>> {
        let Definition::Constant(constant) = trace(body, receiver)? else {
            return None;
        };
        let tcx = self.walker.tcx;
        let env = self.walker.env(self.context);
        let value = self.instantiate(constant.const_)?;
        let ty = self
            .instantiate(receiver.ty(&body.local_decls, tcx))?
            .builtin_deref(true)?;
        let ty::Adt(adt, args) = *ty.kind() else {
            return None;
        };
        let (index, inner) = adt
            .non_enum_variant()
            .fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name.as_str() == field)?;
        let function = if field == "data" {
            // LazyLock<T, F> stores F in its data union
            args.type_at(1)
        } else {
            tcx.try_normalize_erasing_regions(env, inner.ty(tcx, args))
                .ok()?
        };
        let layout = tcx.layout_of(env.as_query_input(ty)).ok()?;
        let (provenance, offset) = value
            .try_eval_scalar(tcx, env)?
            .to_pointer(&tcx)
            .into_raw_parts();
        let storage = match tcx.global_alloc(provenance?.alloc_id()) {
            GlobalAlloc::Memory(memory) => memory,
            // a shared static LazyLock changes state, but its initializer cannot be replaced
            GlobalAlloc::Static(id)
                if !tcx.is_foreign_item(id)
                    && !tcx.is_mutable_static(id)
                    && offset.bytes() == 0
                    && tcx.erase_and_anonymize_regions(tcx.type_of(id).skip_binder())
                        == tcx.erase_and_anonymize_regions(ty) =>
            {
                tcx.eval_static_initializer(id).ok()?
            }
            // a key must reside in known immutable storage
            GlobalAlloc::Static(_)
            | GlobalAlloc::Function { .. }
            | GlobalAlloc::VTable(..)
            | GlobalAlloc::TypeId { .. } => return None,
        };
        // LazyLock::data is an UnsafeCell of a union, with the ManuallyDrop<F> at offset zero
        let slot = offset + layout.fields.offset(index);
        let size = tcx.data_layout.pointer_size();
        if (slot + size).bytes_usize() > storage.inner().len() {
            return None;
        }
        let pointer = storage
            .inner()
            .read_scalar(&tcx, alloc_range(slot, size), true)
            .ok()?;
        let (provenance, offset) = pointer.to_pointer(&tcx).into_raw_parts();
        match tcx.global_alloc(provenance?.alloc_id()) {
            GlobalAlloc::Function { instance }
                if offset.bytes() == 0
                    && super::stored::compatible(tcx, env, instance, function) =>
            {
                Some(instance)
            }
            // only the start of a function identifies the initializer
            GlobalAlloc::Function { .. }
            | GlobalAlloc::Static(_)
            | GlobalAlloc::Memory(_)
            | GlobalAlloc::VTable(..)
            | GlobalAlloc::TypeId { .. } => None,
        }
    }
}
