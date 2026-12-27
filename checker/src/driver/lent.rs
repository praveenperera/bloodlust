//! Values a recipient can remove, including through a borrow

use std::collections::HashSet;

use bloodlust_checker::graph::EdgeKind;
use rustc_middle::ty::{self, Ty};

use super::{Context, Links, Walker, missing};

/// A shared borrow prevents replacement until the path enters interior storage
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Access {
    Shared,
    Replaceable,
}

use Access::{Replaceable, Shared};

impl<'tcx> Walker<'tcx> {
    /// Accounts for dropping a value, replacing a field and clearing borrowed storage
    pub fn recipient_drops(&self, context: Context, value: Ty<'tcx>) -> Links<'tcx> {
        let tcx = self.tcx;
        let env = self.env(context);
        let mut links = Vec::new();
        let mut pending = vec![(value, Replaceable)];
        let mut seen = HashSet::new();
        while let Some((ty, access)) = pending.pop() {
            if !seen.insert((ty, access)) {
                continue;
            }
            // a recursive type can change its arguments at every indirection
            if !tcx.recursion_limit().value_within_limit(seen.len())
                || ty.walk().nth(1024).is_some()
            {
                links.push(missing(format!("borrowed storage in {value}")));
                break;
            }
            // an erased pointee cannot be overwritten. A box holding it can be
            if matches!(ty.kind(), ty::Dynamic(..)) {
                continue;
            }
            if access == Replaceable && ty.needs_drop(tcx, env) {
                links.push((EdgeKind::Drop, self.resolve_glue(context, ty)));
            }
            match *ty.kind() {
                ty::Ref(_, target, mutability) => {
                    pending.push((target, if mutability.is_mut() { access } else { Shared }));
                }
                ty::RawPtr(target, mutability) => {
                    // a guard may store its exclusive borrow in a non-null pointer
                    pending.push((
                        target,
                        if mutability.is_mut() {
                            Replaceable
                        } else {
                            access
                        },
                    ));
                }
                ty::Pat(inner, _) | ty::Array(inner, _) | ty::Slice(inner) => {
                    pending.push((inner, access));
                }
                ty::Tuple(fields) => pending.extend(fields.iter().map(|field| (field, access))),
                ty::Closure(_, args) => {
                    pending.extend(args.as_closure().upvar_tys().iter().map(|ty| (ty, access)))
                }
                ty::Adt(adt, args) => {
                    let access = if adt.is_unsafe_cell() {
                        Replaceable
                    } else {
                        access
                    };
                    // an erased allocation can carry its element type only in a marker
                    if adt.is_phantom_data() {
                        pending.push((args.type_at(0), access));
                    }
                    for field in adt.all_fields() {
                        match tcx.try_normalize_erasing_regions(env, field.ty(tcx, args)) {
                            Ok(field) => pending.push((field, access)),
                            Err(_) => links.push(missing(format!("field of {ty}"))),
                        }
                    }
                }
                // parameters have caller drops. Pointers to code have no replaceable fields
                ty::Param(_)
                | ty::FnDef(..)
                | ty::FnPtr(..)
                | ty::Str
                | ty::Never
                | ty::Dynamic(..)
                | ty::Bool
                | ty::Char
                | ty::Int(_)
                | ty::Uint(_)
                | ty::Float(_) => {}
                ty::Alias(..)
                    if matches!(context, Context::Generic(root)
                    if self.callers[&root].projection(tcx, env, ty).is_some()) => {}
                ty::Foreign(..)
                | ty::UnsafeBinder(..)
                | ty::Coroutine(..)
                | ty::CoroutineClosure(..)
                | ty::CoroutineWitness(..)
                | ty::Alias(..)
                | ty::Bound(..)
                | ty::Placeholder(..)
                | ty::Infer(..)
                | ty::Error(..) => links.push(missing(format!("borrowed storage of {ty}"))),
            }
        }
        links
    }
}
