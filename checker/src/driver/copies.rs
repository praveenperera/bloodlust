//! Logical operations at the call boundary, independent of the service rules

use std::collections::HashSet;

use bloodlust_checker::{
    bounds::{Body, End, Event, Fact, Metric},
    graph::{NodeId, SourceLocation, UnknownReason},
    policy::RuleId,
    quantities::Movement,
};
use rustc_hir::def::DefKind;
use rustc_middle::{
    mir::{self, NonDivergingIntrinsic, SourceInfo, StatementKind},
    ty::{self, Instance},
};
use rustc_span::def_id::DefId;

use super::{rules::RuleBook, walk::Walker};

enum Review {
    Follow,
    Resize,
    Formatting,
    Missing,
}

/// Closed list of reviewed summaries. A new service rule conveys no evidence about copies
fn review(id: &RuleId) -> Review {
    match id.as_str() {
        // these container rules are partial. Follow the actual allocator and element code
        "alloc::vec-with-capacity"
        | "alloc::vec-push"
        | "alloc::vec-reserve"
        | "alloc::vec-extend"
        | "alloc::raw-vec-grow"
        | "alloc::raw-vec-allocate"
        | "alloc::string-grow"
        | "alloc::string-with-capacity"
        | "alloc::slice-to-vec" => Review::Follow,
        // the allocator can move a live region even when the caller keeps the same handle
        "alloc::global-grow"
        | "alloc::global-realloc"
        | "alloc::global-shrink"
        | "alloc::system-grow"
        | "alloc::system-realloc" => Review::Resize,
        // these primitives create empty storage or release it. Raw copies are charged at the caller
        "alloc::global-alloc"
        | "alloc::global-alloc-zeroed"
        | "alloc::system-alloc"
        | "alloc::system-alloc-zeroed"
        | "alloc::box-new"
        | "alloc::string-clone"
        | "support::deallocate"
        | "support::memory-intrinsic"
        | "support::storage-exhaustion"
        | "support::panic-machinery"
        | "support::process-termination"
        | "meter::enter-budget"
        | "meter::budget-guard-drop"
        | "support::text-scan"
        | "support::number-text"
        | "support::integer-arithmetic"
        | "support::time-arithmetic"
        | "support::error-kind"
        | "support::lock"
        | "clock::instant-now"
        | "clock::instant-elapsed"
        | "clock::system-time-now"
        | "clock::system-time-elapsed"
        | "format::argument"
        | "fs::handle-drop"
        | "net::handle-drop"
        | "stdio::handle-drop"
        | "process::pipe-drop" => Review::Follow,
        // formatting is not duplication. An opaque sink can grow arbitrarily
        "alloc::format" | "alloc::string-format" => Review::Formatting,
        _ => Review::Missing,
    }
}

/// Only complete rulings replace the allocator implementation. An observation at a call
/// can also come from a partial rule whose body was inlined into its caller
pub(super) fn record_rule(id: &RuleId, events: &mut Vec<Event>, at_leaf: bool) {
    match review(id) {
        Review::Resize if at_leaf => events.push(Event::Count(Metric::Relocation)),
        Review::Follow | Review::Resize => {}
        Review::Formatting => {
            events.push(Event::Unknown(
                Fact::Count(Metric::Relocation),
                UnknownReason::OpaqueDependency,
            ));
        }
        Review::Missing => {
            for metric in [Metric::Copy, Metric::Relocation] {
                events.push(Event::Unknown(
                    Fact::Count(metric),
                    UnknownReason::OpaqueDependency,
                ));
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct Operation {
    pub(super) movement: Movement,
    pub(super) name: String,
    pub(super) site: Option<SourceLocation>,
}

const VEC_CLONE: &str = "<alloc::vec::Vec as core::clone::Clone>::clone";
pub(super) const STRING_CLONE: &str = "<alloc::string::String as core::clone::Clone>::clone";
pub(super) const BOX_CLONE: &str = "<alloc::boxed::Box as core::clone::Clone>::clone";
const STR_OWNED: &str = "<str as alloc::borrow::ToOwned>::to_owned";
const SLICE_OWNED: &str = "<[] as alloc::borrow::ToOwned>::to_owned";
const TO_VEC: &str = "alloc::slice::[]::to_vec";
const PUSH_STR: &str = "alloc::string::String::push_str";

pub(super) fn boxed_slice(book: &RuleBook<'_>, instance: Instance<'_>) -> bool {
    let Some(id) = book.impl_receiver(instance.def_id()) else {
        return false;
    };
    matches!(id.kind(), ty::Adt(_, args) if matches!(args.type_at(0).kind(),ty::Slice(_) | ty::Str))
}

/// Growth on custom storage can move contents without a heap request
fn custom_resize(walker: &Walker<'_>, id: DefId) -> bool {
    if walker.tcx.def_kind(id) != DefKind::AssocFn {
        return false;
    }
    let method = walker.tcx.trait_item_of(id).unwrap_or(id);
    if method != id && walker.rules.trusted_key(id).is_some() {
        // library wrappers call the underlying allocator. Global and System have primitive rules
        return false;
    }
    matches!(
        walker.rules.trusted_key(method).as_deref(),
        Some(
            "core::alloc::Allocator::grow"
                | "core::alloc::Allocator::grow_zeroed"
                | "core::alloc::Allocator::shrink"
        )
    )
}

fn movement(caller: Option<&str>, key: &str, boxed: bool) -> Option<Movement> {
    // do not charge a forwarding implementation twice. Element clones remain ordinary calls
    let buffer = match key {
        "core::slice::[]::copy_from_slice"
        | "core::slice::[]::clone_from_slice"
        | "core::slice::[]::copy_within" => "slice",
        "alloc::vec::Vec::extend_from_slice" if caller != Some(PUSH_STR) => "slice",
        "alloc::vec::Vec::extend_from_within" => "Vec",
        PUSH_STR if caller != Some("alloc::string::String::push") => "str",
        TO_VEC if caller != Some(SLICE_OWNED) => "slice",
        "alloc::slice::[]::to_vec_in"
            if !matches!(caller, Some(TO_VEC | VEC_CLONE | BOX_CLONE)) =>
        {
            "slice"
        }
        SLICE_OWNED if caller != Some(STR_OWNED) => "slice",
        STR_OWNED => "str",
        STRING_CLONE => "String",
        VEC_CLONE if caller != Some(STRING_CLONE) => "Vec",
        BOX_CLONE if boxed => "boxed slice",
        "alloc::vec::Vec::insert"
        | "alloc::vec::Vec::remove"
        | "alloc::vec::Vec::drain"
        | "alloc::string::String::insert"
        | "alloc::string::String::remove"
        | "alloc::string::String::drain" => return Some(Movement::Relocation),
        _ if caller.is_none()
            && (matches!(
                key,
                "core::intrinsics::copy"
                    | "core::intrinsics::copy_nonoverlapping"
                    | "core::ptr::copy"
                    | "core::ptr::copy_nonoverlapping"
                    | "core::intrinsics::volatile_copy_memory"
                    | "core::intrinsics::volatile_copy_nonoverlapping_memory"
            ) || key.starts_with("core::ptr::")
                && matches!(
                    key.rsplit("::").next()?,
                    "copy_to" | "copy_from" | "copy_to_nonoverlapping" | "copy_from_nonoverlapping"
                )) =>
        {
            "raw buffer"
        }
        _ => return None,
    };
    Some(Movement::Copy {
        buffer: buffer.to_owned(),
    })
}

pub(super) fn record<'tcx>(
    walker: &Walker<'tcx>,
    function: NodeId,
    mir: &mir::Body<'tcx>,
    body: &mut Body,
) -> Vec<Operation> {
    let mut operations = vec![];
    let caller = walker.input.key(function);
    let mut observed = HashSet::new();
    for (bb, data) in mir.basic_blocks.iter_enumerated() {
        let current = &mut body.blocks[bb.as_usize()];
        let mut add = |movement, name: &str, site| {
            current.events.push(Event::Count(match movement {
                Movement::Copy { .. } => Metric::Copy,
                Movement::Relocation => Metric::Relocation,
            }));
            operations.push(Operation {
                movement,
                name: name.to_owned(),
                site,
            });
        };
        if bb.as_usize() == 0 && custom_resize(walker, mir.source.def_id()) {
            add(
                Movement::Relocation,
                "allocator resize",
                walker.locate(mir.span),
            );
        }
        // the sysroot already contains inlined calls. Count each scope on each path through it
        // a continuation with just one predecessor cannot start another invocation.
        // keep a charge at joins so that a back edge cannot bypass it
        let previous = match mir.basic_blocks.predecessors()[bb].as_slice() {
            [from] if *from != bb && bb.as_usize() != 0 => Some(*from),
            _ => None,
        };
        let mut inspect = |info: SourceInfo, intrinsic, callee| {
            let mut chain = Vec::new();
            let mut scope = Some(info.scope);
            while let Some(id) = scope {
                let data = &mir.source_scopes[id];
                if let Some((instance, span)) = data.inlined {
                    chain.push((
                        id,
                        instance,
                        span,
                        walker.rules.trusted_key(instance.def_id()),
                    ));
                }
                scope = data.inlined_parent_scope.or(data.parent_scope);
            }
            let mut outer = caller;
            for (id, instance, span, key) in chain.iter().rev() {
                if observed.insert((bb, *id))
                    && !previous.is_some_and(|from| observed.contains(&(from, *id)))
                {
                    if custom_resize(walker, instance.def_id()) {
                        add(
                            Movement::Relocation,
                            "allocator resize",
                            walker.locate(*span),
                        );
                    } else if let Some(key) = key
                        && let Some(op) = movement(
                            outer,
                            key,
                            key == BOX_CLONE && boxed_slice(&walker.rules, *instance),
                        )
                    {
                        add(op, key, walker.locate(*span));
                    }
                }
                outer = key.as_deref();
            }
            if intrinsic && outer.is_none() {
                add(
                    Movement::Copy {
                        buffer: "raw buffer".into(),
                    },
                    "ptr::copy_nonoverlapping",
                    walker.locate(info.span),
                );
            }
            if let Some(callee) = callee
                && let Some(key) = walker.input.key(callee)
                && let Some(op) = movement(outer, key, walker.input.boxed.contains(&callee))
            {
                add(op, key, walker.locate(info.span));
            }
        };
        for statement in &data.statements {
            let copy = matches!(&statement.kind,StatementKind::Intrinsic(op) if matches!(**op,NonDivergingIntrinsic::CopyNonOverlapping(_)));
            inspect(statement.source_info, copy, None);
        }
        let callee = match current.end {
            End::Call { callee, .. } => Some(callee),
            _ => None,
        };
        inspect(data.terminator().source_info, false, callee);
    }
    operations
}
