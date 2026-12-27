//! Cycles in library MIR that can duplicate elements without a bulk transfer

use super::{Decision, RuleBook};
use rustc_hir::def::DefKind;
use rustc_middle::mir::visit::{MutatingUseContext, NonMutatingUseContext, PlaceContext, Visitor};
use rustc_middle::{
    mir::{self, Location, Place, TerminatorKind},
    ty::{self, Ty, TyCtxt},
};
use rustc_span::def_id::DefId;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

/// Inspect library fields that are absent from the iterator's type arguments
pub(in crate::driver) fn hidden<'tcx>(
    tcx: TyCtxt<'tcx>,
    book: &RuleBook<'tcx>,
    ty: Ty<'tcx>,
    path: &mut HashSet<DefId>,
) -> bool {
    match ty.kind() {
        ty::Adt(def, args) if book.is_standard(def.did()) => {
            if !path.insert(def.did()) {
                return false;
            }
            let result = matches!(
                book.definition_key(def.did()).as_str(),
                "core::iter::adapters::copied::Copied" | "core::iter::adapters::cloned::Cloned"
            ) || def
                .all_fields()
                .any(|field| hidden(tcx, book, field.ty(tcx, *args).skip_norm_wip(), path));
            path.remove(&def.did());
            result
        }
        ty::Tuple(args) => args.iter().any(|ty| hidden(tcx, book, ty, path)),
        ty::Array(ty, _) | ty::Slice(ty) | ty::Ref(_, ty, _) => hidden(tcx, book, *ty, path),
        _ => false,
    }
}

#[derive(Default)]
struct Evidence {
    clone: bool,
    read: bool,
    write: bool,
    sink: bool,
    next: bool,
    extend_one: bool,
}

impl<'tcx> Visitor<'tcx> for Evidence {
    fn visit_place(&mut self, place: &Place<'tcx>, context: PlaceContext, _: Location) {
        if !place.is_indirect() {
            return;
        }
        match context {
            PlaceContext::NonMutatingUse(NonMutatingUseContext::Copy) => self.read = true,
            PlaceContext::MutatingUse(MutatingUseContext::Store | MutatingUseContext::Call) => {
                self.write = true
            }
            _ => {}
        }
    }
}

impl Evidence {
    fn call(&mut self, tcx: TyCtxt<'_>, id: DefId) {
        let Some(name) = tcx.opt_item_name(id) else {
            return;
        };
        match name.as_str() {
            "clone" | "clone_from" | "clone_to_uninit" => self.clone = true,
            "push"
            | "push_back"
            | "push_front"
            | "insert"
            | "push_unchecked"
            | "insert_mut"
            | "push_back_unchecked"
            | "push_mut"
            | "push_front_unchecked"
            | "push_str" => self.sink = true,
            "extend_one" | "extend_one_unchecked" => self.extend_one = true,
            "read" | "read_unaligned" | "read_volatile" => self.read = true,
            "write" | "write_unaligned" | "write_volatile" => self.write = true,
            "next" | "next_back" | "try_fold" | "fold" | "for_each" => self.next = true,
            _ => (),
        }
    }
    fn candidate(&self) -> bool {
        self.clone
            || (self.read && (self.write || self.sink))
            || ((self.write || self.sink) && self.next)
            || self.extend_one
    }
}

/// Traverse the transpose in decreasing finish order to find strongly connected components.
/// Include copies inside the component even if the corresponding write is in a different block
pub(in crate::driver) fn requires_review<'tcx>(tcx: TyCtxt<'tcx>, body: &mir::Body<'tcx>) -> bool {
    let mut seen = HashSet::new();
    let preds = body.basic_blocks.predecessors();
    for &start in body.basic_blocks.reverse_postorder() {
        if !seen.insert(start) {
            continue;
        }
        let mut component = vec![start];
        let mut i = 0;
        while i < component.len() {
            for &pred in &preds[component[i]] {
                if seen.insert(pred) {
                    component.push(pred);
                }
            }
            i += 1;
        }
        let cycle = component.len() > 1 || preds[start].contains(&start);
        let mut evidence = Evidence::default();
        let mut scopes = HashSet::new();
        for bb in component {
            let data = &body.basic_blocks[bb];
            evidence.visit_basic_block_data(bb, data);
            for s in &data.statements {
                scopes.insert(s.source_info.scope);
            }
            let term = data.terminator();
            scopes.insert(term.source_info.scope);
            if let TerminatorKind::Call { func, .. } | TerminatorKind::TailCall { func, .. } =
                &term.kind
                && let ty::FnDef(id, _) = func.ty(&body.local_decls, tcx).kind()
            {
                evidence.call(tcx, *id);
            }
        }
        for scope in scopes {
            let mut scope = Some(scope);
            while let Some(id) = scope {
                let data = &body.source_scopes[id];
                if let Some((instance, _)) = data.inlined {
                    evidence.call(tcx, instance.def_id());
                }
                scope = data.inlined_parent_scope.or(data.parent_scope);
            }
        }
        if (cycle && evidence.candidate())
            || evidence.extend_one
            || (evidence.sink && matches!(tcx.def_kind(body.source.def_id()), DefKind::Closure))
        {
            return true;
        }
    }
    false
}

/// Only the compiler definition determines which loop bodies need a review. Arguments
/// still determine the operation at a given call, so cache only the definition check
#[derive(Default)]
pub(in crate::driver) struct Inventory(RefCell<HashMap<DefId, Decision>>);

impl Inventory {
    /// Keep a missing loop review local to the transfer counts
    pub(in crate::driver) fn decision<'tcx>(
        &self,
        tcx: TyCtxt<'tcx>,
        book: &RuleBook<'tcx>,
        id: DefId,
        key: &str,
    ) -> Decision {
        *self.0.borrow_mut().entry(id).or_insert_with(|| {
            if !book.is_standard(id)
                || !matches!(
                    tcx.def_kind(id),
                    DefKind::AssocFn | DefKind::Fn | DefKind::Closure
                )
            {
                return Decision::Follow;
            }
            if let Some(decision) = review(key) {
                return decision;
            }
            if tcx.is_mir_available(id) && requires_review(tcx, tcx.optimized_mir(id)) {
                return Decision::Unknown;
            }
            Decision::Follow
        })
    }
}

/// Reviewed library bodies, including closures that a fold calls for each item
pub(in crate::driver) fn review(key: &str) -> Option<Decision> {
    use Decision::{Duplicate, Follow, Unknown};
    Some(match key {
        // these loops either consume the iterator classified at the collection boundary
        // or fill individual positions with newly produced values
        "<_ as alloc::vec::in_place_collect::SpecInPlaceCollect>::collect_in_place"
        | "<core::iter::adapters::flatten::FlattenCompat as core::iter::traits::double_ended::DoubleEndedIterator>::next_back"
        | "<core::iter::adapters::flatten::FlattenCompat as core::iter::traits::iterator::Iterator>::next"
        | "alloc::rcs::arc::Arc::from_iter_exact"
        | "alloc::rcs::rc::Rc::from_iter_exact"
        | "core::mem::maybe_uninit::[]::write_iter"
        | "core::mem::maybe_uninit::[]::write_with"
        | "core::slice::[]::fill_with" => Follow,
        // collection callbacks, value updates and iterator state keep their own call edges
        "<[] as alloc::slice::Join>::join::{0}"
        | "<_ as alloc::string::SpecExtendChars>::spec_extend_into::{0}"
        | "<_ as alloc::string::SpecExtendStr>::spec_extend_into::{0}"
        | "<_ as core::iter::traits::collect::Extend>::extend_one_unchecked"
        | "<alloc::collections::btree::map::BTreeMap as core::iter::traits::collect::Extend>::extend::{0}"
        | "<alloc::collections::btree::set::BTreeSet as core::iter::traits::collect::Extend>::extend::{0}"
        | "<alloc::collections::linked_list::LinkedList as alloc::collections::SpecExtend>::spec_extend::{0}"
        | "<alloc::string::String as core::iter::traits::collect::Extend>::extend::{0}"
        | "<alloc::wtf8::Wtf8Buf as core::iter::traits::collect::Extend>::extend::{0}"
        | "<core::hash::sip::Hasher as core::hash::Hasher>::write"
        | "<core::net::ip_addr::Ipv4Addr as core::ops::bit::BitAndAssign>::bitand_assign"
        | "<core::net::ip_addr::Ipv4Addr as core::ops::bit::BitOrAssign>::bitor_assign"
        | "<core::net::ip_addr::Ipv6Addr as core::ops::bit::BitAndAssign>::bitand_assign"
        | "<core::net::ip_addr::Ipv6Addr as core::ops::bit::BitOrAssign>::bitor_assign"
        | "<hashbrown::map::HashMap as core::iter::traits::collect::Extend>::extend::{0}"
        | "<hashbrown::map::HashMap as core::iter::traits::collect::FromIterator>::from_iter::{0}"
        | "<std::path::PathBuf as core::iter::traits::collect::Extend>::extend::{0}"
        | "alloc::collections::btree::map::CursorMutKey::insert_after_unchecked::{0}"
        | "alloc::collections::btree::map::CursorMutKey::insert_before_unchecked::{0}"
        | "alloc::collections::btree::map::entry::VacantEntry::insert_entry::{0}"
        | "alloc::str::str::replace"
        | "alloc::str::str::replacen"
        | "core::iter::adapters::flatten::FlattenCompat::iter_try_fold::flatten::{0}"
        | "core::iter::adapters::flatten::FlattenCompat::iter_try_rfold::flatten::{0}"
        | "core::iter::traits::collect::default_extend::unchecked_extender::{0}"
        | "std::backtrace::helper::lazy_resolve::{0}::{0}"
        | "std::sync::mpmc::zero::Channel::recv::{1}"
        | "std::sync::mpmc::zero::Channel::send::{0}" => Follow,
        "core::mem::maybe_uninit::[]::write_clone_of_slice" => Duplicate("slice"),
        // a set operation can copy many separate items, and the slice specialization
        // can be entered from different allocation and copy-on-write operations
        "<_ as core::clone::uninit::CopySpec>::clone_slice"
        | "<hashbrown::set::HashSet as core::ops::bit::BitOrAssign>::bitor_assign"
        | "<hashbrown::set::HashSet as core::ops::bit::BitXorAssign>::bitxor_assign"
        | "std::sys::paths::unix::join_paths" => Unknown,
        // fill and resize repeat a single value. Its clone runs on each iteration
        "<[] as core::mem::maybe_uninit::SpecFill>::spec_fill"
        | "<[] as core::slice::specialize::SpecFill>::spec_fill"
        | "<alloc::vec::Vec as alloc::vec::spec_extend_with::SpecExtendWith>::spec_extend_with" => {
            Follow
        }
        // the collection boundary, slice operation or delegated extender owns the copy
        "<[] as alloc::slice::Join>::join"
        | "<[] as core::slice::CloneFromSpec>::spec_clone_from"
        | "<_ as alloc::slice::[]::to_vec_in::ConvertVec>::to_vec"
        | "<_ as core::iter::traits::collect::Extend>::extend_one"
        | "<alloc::collections::btree::map::BTreeMap as core::clone::Clone>::clone::clone_subtree"
        | "<alloc::collections::linked_list::LinkedList as core::clone::Clone>::clone_from"
        | "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::SpecExtendFromWithin>::spec_extend_from_within"
        | "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::SpecExtendFromWithin>::spec_prepend_from_within"
        | "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::spec_extend::SpecExtend>::spec_extend"
        | "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::spec_extend::SpecExtendFront>::spec_extend_front"
        | "<std::ffi::os_str::OsString as core::iter::traits::collect::Extend>::extend"
        | "<std::ffi::os_str::OsString as core::iter::traits::collect::FromIterator>::from_iter"
        | "alloc::collections::vec_deque::drain::Drain::fill"
        | "alloc::vec::Vec::extend_desugared"
        | "alloc::vec::drain::Drain::fill"
        | "core::iter::traits::collect::Extend::extend_one_unchecked"
        | "core::iter::traits::collect::default_extend::extender::{0}"
        | "core::iter::traits::iterator::Iterator::partition::extend::{0}" => Follow,
        // rearrangement, removal and cleanup consume the previous elements. Cloning a
        // tree node handle or an allocator keeps any calls made by those implementations
        "<<alloc::collections::linked_list::LinkedList as core::ops::drop::Drop>::drop::DropGuard as core::ops::drop::Drop>::drop"
        | "<alloc::collections::btree::node::NodeRef::drop_tree::DropGuard as core::ops::drop::Drop>::drop"
        | "<alloc::collections::linked_list::ExtractIf as core::iter::traits::iterator::Iterator>::next"
        | "<alloc::collections::linked_list::LinkedList as core::ops::drop::Drop>::drop"
        | "<alloc::collections::vec_deque::extract_if::ExtractIf as core::iter::traits::iterator::Iterator>::next"
        | "<alloc::vec::extract_if::ExtractIf as core::iter::traits::iterator::Iterator>::next"
        | "alloc::collections::btree::map::ExtractIfInner::next"
        | "alloc::collections::btree::node::Handle::deallocating_end"
        | "alloc::collections::btree::node::Handle::deallocating_next"
        | "alloc::collections::btree::node::Handle::deallocating_next_back"
        | "alloc::collections::btree::node::Handle::fix_left_border_of_left_edge"
        | "alloc::collections::btree::node::Handle::fix_right_border_of_right_edge"
        | "alloc::collections::btree::node::Handle::insert_recursing"
        | "alloc::collections::btree::node::NodeRef::bulk_push"
        | "alloc::collections::btree::node::NodeRef::drop_tree"
        | "alloc::collections::btree::node::NodeRef::fix_node_and_affected_ancestors"
        | "alloc::collections::btree::node::NodeRef::fix_top"
        | "alloc::collections::btree::node::NodeRef::new_pillar"
        | "alloc::slice::[]::sort_by_cached_key"
        | "alloc::vec::Vec::retain_unstable"
        | "core::slice::rotate::ptr_rotate_gcd"
        | "core::slice::sort::stable::drift::sort"
        | "core::slice::sort::stable::merge::MergeState::merge_down"
        | "core::slice::sort::stable::merge::MergeState::merge_up"
        | "core::slice::sort::unstable::quicksort::partition_hoare_branchy_cyclic"
        | "hashbrown::raw::FullBucketsIndices::next_impl"
        | "hashbrown::raw::RawExtractIf::next"
        | "hashbrown::raw::RawIter::drop_elements"
        | "hashbrown::raw::RawIterRange::next_impl"
        | "hashbrown::raw::RawTable::clone_from_impl"
        | "hashbrown::raw::RawTableInner::rehash_in_place"
        | "hashbrown::raw::RawTableInner::rehash_in_place::{0}"
        | "hashbrown::raw::RawTableInner::resize_inner" => Follow,
        // I/O and formatting advance cursors or invoke separate read and write operations
        "<&[] as core::io::write::Write>::write_all_vectored"
        | "<&[] as core::io::write::Write>::write_vectored"
        | "<alloc::io::buffered::bufreader::BufReader as alloc::io::copy::generic::BufferedReaderSpec>::copy_to"
        | "<alloc::io::buffered::bufwriter::BufWriter as alloc::io::copy::generic::BufferedWriterSpec>::copy_from"
        | "<core::io::borrowed_buf::BorrowedCursor as core::io::write::Write>::write_all_vectored"
        | "<core::io::borrowed_buf::BorrowedCursor as core::io::write::Write>::write_vectored"
        | "<core::io::util::Take as core::io::seek::Seek>::seek"
        | "<std::path::Path as core::hash::Hash>::hash"
        | "alloc::io::buffered::bufwriter::BufWriter::flush_buf"
        | "alloc::io::read::default_read_to_end"
        | "std::error::Report::fmt_multiline"
        | "std::error::Report::fmt_singleline" => Follow,
        // iteration, scalar operations and fixed arrays manipulate values. Iterator
        // callbacks can copy buffers and remain visible in their own bodies
        "<_ as core::array::iter::iter_inner::SpecPolymorphicIterClone>::spec_clone::clone_into_new"
        | "<alloc::collections::btree::dedup_sorted_iter::DedupSortedIter as core::iter::traits::iterator::Iterator>::next"
        | "<alloc::collections::btree::set::Difference as core::iter::traits::iterator::Iterator>::next"
        | "<alloc::vec::into_iter::IntoIter as core::iter::traits::iterator::Iterator>::try_fold"
        | "<char as core::slice::cmp::SliceContains>::slice_contains"
        | "<core::iter::adapters::cycle::Cycle as core::iter::traits::iterator::Iterator>::advance_by"
        | "<core::iter::adapters::cycle::Cycle as core::iter::traits::iterator::Iterator>::try_fold"
        | "<core::iter::adapters::step_by::StepBy as core::iter::adapters::step_by::StepByBackImpl>::spec_try_rfold"
        | "<core::iter::adapters::step_by::StepBy as core::iter::adapters::step_by::StepByImpl>::spec_try_fold"
        | "<core::iter::adapters::zip::Zip as core::iter::adapters::zip::ZipImpl>::nth"
        | "<core::ops::index_range::IndexRange as core::iter::traits::double_ended::DoubleEndedIterator>::try_rfold"
        | "<core::ops::index_range::IndexRange as core::iter::traits::iterator::Iterator>::try_fold"
        | "<core::ops::range::RangeInclusive as core::iter::range::RangeInclusiveIteratorImpl>::spec_try_fold"
        | "<core::ops::range::RangeInclusive as core::iter::range::RangeInclusiveIteratorImpl>::spec_try_rfold"
        | "<core::slice::iter::Iter as core::iter::traits::iterator::Iterator>::all"
        | "<core::slice::iter::Iter as core::iter::traits::iterator::Iterator>::any"
        | "<core::slice::iter::Iter as core::iter::traits::iterator::Iterator>::find"
        | "<core::slice::iter::Iter as core::iter::traits::iterator::Iterator>::find_map"
        | "<core::slice::iter::Iter as core::iter::traits::iterator::Iterator>::position"
        | "<core::slice::iter::IterMut as core::iter::traits::iterator::Iterator>::all"
        | "<core::slice::iter::IterMut as core::iter::traits::iterator::Iterator>::any"
        | "<core::slice::iter::IterMut as core::iter::traits::iterator::Iterator>::find"
        | "<core::slice::iter::IterMut as core::iter::traits::iterator::Iterator>::find_map"
        | "<core::slice::iter::IterMut as core::iter::traits::iterator::Iterator>::position"
        | "<core::str::pattern::CharSearcher as core::str::pattern::ReverseSearcher>::next_match_back"
        | "<core::str::pattern::CharSearcher as core::str::pattern::Searcher>::next_match"
        | "<f32 as core::slice::cmp::SliceContains>::slice_contains"
        | "<f64 as core::slice::cmp::SliceContains>::slice_contains"
        | "<i16 as core::slice::cmp::SliceContains>::slice_contains"
        | "<i32 as core::slice::cmp::SliceContains>::slice_contains"
        | "<i64 as core::slice::cmp::SliceContains>::slice_contains"
        | "<isize as core::slice::cmp::SliceContains>::slice_contains"
        | "<u16 as core::slice::cmp::SliceContains>::slice_contains"
        | "<u32 as core::slice::cmp::SliceContains>::slice_contains"
        | "<u64 as core::slice::cmp::SliceContains>::slice_contains"
        | "<usize as core::slice::cmp::SliceContains>::slice_contains"
        | "alloc::str::convert_while_ascii"
        | "core::array::iter_next_chunk_back_erased"
        | "core::array::iter_next_chunk_erased"
        | "core::array::write"
        | "core::array::write_back"
        | "core::num::imp::bignum::Big64x20::add_small"
        | "core::num::imp::bignum::tests::Big8x3::add_small"
        | "core::num::imp::dec2flt::decimal_seq::DecimalSeq::trim"
        | "core::slice::[]::get_disjoint_unchecked_mut"
        | "core::slice::ascii::[]::make_ascii_lowercase"
        | "core::slice::ascii::[]::make_ascii_uppercase"
        | "core::str::pattern::TwoWaySearcher::next"
        | "core::str::pattern::TwoWaySearcher::next_back"
        | "core::str::str::make_ascii_lowercase"
        | "core::str::str::make_ascii_uppercase" => Follow,
        _ => return None,
    })
}
