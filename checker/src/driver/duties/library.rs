//! Reviewed library operations that move values where the compiler cannot follow the ownership
//!
//! Most of the standard library needs no entry. Its bodies are visited like any other code, and one
//! that only moves values keeps every one of them visible. Unsafe entry points and intrinsics
//! operating on storage for a followed type need a review even if their bodies are available

use bloodlust_checker::graph::duty::Escape;
use rustc_hir::def::DefKind;
use rustc_middle::ty::{Ty, TyCtxt};
use rustc_span::def_id::DefId;

/// What a reviewed operation does with the values it receives
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Summary {
    /// It returns, stores or visibly drops each of them, also where its body uses raw memory
    Keeps,
    /// The checker cannot follow ownership across a raw read or copy
    CopiesStorage,
    /// A raw write can replace an owner even if the written type drops nothing
    WritesStorage,
    /// The library can dismantle one of its own types without invoking its drop glue
    Unreviewed,
    /// It gives them away without an end
    Escapes(Escape),
    /// It can make a collection forget what is inside, through a reference to the collection
    Forgets,
    /// It runs its last value argument on a new thread, or drops it when no thread can start
    Spawns,
    /// It runs its last value argument on this thread and returns the result or the panic
    Catches,
    /// It returns the result of a finished thread
    Joins,
}

/// Returns the review of a definition of the standard library
pub fn summary<'tcx>(
    tcx: TyCtxt<'tcx>,
    id: DefId,
    key: &str,
    is_seed: impl Fn(Ty<'tcx>) -> bool,
) -> Option<Summary> {
    SUMMARIES
        .iter()
        .find(|(path, _)| *path == key)
        .map(|(_, summary)| *summary)
        .or_else(|| takes_seed(tcx, id, is_seed).then_some(Summary::Unreviewed))
}

/// An unsafe entry point can erase the type of a pointer before accessing its storage
pub fn needs_review(tcx: TyCtxt<'_>, id: DefId, key: &str) -> bool {
    matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn)
        && (tcx
            .fn_sig(id)
            .skip_binder()
            .skip_binder()
            .safety()
            .is_unsafe()
            || tcx.intrinsic(id).is_some())
        && review(key).is_none()
}

/// How a reviewed unsafe entry point uses its arguments
#[derive(Clone, Copy)]
pub enum Review {
    /// Computes an address, reference or size without moving a value
    Address,
    /// Passes storage to a read, copy, replacement or write
    Forward,
    /// Returns an owner, updates its count or runs its destructor
    Owner,
    /// Provides access to thread-local storage inside the standard library
    Internal,
}

/// Returns the review shared with the probes for the pinned library
pub fn review(key: &str) -> Option<Review> {
    REVIEWED
        .iter()
        .find(|(path, ..)| *path == key)
        .map(|&(_, kind, _)| kind)
}

// one probe per stable definition, including methods with identical paths on different receivers
macro_rules! reviewed {
    ($($group:ident $path:literal => $($probe:literal),+;)+ @internal { $($internal:literal,)* }) => {
        &[$(($path, Review::$group, [$($probe),+].len())),+, $(($internal, Review::Internal, 1)),*]
    };
}

const REVIEWED: &[(&str, Review, usize)] = include!("reviewed.rs");

/// A generic move of `T` cannot take a handle apart. Check the declaration before substitution
fn takes_seed<'tcx>(tcx: TyCtxt<'tcx>, id: DefId, is_seed: impl Fn(Ty<'tcx>) -> bool) -> bool {
    matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn)
        && tcx
            .fn_sig(id)
            .skip_binder()
            .skip_binder()
            .inputs()
            .iter()
            .copied()
            .any(is_seed)
}

/// Definition paths with their review, grouped by what they do
pub const SUMMARIES: &[(&str, Summary)] = &[
    ("std::thread::functions::spawn", Summary::Spawns),
    ("std::thread::builder::Builder::spawn", Summary::Spawns),
    ("std::thread::scoped::Scope::spawn", Summary::Spawns),
    (
        "std::thread::builder::Builder::spawn_scoped",
        Summary::Spawns,
    ),
    ("std::panic::catch_unwind", Summary::Catches),
    ("std::panicking::catch_unwind", Summary::Catches),
    ("std::thread::join_handle::JoinHandle::join", Summary::Joins),
    (
        "<std::thread::join_handle::JoinHandle as std::os::unix::thread::JoinHandleExt>::into_pthread_t",
        Summary::Escapes(Escape::RawOwnership),
    ),
    (
        "std::thread::scoped::ScopedJoinHandle::join",
        Summary::Joins,
    ),
    ("core::mem::forget", Summary::Escapes(Escape::Forgotten)),
    (
        "core::mem::manually_drop::ManuallyDrop::new",
        Summary::Escapes(Escape::Forgotten),
    ),
    ("alloc::boxed::Box::leak", Summary::Escapes(Escape::Leaked)),
    ("alloc::vec::Vec::leak", Summary::Escapes(Escape::Leaked)),
    (
        "alloc::boxed::Box::into_raw",
        Summary::Escapes(Escape::RawOwnership),
    ),
    (
        "alloc::boxed::Box::into_non_null",
        Summary::Escapes(Escape::RawOwnership),
    ),
    (
        "alloc::vec::Vec::into_raw_parts",
        Summary::Escapes(Escape::RawOwnership),
    ),
    ("core::ptr::write", Summary::WritesStorage),
    // replace reads and writes a raw pointer through a reference in its body
    ("core::ptr::replace", Summary::CopiesStorage),
    ("core::mem::transmute_copy", Summary::CopiesStorage),
    ("core::ptr::copy_nonoverlapping", Summary::CopiesStorage),
    (
        "core::intrinsics::copy_nonoverlapping",
        Summary::CopiesStorage,
    ),
    ("core::ptr::read", Summary::CopiesStorage),
    ("core::ptr::read_unaligned", Summary::CopiesStorage),
    ("core::ptr::read_volatile", Summary::CopiesStorage),
    (
        "alloc::rcs::rc::Rc::new",
        Summary::Escapes(Escape::SharedOwnership),
    ),
    (
        "alloc::rcs::arc::Arc::new",
        Summary::Escapes(Escape::SharedOwnership),
    ),
    ("alloc::vec::Vec::set_len", Summary::Forgets),
    ("core::mem::replace", Summary::Keeps),
    ("core::mem::swap", Summary::Keeps),
    // equal lengths are checked before the exchange of two disjoint slices
    ("core::slice::[]::swap_with_slice", Summary::Keeps),
    ("core::mem::take", Summary::Keeps),
    // the vector writes and reads its buffer, and its length always counts what is inside
    ("alloc::vec::Vec::push", Summary::Keeps),
    ("alloc::vec::Vec::push_mut", Summary::Keeps),
    ("alloc::vec::Vec::insert", Summary::Keeps),
    ("alloc::vec::Vec::insert_mut", Summary::Keeps),
    ("alloc::vec::Vec::pop", Summary::Keeps),
    ("alloc::vec::Vec::remove", Summary::Keeps),
    ("alloc::vec::Vec::try_remove", Summary::Keeps),
    ("alloc::vec::Vec::swap_remove", Summary::Keeps),
    ("alloc::vec::Vec::append", Summary::Keeps),
    ("alloc::vec::Vec::split_off", Summary::Keeps),
    ("alloc::vec::Vec::truncate", Summary::Keeps),
    ("alloc::vec::Vec::clear", Summary::Keeps),
    ("alloc::vec::Vec::drain", Summary::Keeps),
    ("alloc::vec::Vec::extend_desugared", Summary::Keeps),
    ("alloc::vec::Vec::extend_trusted", Summary::Keeps),
    ("alloc::vec::Vec::extend_trusted::{0}", Summary::Keeps),
    // each yielded item is written once and counted in the new length. The guard is disarmed
    // only after the last item, both in the indexed loop and in the fold
    (
        "<_ as alloc::vec::in_place_collect::SpecInPlaceCollect>::collect_in_place",
        Summary::Keeps,
    ),
    (
        "alloc::vec::in_place_collect::write_in_place_with_drop::{0}",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::Vec as core::iter::traits::collect::IntoIterator>::into_iter",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::Vec as core::iter::traits::collect::FromIterator>::from_iter",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::Vec as core::iter::traits::collect::Extend>::extend",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::Vec as core::ops::drop::Drop>::drop",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::iterator::Iterator>::next",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::iterator::Iterator>::fold",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::iterator::Iterator>::try_fold",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::into_iter::IntoIter as core::iter::traits::double_ended::DoubleEndedIterator>::next_back",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::into_iter::IntoIter as core::ops::drop::Drop>::drop",
        Summary::Keeps,
    ),
    (
        "<alloc::vec::drain::Drain as core::ops::drop::Drop>::drop",
        Summary::Keeps,
    ),
    // the ring buffer does the same
    (
        "alloc::collections::vec_deque::VecDeque::push_back",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::push_front",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::pop_back",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::pop_front",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::insert",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::remove",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::append",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::split_off",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::truncate",
        Summary::Keeps,
    ),
    (
        "alloc::collections::vec_deque::VecDeque::write_iter::{0}",
        Summary::Keeps,
    ),
    (
        "<alloc::collections::vec_deque::VecDeque as core::iter::traits::collect::Extend>::extend",
        Summary::Keeps,
    ),
    (
        "<alloc::collections::vec_deque::VecDeque as core::convert::From>::from",
        Summary::Keeps,
    ),
    // every conversion moves or clones the elements, also the ones from a ring buffer or a box
    (
        "<alloc::vec::Vec as core::convert::From>::from",
        Summary::Keeps,
    ),
    // the storage changes its owner and its form, with the same length
    ("alloc::slice::[]::into_vec", Summary::Keeps),
    ("alloc::vec::Vec::into_boxed_slice", Summary::Keeps),
    (
        "alloc::boxed::box_assume_init_into_vec_unsafe",
        Summary::Keeps,
    ),
    ("core::slice::[]::swap", Summary::Keeps),
    // the iterator over an array owns the part that was not returned
    (
        "<[;] as core::iter::traits::collect::IntoIterator>::into_iter",
        Summary::Keeps,
    ),
    // the destructor of a box frees only the storage, after the content has ended
    ("core::intrinsics::align_of_val", Summary::Keeps),
    ("core::intrinsics::size_of_val", Summary::Keeps),
    // the distance between addresses does not depend on their contents
    ("core::intrinsics::ptr_offset_from", Summary::Keeps),
    ("core::intrinsics::ptr_offset_from_unsigned", Summary::Keeps),
    // a flush error still owns the writer, and success takes it apart
    (
        "alloc::io::buffered::bufwriter::BufWriter::into_inner",
        Summary::Keeps,
    ),
    // the caller gets the file and the bytes that were not written, so nothing is hidden
    (
        "alloc::io::buffered::bufwriter::BufWriter::into_parts",
        Summary::Keeps,
    ),
    // these write to a place that is known to be empty and skip its destructor
    ("alloc::boxed::Box::new", Summary::Keeps),
    ("core::option::Option::get_or_insert_with", Summary::Keeps),
];

/// Returns the reviewed paths that no definition of the sysroot has
#[cfg(test)]
pub fn unbound_paths(tcx: rustc_middle::ty::TyCtxt<'_>) -> Vec<&'static str> {
    let book = super::super::rules::RuleBook::new(tcx);
    let keys = super::super::rules::definitions(&book)
        .inspect(|(id, key)| {
            let expected = match summary(tcx, *id, key, |_| false) {
                Some(Summary::Spawns | Summary::Catches) => "F",
                Some(Summary::Joins) => "T",
                _ => return,
            };
            let signature = tcx.fn_sig(*id).skip_binder().skip_binder();
            let last = *signature.inputs().last().unwrap();
            let ty = if expected == "T" {
                let rustc_middle::ty::Adt(_, args) = *last.kind() else {
                    panic!("{key}")
                };
                args.types().next().unwrap()
            } else {
                last
            };
            assert_eq!(ty.to_string(), expected, "{key}");
        })
        .map(|(_, key)| key)
        .collect::<std::collections::HashSet<_>>();

    SUMMARIES
        .iter()
        .map(|(path, _)| *path)
        .filter(|path| !keys.contains(*path))
        .collect()
}

/// Checks the complete set of consumers, including the private one behind the Unix conversion
#[cfg(test)]
pub fn check_consumers(tcx: TyCtxt<'_>) {
    use std::collections::BTreeSet;

    use bloodlust_checker::policy::MustFinish;

    use super::super::rules::{RuleBook, definitions};

    let book = RuleBook::new(tcx);
    let std = tcx
        .crates(())
        .iter()
        .copied()
        .find(|k| tcx.crate_name(*k).as_str() == "std")
        .unwrap();
    let seeds = MustFinish::ALL.map(|name| super::find_export(tcx, std, name.path()).unwrap());
    let seed = |ty: Ty<'_>| {
        ty.ty_adt_def()
            .is_some_and(|adt| seeds.contains(&adt.did()))
    };
    let consumers = definitions(&book)
        .filter(|(id, _)| takes_seed(tcx, *id, seed))
        .map(|(id, key)| {
            let review = summary(tcx, id, &key, seed);
            assert_eq!(
                review == Some(Summary::Unreviewed),
                key.contains(" as std::sys::IntoInner>"),
                "{key}"
            );
            key
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(consumers.len(), 5, "{consumers:#?}");
}

/// Checks each reviewed path and shows additions to the stable unsafe API on a compiler update
#[cfg(test)]
pub fn check_unsafe_calls(tcx: TyCtxt<'_>) {
    use super::super::rules::{RuleBook, definitions};
    use rustc_middle::ty;
    use std::collections::{BTreeMap, BTreeSet};

    let book = RuleBook::new(tcx);
    let mut counts = BTreeMap::new();
    let mut unknown = BTreeSet::new();
    for (id, key) in definitions(&book) {
        if !matches!(tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn) {
            continue;
        }
        *counts.entry(key.clone()).or_insert(0usize) += 1;
        let sig = tcx.fn_sig(id).skip_binder().skip_binder();
        if sig.safety().is_unsafe()
            && tcx.lookup_stability(id).is_some_and(|s| s.is_stable())
            && sig.inputs_and_output.iter().any(|ty| {
                ty.walk().any(|arg| {
                    arg.as_type()
                        .is_some_and(|ty| matches!(ty.kind(), ty::Param(_)))
                })
            })
            && summary(tcx, id, &key, |_| false).is_none()
            && needs_review(tcx, id, &key)
        {
            unknown.insert(key);
        }
    }
    for &(path, _, expected) in REVIEWED {
        assert_eq!(counts.remove(path), Some(expected), "{path}");
        assert!(!SUMMARIES.iter().any(|(key, _)| *key == path), "{path}");
    }
    assert_eq!(
        counts.get("<_ as alloc::vec::in_place_collect::SpecInPlaceCollect>::collect_in_place"),
        Some(&2)
    );

    // the default is unknown even for operations outside this inventory
    let expected = [
        "core::alloc::Allocator::deallocate",
        "core::alloc::Allocator::grow",
        "core::alloc::Allocator::grow_zeroed",
        "core::alloc::Allocator::shrink",
        "core::alloc::global::GlobalAlloc::alloc",
        "core::alloc::global::GlobalAlloc::alloc_zeroed",
        "core::alloc::global::GlobalAlloc::dealloc",
        "core::alloc::global::GlobalAlloc::realloc",
        "core::f32::f32::to_int_unchecked",
        "core::f64::f64::to_int_unchecked",
        "core::ffi::va_list::VaList::next_arg",
        "core::intrinsics::copy",
        "core::intrinsics::transmute",
        "core::intrinsics::write_bytes",
        "core::mem::conjure_zst",
        "core::mem::uninitialized",
        "core::mem::zeroed",
        "core::num::nonzero::NonZero::new_unchecked",
        "core::ptr::const_ptr::_::copy_to",
        "core::ptr::const_ptr::_::offset_from",
        "core::ptr::const_ptr::_::offset_from_unsigned",
        "core::ptr::copy",
        "core::ptr::mut_ptr::_::copy_from",
        "core::ptr::mut_ptr::_::copy_to",
        "core::ptr::mut_ptr::_::offset_from",
        "core::ptr::mut_ptr::_::offset_from_unsigned",
        "core::ptr::mut_ptr::_::swap",
        "core::ptr::mut_ptr::_::write_bytes",
        "core::ptr::mut_ptr::_::write_unaligned",
        "core::ptr::mut_ptr::_::write_volatile",
        "core::ptr::non_null::NonNull::copy_from",
        "core::ptr::non_null::NonNull::copy_to",
        "core::ptr::non_null::NonNull::offset_from",
        "core::ptr::non_null::NonNull::offset_from_unsigned",
        "core::ptr::non_null::NonNull::swap",
        "core::ptr::non_null::NonNull::write_bytes",
        "core::ptr::non_null::NonNull::write_unaligned",
        "core::ptr::non_null::NonNull::write_volatile",
        "core::ptr::swap",
        "core::ptr::swap_nonoverlapping",
        "core::ptr::write_bytes",
        "core::ptr::write_unaligned",
        "core::ptr::write_volatile",
        "core::slice::[]::align_to",
        "core::slice::[]::align_to_mut",
        "core::str::str::get_unchecked",
        "core::str::str::get_unchecked_mut",
        "core::sync::atomic::Atomic::from_ptr",
        "std::collections::hash::map::HashMap::get_disjoint_unchecked_mut",
        "std::env::remove_var",
        "std::env::set_var",
        "std::os::fd::raw::FromRawFd::from_raw_fd",
        "std::os::unix::process::CommandExt::before_exec",
        "std::os::unix::process::CommandExt::pre_exec",
        "std::thread::builder::Builder::spawn_unchecked",
    ];
    assert_eq!(unknown, expected.into_iter().map(str::to_owned).collect());
}
