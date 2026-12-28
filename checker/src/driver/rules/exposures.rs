//! Library functions that show a source of variation to themselves and not to their caller
//!
//! A slice iterator compares two addresses to find its end, and a sort copies bytes. Each entry
//! names one function and exactly what its body does. Another exposure in the same function, or
//! the same exposure in another function, stays a finding

use bloodlust_checker::graph::Variation;
use rustc_hir::def::DefKind;
use rustc_middle::ty::{Instance, InstanceKind, Ty, TypingEnv};

use super::{Origin, RuleBook};

/// Something that an operation shows beyond the values of its inputs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(in crate::driver) enum Exposure {
    /// The address of a pointer, as a number
    Address,
    /// Which of two addresses is larger, or whether they are equal
    Order,
    /// The storage of a value under another type
    Bytes,
    /// A pointer that can leave its field without a change of type
    Field,
    /// The bits of a new floating point number
    Float,
    /// Memory that a call before this one, or another thread, can change
    Shared,
    /// That an allocator had no storage, although the call goes on
    Failure,
    /// Where a hash table put its entries
    Table,
    /// A compiler operation with an open result
    Intrinsic,
}

impl Exposure {
    const ALL: [Self; 9] = [
        Self::Address,
        Self::Order,
        Self::Bytes,
        Self::Field,
        Self::Float,
        Self::Shared,
        Self::Failure,
        Self::Table,
        Self::Intrinsic,
    ];
}

/// Set of exposures that somebody accounts for
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(in crate::driver) struct Exposures(u16);

impl Exposures {
    pub(in crate::driver) const fn contains(self, exposure: Exposure) -> bool {
        self.0 & (1 << exposure as u8) != 0
    }

    /// Removes every exposure that a caller does not keep to itself
    pub(in crate::driver) fn kept_by(self, keeps: impl Fn(Exposure) -> bool) -> Self {
        Exposure::ALL
            .into_iter()
            .filter(|exposure| self.contains(*exposure) && keeps(*exposure))
            .collect()
    }
}

/// Returns every path that a review names, for the test of their spelling
#[cfg(test)]
pub(super) fn reviewed_paths() -> impl Iterator<Item = &'static str> {
    KEEPS
        .iter()
        .chain(PASSES_ON)
        .map(|(name, _)| *name)
        .chain(STORAGE_REPORTS.iter().copied())
        .chain(RAW_EXCHANGE.iter().copied())
        .chain(ERASED_STORAGE.iter().copied())
        .chain(STORAGE_ERRORS.iter().copied())
}

impl FromIterator<Exposure> for Exposures {
    fn from_iter<I: IntoIterator<Item = Exposure>>(exposures: I) -> Self {
        Self(
            exposures
                .into_iter()
                .fold(0, |set, exposure| set | 1 << exposure as u8),
        )
    }
}

/// What one function around a statement does with an exposure
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::driver) enum Frame {
    /// Reviewed, its result depends only on its inputs
    Keeps,
    /// A small function whose result is the exposure, so its caller decides
    PassesOn,
    /// Nobody reviewed it, or it shows the exposure to everyone
    Shows,
}

const ADDRESS: &[Exposure] = &[Exposure::Address];
const ORDER: &[Exposure] = &[Exposure::Order];
const BYTES: &[Exposure] = &[Exposure::Bytes];
const INTRINSIC: &[Exposure] = &[Exposure::Intrinsic];
const SHARED: &[Exposure] = &[Exposure::Shared];
const FAILURE: &[Exposure] = &[Exposure::Failure];
const FIELD: &[Exposure] = &[Exposure::Field];

/// A position in a sequence, or how many elements without a size are left, kept as an address
const POSITION: &[Exposure] = &[Exposure::Address, Exposure::Order, Exposure::Bytes];

// expand to exact paths so the binding test checks each spelling against the sysroot
macro_rules! reviews {
    ($($exposures:expr => { $($owner:literal: $($name:ident),+;)+ })+) => {
        &[$($($((concat!($owner, "::", stringify!($name)), $exposures),)+)+)+]
    }
}

/// Functions with a review of their exact body, including its closures
///
/// None of them compares two elements itself. They use the function of the caller for that, or a
/// trait method, and both get their own review
const KEEPS: &[(&str, &[Exposure])] = reviews! {
    FIELD => {
        // moves one field, or one element of the field, under its own type
        "<alloc::collections::binary_heap::Hole as core::ops::drop::Drop>": drop;
        "<alloc::collections::btree::map::BTreeMap as core::clone::Clone>::clone": clone_subtree;
        "alloc::collections::btree::navigate::LazyLeafRange": init_front, init_back;
        "alloc::collections::btree::node::InternalNode": new;
        "alloc::collections::btree::node::NodeRef": into_key_val_mut_at;
        "alloc::raw_vec::RawVec": into_box;
        "alloc::rcs::rc::Rc": try_unwrap;
        "alloc::vec::Vec": into_boxed_slice;
        "<alloc::vec::Vec as core::iter::traits::collect::IntoIterator>": into_iter;
        // access to the end pointer or the count of zero-size elements
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::iterator::Iterator>": next, size_hint, fold;
        "core::slice::iter::Iter": post_inc_start, pre_dec_end;
        "<core::slice::iter::Iter as core::iter::traits::iterator::Iterator>": nth;
        // the pointer stays in its field, including when put in a borrow guard
        "core::cell::Cell": get, replace;
        "core::cell::RefCell": try_borrow, try_borrow_mut;
        // the atomic field has its own shared-storage finding except under unique access
        "core::sync::atomic::Atomic": as_ptr, get_mut, load;
        "hashbrown::raw::RawTable": into_allocation;
        "core::mem::maybe_uninit::MaybeUninit": assume_init_drop;
        "std::sync::once_lock::OnceLock": get_unchecked;
        "std::sync::poison::rwlock::RwLockReadGuard": new;
        "<std::sync::poison::mutex::MutexGuard as core::ops::deref::Deref>": deref;
    }
    FAILURE => {
        // refusal goes to handle_error or handle_alloc_error, never to the caller
        "alloc::raw_vec::RawVecInner": with_capacity, with_capacity_in, with_capacity_zeroed_in, grow_one, reserve_exact, shrink_to_fit;
        "alloc::raw_vec::RawVecInner::reserve": do_reserve_and_handle;
        "alloc::boxed::Box": new_uninit_in, clone_from_ref_in;
        "alloc::vec::in_place_collect": from_iter_in_place;
        "alloc::rcs::rc::Rc": allocate_for_layout, allocate_for_slice;
        // the closure maps AllocError to TryReserveError, which the caller still sees
        "alloc::raw_vec::RawVecInner": finish_grow;
        // only updates the cursor and peak, whose queries have their own findings
        "bloodlust::scratch::Scratch": reset, retreat, return_from_ancestors;
        "<bloodlust::scratch::Scratch as core::ops::drop::Drop>": drop;
    }
    // both ends are in one sequence, so their distance is a number of elements
    POSITION => {
        "<core::slice::iter::Iter as core::iter::traits::double_ended::DoubleEndedIterator>":
            advance_back_by, next_back, nth_back;
        "<core::slice::iter::Iter as core::iter::traits::exact_size::ExactSizeIterator>":
            is_empty, len;
        "<core::slice::iter::Iter as core::iter::traits::iterator::Iterator>":
            advance_by, count, fold, next, next_chunk, nth, position, rposition, size_hint;
        "core::slice::iter::Iter": make_slice, post_inc_start, pre_dec_end;
        "<core::slice::iter::IterMut as core::iter::traits::double_ended::DoubleEndedIterator>":
            advance_back_by, next_back, nth_back;
        "<core::slice::iter::IterMut as core::iter::traits::exact_size::ExactSizeIterator>":
            is_empty, len;
        "<core::slice::iter::IterMut as core::iter::traits::iterator::Iterator>":
            advance_by, count, fold, next, next_chunk, nth, position, rposition, size_hint;
        "core::slice::iter::IterMut": into_slice, make_slice, post_inc_start, pre_dec_end;
        "<&core::array::drain::Drain as core::ops::function::FnMut>": call_mut;
        "<core::array::drain::Drain as core::ops::drop::Drop>": drop;
        "<alloc::vec::Vec as core::iter::traits::collect::IntoIterator>": into_iter;
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::double_ended::DoubleEndedIterator>":
            advance_back_by, next_back;
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::exact_size::ExactSizeIterator>":
            is_empty;
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::iterator::Iterator>":
            advance_by, fold, next, size_hint, try_fold;
    }
    // a vector counts elements without a size by moving a pointer that way
    INTRINSIC => {
        "<alloc::vec::Vec as core::iter::traits::collect::IntoIterator>": into_iter;
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::double_ended::DoubleEndedIterator>":
            advance_back_by, next_back;
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::iterator::Iterator>":
            advance_by, fold, next, try_fold;
    }
    // a sort, a search and the edges of a tree compare places in one object
    ORDER => {
        "core::slice::sort::shared::smallsort":
            bidirectional_merge, insert_tail, insertion_sort_shift_left, small_sort_network;
        "core::slice::sort::stable::merge::MergeState": merge_down, merge_up;
        "core::slice::sort::stable::quicksort": stable_partition;
        "core::slice::sort::unstable::quicksort":
            partition_hoare_branchy_cyclic, partition_lomuto_branchless_cyclic;
        "core::str::pattern": small_slice_eq;
        "alloc::collections::btree::node::NodeRef": eq;
    }
    INTRINSIC => {
        // the merge walks one element past both ends
        "core::slice::sort::shared::smallsort": bidirectional_merge, merge_down;
        // only types without padding and pointers get here, and only the sign of the result counts
        "<_ as core::array::equality::SpecArrayEq>": spec_eq;
        "<_ as core::slice::cmp::SliceOrd>": compare;
        "<_ as core::slice::cmp::SlicePartialEq>": equal_same_length;
        // the compiler picks one of two ways to write the same value
        "<[] as core::slice::specialize::SpecFill>": spec_fill;
    }
    // the caller owns the storage, so no other thread can reach an atomic in it
    SHARED => {
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::iterator::Iterator>": next;
        "alloc::vec::Vec": pop, as_mut_slice;
        "<alloc::vec::into_iter::IntoIter as core::ops::drop::Drop>": drop;
        "<alloc::vec::Vec as core::ops::drop::Drop>": drop;
        "core::cell::Cell": replace, swap;
        "core::mem": replace, swap;
        "core::sync::atomic::Atomic": get_mut;
    }
    BYTES => {
        // elements move through storage that may be empty, and no byte is read as a number
        "core::ptr::swap_nonoverlapping": runtime;
        "core::slice::rotate": ptr_rotate, ptr_rotate_memmove;
        "core::slice::sort::stable::AlignedStorage": as_uninit_slice_mut;
        // these build or give up an atomic that the caller owns. A shared one from a pointer is
        // judged where it is read
        "core::sync::atomic::Atomic":
            from_mut, from_mut_slice, from_ptr, get_mut_slice, into_inner, new;
        // the storage of a collection holds only elements of its own type. It loses that type for
        // the allocator, whose implementation is judged where it is called
        "<alloc::boxed::Box as core::clone::Clone>": clone;
        "<alloc::boxed::Box as core::ops::drop::Drop>": drop;
        "alloc::boxed::Box": assume_init, new, try_new_uninit_in;
        "alloc::collections::vec_deque::VecDeque":
            buffer_range, buffer_read, copy, copy_nonoverlapping, ptr;
        "alloc::raw_vec::RawVec": from_nonnull_in, from_raw_parts_in;
        "alloc::raw_vec::RawVecInner": non_null, ptr;
        "alloc::vec::Vec": as_ptr;
        "<alloc::vec::drain::Drain as core::ops::drop::Drop>": drop;
        // the height of a tree says whether a node has children
        "alloc::collections::btree::node::BalancingContext": do_merge;
        "alloc::collections::btree::node::Handle": correct_parent_link;
        "alloc::collections::btree::node::NodeRef":
            as_internal_ptr, deallocate_and_ascend, from_internal, from_new_internal,
            pop_internal_level;
        // the value lies behind its counts
        "<alloc::rcs::rc::Rc as core::convert::From>": from;
        "<alloc::rcs::rc::UniqueRcUninit as core::ops::drop::Drop>": drop;
        "<alloc::rcs::rc::Weak as core::ops::drop::Drop>": drop;
        "alloc::rcs::rc::Rc":
            allocate_for_slice, allocate_for_slice_in, clone_from_ref_in, from_box_in,
            from_iter_exact, from_raw_in, make_mut, new_cyclic_in;
        "alloc::rcs::rc::UniqueRcUninit": data_ptr;
        "alloc::rcs::rc::Weak": as_ptr;
        // the type is checked first
        "core::any::_": downcast_unchecked_ref;
        "core::ptr::const_ptr::_": is_null;
    }
    ADDRESS => {
        // a type identifier is a hash in the shape of two pointers
        "core::intrinsics::reflection": type_id_eq;
        // no object has the address zero, and a `Weak` without a value has a fixed one
        "core::ptr::const_ptr::_::is_null": runtime;
        "alloc::rcs::rc": is_dangling;
        // the place of a block depends on the address of the buffer. That shows in the counts and
        // in a failure, which are judged where user code asks for them
        "<bloodlust::scratch::Scratch as core::ops::drop::Drop>": drop;
        "bloodlust::scratch::Scratch": enlarge, place, reduce, release_block;
    }
};

/// Functions that only move, compare or convert one pointer, or check a rule about it
const PASSES_ON: &[(&str, &[Exposure])] = reviews! {
    FIELD => {
        "core::cell::UnsafeCell": get;
        "core::mem::maybe_uninit::MaybeUninit": as_mut_ptr;
    }
    ADDRESS => {
        "core::num::nonzero::NonZero": new, new_unchecked;
        "core::ptr::const_ptr::_": addr, is_aligned, is_aligned_to;
        "core::ptr::const_ptr::_::offset": runtime_offset_nowrap;
        "core::ptr::const_ptr::_::offset::runtime_offset_nowrap": runtime;
        "core::ptr::mut_ptr::_": addr;
        "core::ptr::mut_ptr::_::offset": runtime_offset_nowrap;
        "core::ptr::mut_ptr::_::offset::runtime_offset_nowrap": runtime;
        "core::ptr::non_null::NonNull": addr;
        "core::ub_checks":
            maybe_is_aligned, maybe_is_aligned_and_not_null, maybe_is_nonoverlapping;
        "core::ub_checks::maybe_is_aligned": runtime;
        "core::ub_checks::maybe_is_nonoverlapping": runtime;
    }
    ORDER => {
        "<core::ptr::non_null::NonNull as core::cmp::PartialEq>": eq;
        "core::cmp::PartialEq": ne;
        "core::ptr::const_ptr::_::offset_from_unsigned": runtime_ptr_ge;
        "core::ptr::const_ptr::_::offset_from_unsigned::runtime_ptr_ge": runtime;
    }
    BYTES => {
        "alloc::boxed::BoxRaw": cast;
        "alloc::raw_vec::RawVecInner": from_raw_parts_in;
        "alloc::rcs::rc::Rc": from_ptr_in;
        "core::ptr::const_ptr::_":
            byte_add, byte_sub, cast, with_metadata_of, wrapping_byte_add, wrapping_byte_sub;
        "core::ptr::metadata": from_raw_parts;
        "core::ptr::mut_ptr::_":
            byte_add, byte_sub, cast, with_metadata_of, wrapping_byte_add, wrapping_byte_sub;
        "core::ptr::non_null::NonNull": as_ptr, cast, new_unchecked;
    }
    SHARED => {
        // the library ships with this inlined into the next one
        "core::cell::UnsafeCell": get;
        "core::sync::atomic::Atomic": as_ptr;
        // reading or dropping a whole value requires access to its storage
        "core::ptr": read, read_unaligned, drop_in_place;
        "core::ptr::const_ptr::_": read;
        "core::ptr::mut_ptr::_": read, drop_in_place;
        "core::ptr::non_null::NonNull": read;
    }
    INTRINSIC => {
        "core::ptr::const_ptr::_":
            wrapping_add, wrapping_byte_add, wrapping_byte_sub, wrapping_offset, wrapping_sub;
        "core::ptr::mut_ptr::_":
            wrapping_add, wrapping_byte_add, wrapping_byte_sub, wrapping_offset, wrapping_sub;
    }
};

/// Inlining can remove the raw borrow in replace, and the runtime swap works on bytes
const RAW_EXCHANGE: &[&str] = &["core::ptr::replace", "core::ptr::swap_nonoverlapping"];

/// Functions whose result says how much storage is left, apart from those with an error type
const STORAGE_REPORTS: &[&str] = &[
    "alloc::alloc::alloc",
    "alloc::alloc::alloc_zeroed",
    "alloc::alloc::realloc",
    "core::alloc::global::GlobalAlloc::alloc",
    "core::alloc::global::GlobalAlloc::alloc_zeroed",
    "core::alloc::global::GlobalAlloc::realloc",
    // an I/O error can stand for the failure
    "<core::io::error::Error as core::convert::From>::from",
    "bloodlust::scratch::Scratch::used",
    "bloodlust::scratch::Scratch::remaining",
    "bloodlust::scratch::Scratch::peak",
    "<bloodlust::scratch::Scratch as core::fmt::Debug>::fmt",
];

/// Methods of every integer that ask whether the compiler knows a number, to pick one of two ways
/// to the same result
const INTEGER_SHORTCUTS: &[&str] = &["checked_ilog", "checked_pow", "overflowing_pow"];

/// Methods of an allocator that receive storage that is or was in use
const ERASED_STORAGE: &[&str] = &[
    "core::alloc::Allocator::deallocate",
    "core::alloc::Allocator::grow",
    "core::alloc::Allocator::grow_zeroed",
    "core::alloc::Allocator::shrink",
    "core::alloc::global::GlobalAlloc::dealloc",
    "core::alloc::global::GlobalAlloc::realloc",
];

/// Errors that say that an allocator had no storage
const STORAGE_ERRORS: &[&str] = &[
    "core::alloc::AllocError",
    "alloc::collections::TryReserveError",
    "bloodlust::scratch::ScratchFull",
    "bloodlust::scratch::fallible::Rejected",
];

fn is_integer_shortcut(key: &str) -> bool {
    let method = key
        .strip_prefix("core::num::")
        .and_then(|key| key.split_once("::"));
    method.is_some_and(|(ty, method)| {
        let bits = ty.strip_prefix(['i', 'u']).unwrap_or_default();
        matches!(bits, "8" | "16" | "32" | "64" | "128" | "size")
            && INTEGER_SHORTCUTS.contains(&method)
    })
}

fn lists(table: &[(&str, &[Exposure])], key: &str, exposure: Exposure) -> bool {
    table
        .iter()
        .any(|(name, exposures)| *name == key && exposures.contains(&exposure))
}

impl<'tcx> RuleBook<'tcx> {
    /// Returns what a function does with an exposure in its own body
    pub(in crate::driver) fn frame(&self, instance: Instance<'tcx>, exposure: Exposure) -> Frame {
        let id = match instance.def {
            // a closure is a part of the function around it
            InstanceKind::Item(id) => self.tcx.typeck_root_def_id(id),
            InstanceKind::Intrinsic(id) => id,
            // a shim has the definition of the trait method that it stands for
            _ => return Frame::Shows,
        };
        let Some(key) = self.trusted_key(id) else {
            return Frame::Shows;
        };
        // these end the process when unsafe code broke a rule, and have no other result
        let is_check = self.origin(id.krate) == Origin::Standard
            && key.ends_with("::precondition_check")
            && matches!(
                exposure,
                Exposure::Address | Exposure::Order | Exposure::Bytes
            );
        if is_check
            || lists(KEEPS, &key, exposure)
            || (exposure == Exposure::Intrinsic && is_integer_shortcut(&key))
        {
            Frame::Keeps
        } else if lists(PASSES_ON, &key, exposure) {
            Frame::PassesOn
        } else {
            Frame::Shows
        }
    }

    /// Lists what a function shows only to the function that calls it
    pub(in crate::driver) fn passed_on(&self, instance: Instance<'tcx>) -> Exposures {
        match instance.def {
            InstanceKind::Intrinsic(_) => self
                .find(instance)
                .filter(|rule| rule.variation != Variation::Never)
                .map(|_| Exposure::Intrinsic)
                .into_iter()
                .collect(),
            InstanceKind::Item(id) => {
                let key = self.trusted_key(id);
                PASSES_ON
                    .iter()
                    .filter(|(name, _)| key.as_deref() == Some(*name))
                    .flat_map(|(_, exposures)| *exposures)
                    .copied()
                    .collect()
            }
            _ => Exposures::default(),
        }
    }

    /// Returns the element type before a raw exchange loses its origin or type
    pub(in crate::driver) fn exchanged(&self, instance: Instance<'tcx>) -> Option<Ty<'tcx>> {
        let InstanceKind::Item(id) = instance.def else {
            return None;
        };
        RAW_EXCHANGE
            .contains(&self.trusted_key(id)?.as_str())
            .then(|| instance.args.type_at(0))
    }

    /// Returns whether a call hands storage without its type to an allocator of a user
    pub(in crate::driver) fn receives_storage(&self, instance: Instance<'tcx>) -> bool {
        let InstanceKind::Item(id) = instance.def else {
            return false;
        };
        self.origin(id.krate) == Origin::Other
            && self
                .tcx
                .trait_item_of(id)
                .and_then(|method| self.trusted_key(method))
                .is_some_and(|method| ERASED_STORAGE.contains(&method.as_str()))
    }

    /// Returns whether an instance belongs to the hash table of the standard library
    pub(in crate::driver) fn is_table(&self, instance: Instance<'tcx>) -> bool {
        let krate = instance.def_id().krate;
        self.origin(krate) == Origin::Standard && self.tcx.crate_name(krate).as_str() == "hashbrown"
    }

    /// Describes a library function that tells its caller how much storage is left
    pub(in crate::driver) fn returns_failure(
        &self,
        env: TypingEnv<'tcx>,
        instance: Instance<'tcx>,
    ) -> Option<String> {
        let tcx = self.tcx;
        let InstanceKind::Item(id) = instance.def else {
            return None;
        };
        // a closure of a library runs inside a library function, whose own result is judged
        if !matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn) {
            return None;
        }
        let key = self.trusted_key(id)?;
        let method = tcx
            .trait_item_of(id)
            .and_then(|method| self.trusted_key(method));
        let reports = STORAGE_REPORTS.contains(&key.as_str())
            || method.is_some_and(|method| STORAGE_REPORTS.contains(&method.as_str()));
        let signature = tcx.fn_sig(id).instantiate(tcx, instance.args);
        let signature = tcx.try_normalize_erasing_regions(env, signature);
        let has_error = signature.is_ok_and(|signature| {
            let signature = tcx.instantiate_bound_regions_with_erased(signature);
            self.names_error(signature.output())
        });

        (reports || has_error).then(|| format!("storage that is left, from `{key}`"))
    }

    fn names_error(&self, output: Ty<'tcx>) -> bool {
        output
            .walk()
            .filter_map(|part| part.as_type())
            .filter_map(Ty::ty_adt_def)
            .filter_map(|adt| self.trusted_key(adt.did()))
            .any(|key| STORAGE_ERRORS.contains(&key.as_str()))
    }
}
