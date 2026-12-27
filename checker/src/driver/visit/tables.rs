//! Facts preserved at the private boundaries of the reviewed hash table

use rustc_middle::{
    mir::{Body, Local, Operand},
    ty::{self, Ty, TypingEnv},
};
use rustc_span::{Spanned, def_id::DefId};

use super::{BodyVisit, Definition, trace};
use crate::driver::walk::Failure;

impl<'tcx> BodyVisit<'_, 'tcx> {
    /// Only a constant or a copy of an unchanged argument proves how allocation fails
    pub(super) fn table_failure(
        &self,
        body: &Body<'tcx>,
        method: DefId,
        args: &[Spanned<Operand<'tcx>>],
    ) -> Option<(Local, Failure)> {
        let tcx = self.walker.tcx;
        let rules = &self.walker.rules;
        if tcx.crate_name(method.krate).as_str() != "hashbrown" || !rules.is_standard(method) {
            return None;
        }
        for (i, arg) in args.iter().enumerate() {
            let ty = arg.node.ty(&body.local_decls, tcx);
            let ty::Adt(adt, _) = *ty.kind() else {
                continue;
            };
            if !rules.is_definition(adt.did(), "hashbrown::raw::Fallibility") {
                continue;
            }
            let mode = match trace(body, &arg.node)? {
                Definition::Parameter(local) => {
                    let (parameter, mode) = self.inputs.failure?;
                    (parameter == local).then_some(mode)?
                }
                Definition::Constant(value) => {
                    let bits = self
                        .monomorphize(value.const_)?
                        .try_eval_bits(tcx, TypingEnv::fully_monomorphized())?;
                    let (variant, _) = adt.discriminants(tcx).find(|(_, d)| d.val == bits)?;
                    match adt.variant(variant).name.as_str() {
                        "Fallible" => Failure::Fallible,
                        "Infallible" => Failure::Infallible,
                        _ => return None,
                    }
                }
                _ => return None,
            };
            return Some((Local::from_usize(i + 1), mode));
        }
        None
    }

    /// The reviewed rehash guard restores bucket tags and drops any displaced elements.
    /// Its only callback is None for a trivial element and drop_in_place::<T> otherwise
    pub(super) fn rehash_element(&self, guard: Ty<'tcx>) -> Option<Ty<'tcx>> {
        let binding = self.inputs.object?;
        let rules = &self.walker.rules;
        let tcx = self.walker.tcx;
        let method = self.instance.def_id();
        if binding.parameter.as_usize() != 2
            || !rules.is_definition(method, "hashbrown::raw::RawTableInner::rehash_in_place")
        {
            return None;
        }
        let ty::Adt(adt, args) = *guard.kind() else {
            return None;
        };
        if !rules.is_definition(adt.did(), "hashbrown::scopeguard::ScopeGuard") {
            return None;
        }
        let ty::Closure(cleanup, _) = *args.type_at(1).kind() else {
            return None;
        };
        let ty::Closure(hasher, args) = *binding.table.self_ty().kind() else {
            return None;
        };
        // reserve_rehash creates the hasher and the optional destructor from the same T.
        // reserve_rehash_inner forwards the pair unchanged to rehash_in_place
        if tcx.parent(cleanup) != method
            || !rules.is_definition(
                tcx.parent(hasher),
                "hashbrown::raw::RawTable::reserve_rehash",
            )
        {
            return None;
        }
        args.as_closure().parent_args().first()?.as_type()
    }
}
