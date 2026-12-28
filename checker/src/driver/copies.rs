//! Logical operations at the call boundary, independent of the service rules

#[path = "copies/bodies.rs"]
pub(super) mod bodies;
#[path = "copies/collections.rs"]
pub(super) mod collections;

use std::{
    collections::{HashMap, HashSet},
    num::NonZeroUsize,
    ops::Range,
};

use collections::Decision;

use bloodlust_checker::{
    bounds::{Block, Body, End, Event, Fact, Metric},
    graph::{NodeId, SourceLocation, UnknownReason},
    quantities::Movement,
};
use rustc_hir::def::DefKind;
use rustc_middle::{
    mir::{self, BasicBlock, NonDivergingIntrinsic, SourceInfo, StatementKind},
    ty::Instance,
};
use rustc_span::def_id::DefId;

use super::{
    rules::{RuleBook, RuleMatch},
    walk::Walker,
};

enum Review {
    Follow,
    Resize,
    Formatting,
    Missing,
}

/// Closed list of reviewed summaries. A new service rule conveys no evidence about copies
fn review(rule: &RuleMatch) -> Review {
    match rule.id.as_str() {
        // the initializer, user callback and any displaced value have their own edges
        "tls::register" if !rule.may_allocate => Review::Follow,
        "tls::local-key" => Review::Follow,
        // these container rules are partial. Follow the actual allocator and element code
        "support::zero-sized"
        | "alloc::vec-with-capacity"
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
        | "support::cpu-features"
        // the Linux seed fills fresh storage from the operating system
        | "fs::hash-seed"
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
pub(super) fn record_rule(rule: &RuleMatch, events: &mut Vec<Event>, at_leaf: bool) {
    match review(rule) {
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
    match walker.rules.trusted_key(method).as_deref() {
        Some(
            "core::alloc::Allocator::allocate"
            | "core::alloc::Allocator::allocate_zeroed"
            | "core::alloc::Allocator::deallocate"
            | "core::alloc::global::GlobalAlloc::alloc"
            | "core::alloc::global::GlobalAlloc::alloc_zeroed"
            | "core::alloc::global::GlobalAlloc::dealloc",
        ) => false,
        // grow, grow_zeroed, shrink, realloc and any new allocator method may move live data
        Some(key) => {
            key.starts_with("core::alloc::Allocator::")
                || key.starts_with("core::alloc::global::GlobalAlloc::")
        }
        None => false,
    }
}

enum Transfer {
    Follow,
    Charge(Movement),
    Collect(NonZeroUsize),
    Unreviewed,
}

fn pointer_wrapper(key: &str) -> bool {
    matches!(
        key,
        "core::ptr::copy"
            | "core::ptr::copy_nonoverlapping"
            | "core::ptr::const_ptr::_::copy_to"
            | "core::ptr::const_ptr::_::copy_to_nonoverlapping"
            | "core::ptr::mut_ptr::_::copy_from"
            | "core::ptr::mut_ptr::_::copy_from_nonoverlapping"
            | "core::ptr::mut_ptr::_::copy_to"
            | "core::ptr::mut_ptr::_::copy_to_nonoverlapping"
    )
}

fn raw_transfer(caller: Option<&str>) -> Transfer {
    match caller {
        None => Transfer::Charge(Movement::Copy { buffer: "raw buffer".into() }),
        // the public operation above the forwarding or specialization layer owns the charge
        Some(name) if pointer_wrapper(name) => Transfer::Follow,
        Some("core::slice::copy_from_slice_impl"
            | "core::slice::[]::copy_within"
            | "<_ as alloc::slice::[]::to_vec_in::ConvertVec>::to_vec"
            | "<_ as core::clone::uninit::CopySpec>::clone_one"
            | "<alloc::vec::Vec as alloc::vec::ExtendFromWithinSpec>::spec_extend_from_within"
            | "alloc::vec::Vec::append_elements_unreserved"
            // shifts and allocator transfers consume the previous contents
            | "alloc::collections::vec_deque::VecDeque::copy"
            | "alloc::collections::vec_deque::VecDeque::copy_nonoverlapping"
            | "core::slice::rotate::ptr_rotate_memmove"
            // specialization for borrowed input is charged at Extend, append consumes its source
            | "alloc::collections::vec_deque::VecDeque::copy_slice"
            | "alloc::collections::vec_deque::VecDeque::copy_slice_reversed::copy_nonoverlapping_reversed"
            | "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::SpecExtendFromWithin>::spec_extend_from_within"
            | "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::SpecExtendFromWithin>::spec_prepend_from_within"
            | "core::alloc::Allocator::grow"
            | "core::alloc::Allocator::shrink") => Transfer::Follow,
        // these methods can each be called without the usual public wrapper
        Some("alloc::vec::Vec::insert_mut"
            | "alloc::vec::Vec::try_remove"
            | "<<alloc::vec::drain::Drain as core::ops::drop::Drop>::drop::DropGuard as core::ops::drop::Drop>::drop") =>
            Transfer::Charge(Movement::Relocation),
        // the stable sort permutes one slice. Scratch holds the other half of the
        // move, and a panic guard closes any remaining gap. Tree nodes consume the
        // old range when moving keys and values into position
        Some("core::slice::sort::shared::smallsort::small_sort_general_with_scratch"
            | "core::slice::sort::shared::smallsort::small_sort_network"
            | "core::slice::sort::shared::smallsort::swap_if_less"
            | "core::slice::sort::shared::smallsort::sort4_stable"
            | "core::slice::sort::shared::smallsort::insert_tail"
            | "core::slice::sort::shared::smallsort::merge_up"
            | "core::slice::sort::shared::smallsort::merge_down"
            | "core::slice::sort::shared::smallsort::bidirectional_merge"
            | "<core::slice::sort::shared::smallsort::CopyOnDrop as core::ops::drop::Drop>::drop"
            | "core::slice::sort::stable::merge::merge"
            | "core::slice::sort::stable::merge::MergeState::merge_up"
            | "core::slice::sort::stable::merge::MergeState::merge_down"
            | "<core::slice::sort::stable::merge::MergeState as core::ops::drop::Drop>::drop"
            | "core::slice::sort::stable::quicksort::stable_partition"
            | "core::slice::sort::stable::quicksort::PartitionState::partition_one"
            | "alloc::collections::btree::node::slice_insert"
            | "alloc::collections::btree::node::slice_remove"
            | "alloc::collections::btree::node::slice_shl"
            | "alloc::collections::btree::node::slice_shr"
            | "alloc::collections::btree::node::move_to_slice") =>
            Transfer::Charge(Movement::Relocation),
        // moving a heap element leaves a hole. Drop fills that hole from the saved value
        Some("alloc::collections::binary_heap::Hole::move_to"
            | "<alloc::collections::binary_heap::Hole as core::ops::drop::Drop>::drop") =>
            Transfer::Charge(Movement::Relocation),
        // the whole-table operation accounts for moving buckets or mirroring the tags
        Some("hashbrown::raw::RawTableInner::resize_inner"
            | "hashbrown::raw::RawTableInner::rehash_in_place"
            | "hashbrown::raw::RawTableInner::prepare_rehash_in_place") => Transfer::Follow,
        // writes one value into each new slot. The value is not a buffer, and the reserve
        // call before the loop owns the possible move
        Some("<alloc::vec::Vec as alloc::vec::spec_extend_with::SpecExtendWith>::spec_extend_with") => {
            Transfer::Follow
        }
        // these are unaligned loads into a single integer or SIMD register
        Some("core::core_arch::x86::sse2::_mm_loadu_si128"
            | "<core::hash::sip::Hasher as core::hash::Hasher>::write"
            | "core::hash::sip::u8to64_le") => Transfer::Follow,
        Some(_) => Transfer::Unreviewed,
    }
}

fn movement(caller: Option<&str>, key: &str, decision: Decision) -> Transfer {
    // do not charge a forwarding implementation twice. Element clones remain ordinary calls
    let buffer = match key {
        // the initialized prefix and remaining tail belong to a single clone_into or clone_from
        "core::slice::[]::clone_from_slice" | "alloc::vec::Vec::extend_from_slice"
            if caller == Some("<[] as alloc::slice::SpecCloneIntoVec>::clone_into") =>
        {
            return Transfer::Follow;
        }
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
        SLICE_OWNED if caller == Some(STR_OWNED) => return Transfer::Follow,
        VEC_CLONE if caller == Some(STRING_CLONE) => return Transfer::Follow,
        "alloc::collections::vec_deque::VecDeque::prepend_from_within"
        | "alloc::collections::vec_deque::VecDeque::extend_from_within" => "VecDeque",
        "alloc::vec::Vec::try_extend_from_slice_of_bytes" => "slice",
        "hashbrown::raw::RawTableInner::prepare_rehash_in_place" => "table control bytes",
        "hashbrown::raw::RawTableInner::rehash_in_place"
        | "hashbrown::raw::RawTableInner::resize_inner"
        | "alloc::collections::vec_deque::VecDeque::copy"
        | "alloc::collections::vec_deque::VecDeque::copy_nonoverlapping"
        | "core::slice::rotate::ptr_rotate_memmove"
        | "alloc::string::String::insert"
        | "alloc::string::String::remove"
        | "alloc::string::String::drain" => return Transfer::Charge(Movement::Relocation),
        "core::intrinsics::copy"
        | "core::intrinsics::copy_nonoverlapping"
        | "core::intrinsics::volatile_copy_memory"
        | "core::intrinsics::volatile_copy_nonoverlapping_memory" => return raw_transfer(caller),
        _ if pointer_wrapper(key) => return raw_transfer(caller),
        _ => match decision {
            Decision::Follow => return Transfer::Follow,
            Decision::Unknown => return Transfer::Unreviewed,
            Decision::Duplicate(buffer) => buffer,
            Decision::Collect(destinations) => {
                // these implementations pass the same elements to the next collection layer
                if matches!(
                    caller,
                    Some(
                        "<alloc::collections::linked_list::LinkedList as core::clone::Clone>::clone"
                            | "<alloc::collections::linked_list::LinkedList as core::clone::Clone>::clone_from"
                            | "<alloc::collections::vec_deque::VecDeque as core::clone::Clone>::clone"
                            | "<alloc::collections::vec_deque::VecDeque as core::clone::Clone>::clone_from"
                    )
                ) {
                    return Transfer::Follow;
                }
                return Transfer::Collect(destinations);
            }
        },
    };
    Transfer::Charge(Movement::Copy {
        buffer: buffer.to_owned(),
    })
}

fn charge(
    current: &mut Block,
    operations: &mut Vec<Operation>,
    transfer: Transfer,
    name: &str,
    site: Option<SourceLocation>,
) {
    let movement = match transfer {
        Transfer::Charge(movement) => movement,
        Transfer::Collect(destinations) => {
            // one call site can fill several buffers. Report the site once
            current
                .events
                .extend((1..destinations.get()).map(|_| Event::Count(Metric::Copy)));
            Movement::Copy {
                buffer: "borrowed elements".into(),
            }
        }
        Transfer::Follow => return,
        Transfer::Unreviewed => {
            for metric in [Metric::Copy, Metric::Relocation] {
                current.events.push(Event::Unknown(
                    Fact::Count(metric),
                    UnknownReason::OpaqueDependency,
                ));
            }
            return;
        }
    };
    current.events.push(Event::Count(match movement {
        Movement::Copy { .. } => Metric::Copy,
        Movement::Relocation => Metric::Relocation,
    }));
    operations.push(Operation {
        movement,
        name: name.to_owned(),
        site,
    });
}

pub(super) fn record<'tcx>(
    walker: &Walker<'tcx>,
    function: NodeId,
    mir: &mir::Body<'tcx>,
    body: &mut Body,
    owner: Instance<'tcx>,
    env: rustc_middle::ty::TypingEnv<'tcx>,
    choices: HashMap<BasicBlock, Range<usize>>,
) -> Vec<Operation> {
    let mut operations = vec![];
    let (original, extra) = body.blocks.split_at_mut(mir.basic_blocks.len());
    let caller = walker.input.key(function);
    let mut observed = HashSet::new();
    // an inlined continuation can have a lower block number than its predecessor
    for (bb, data) in mir::traversal::reverse_postorder(mir) {
        let current = &mut original[bb.as_usize()];
        let callee = match current.end {
            End::Call { callee, .. } => Some(callee),
            _ => None,
        };
        let mut add =
            |transfer, name: &str, site| charge(current, &mut operations, transfer, name, site);
        if bb.as_usize() == 0 && custom_resize(walker, mir.source.def_id()) {
            add(
                Transfer::Charge(Movement::Relocation),
                "allocator resize",
                walker.location(mir.span),
            );
        }
        // the sysroot already contains inlined calls. Count each scope on each path through it
        // a continuation with just one predecessor cannot start another invocation.
        // keep a charge at joins so that a back edge cannot bypass it
        let previous = match mir.basic_blocks.predecessors()[bb].as_slice() {
            [from] if *from != bb && bb.as_usize() != 0 => Some(*from),
            _ => None,
        };
        let mut alternatives = Vec::new();
        let mut inspect = |info: SourceInfo, intrinsic, terminator: bool| {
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
            let mut transfer_site = info.span;
            for (id, instance, span, key) in chain.iter().rev() {
                // an inlined pointer wrapper can span several precondition checks. Only the
                // intrinsic moves data, and its semantics come from the wrapper's caller
                if key.as_deref().is_some_and(pointer_wrapper) {
                    transfer_site = *span;
                    continue;
                }
                if observed.insert((bb, *id))
                    && !previous.is_some_and(|from| observed.contains(&(from, *id)))
                {
                    if custom_resize(walker, instance.def_id()) {
                        add(
                            Transfer::Charge(Movement::Relocation),
                            "allocator resize",
                            walker.location(*span),
                        );
                    } else if let Some(key) = key {
                        add(
                            movement(
                                outer,
                                key,
                                super::visit::instantiate(walker.tcx, env, owner, *instance)
                                    .map_or(Decision::Unknown, |resolved| {
                                        collections::classify(
                                            walker.tcx,
                                            env,
                                            &walker.rules,
                                            resolved,
                                            &walker.copy_inventory,
                                            key,
                                        )
                                    }),
                            ),
                            key,
                            walker.location(*span),
                        );
                    }
                }
                outer = key.as_deref();
            }
            if intrinsic {
                add(
                    raw_transfer(outer),
                    "ptr::copy_nonoverlapping",
                    walker.location(transfer_site),
                );
            }
            if terminator {
                if let Some(callee) = callee
                    && let Some((key, decision)) = walker.input.operation(callee)
                {
                    add(
                        movement(outer, key, decision),
                        key,
                        walker.location(transfer_site),
                    );
                }
                // a branch can be inside an inlined wrapper. Use that same
                // wrapper to interpret the transfer on each possible path
                if let Some(branches) = choices.get(&bb) {
                    for index in branches.clone() {
                        let branch = &mut extra[index - mir.basic_blocks.len()];
                        if let End::Call { callee, .. } = branch.end
                            && let Some((key, decision)) = walker.input.operation(callee)
                        {
                            charge(
                                branch,
                                &mut alternatives,
                                movement(outer, key, decision),
                                key,
                                walker.location(transfer_site),
                            );
                        }
                    }
                }
            }
        };
        for statement in &data.statements {
            let copy = matches!(&statement.kind,StatementKind::Intrinsic(op) if matches!(**op,NonDivergingIntrinsic::CopyNonOverlapping(_)));
            inspect(statement.source_info, copy, false);
        }
        inspect(data.terminator().source_info, false, true);
        operations.extend(alternatives);
    }
    operations
}
