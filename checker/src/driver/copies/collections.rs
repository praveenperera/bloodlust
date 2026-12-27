//! Copy contracts at library trait boundaries, including element-by-element implementations

use rustc_hir::def::DefKind;
use rustc_middle::ty::{self, Instance, Ty, TyCtxt};

use super::RuleBook;

#[path = "clones.rs"]
mod clones;

/// Following a body retains any charges for its elements, allocator and callbacks
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::driver) enum Decision {
    Follow,
    Duplicate(&'static str),
    Collect,
    Unknown,
}

const VEC: &str = "alloc::vec::Vec";
const STRING: &str = "alloc::string::String";
const BOX: &str = "alloc::boxed::Box";
const COW: &str = "alloc::borrow::Cow";
const DEQUE: &str = "alloc::collections::vec_deque::VecDeque";
const LIST: &str = "alloc::collections::linked_list::LinkedList";
const HEAP: &str = "alloc::collections::binary_heap::BinaryHeap";
const SET: &str = "alloc::collections::btree::set::BTreeSet";
const HASH_MAP: &str = "std::collections::hash::map::HashMap";
const HASH_SET: &str = "std::collections::hash::set::HashSet";
const TREE: &str = "alloc::collections::btree::map::BTreeMap";
const COPIED: &str = "core::iter::adapters::copied::Copied";
const CLONED: &str = "core::iter::adapters::cloned::Cloned";

/// Use the declared receiver to distinguish the sized blanket Box impl from Box<[T]>
pub(in crate::driver) fn clone_review(book: &RuleBook<'_>, receiver: Ty<'_>) -> Option<Decision> {
    use Decision::{Duplicate, Follow, Unknown};
    let ty::Adt(def, args) = receiver.kind() else {
        return match receiver.kind() {
            ty::Ref(..)
            | ty::RawPtr(..)
            | ty::Array(..)
            | ty::Tuple(..)
            | ty::Closure(..)
            | ty::FnPtr(..)
            | ty::FnDef(..)
            | ty::Never => Some(Follow),
            _ if receiver.is_primitive() => Some(Follow),
            _ => None,
        };
    };
    let name = book.trusted_key(def.did())?;
    Some(match name.as_str() {
        VEC => Duplicate("Vec"),
        STRING => Duplicate("String"),
        TREE => Duplicate("BTreeMap"),
        LIST => Duplicate("LinkedList"),
        DEQUE => Duplicate("VecDeque"),
        BOX => match args.type_at(0).kind() {
            ty::Slice(_) | ty::Str => Duplicate("boxed slice"),
            ty::Param(_) => Follow,
            // specialized unsized strings can take several conversion paths
            ty::Adt(def, _)
                if matches!(
                    book.trusted_key(def.did()).as_deref(),
                    Some(
                        "core::ffi::c_str::CStr"
                            | "core::byte_str::ByteStr"
                            | "std::ffi::os_str::OsStr"
                            | "std::path::Path"
                    )
                ) =>
            {
                Unknown
            }
            _ => return None,
        },
        // the set and heap delegate to their map and vector
        SET | HEAP => Follow,
        "hashbrown::raw::RawTable" => Duplicate("hash table"),
        "alloc::collections::vec_deque::into_iter::IntoIter"
        | "alloc::collections::linked_list::IntoIter"
        | "alloc::collections::binary_heap::IntoIter"
        | "alloc::collections::binary_heap::IntoIterSorted"
        | "alloc::string::IntoChars"
        | "alloc::wtf8::Wtf8Buf"
        | "std::sys::os_str::bytes::Buf" => Unknown,
        name if clones::follows_fields(name) => Follow,
        _ => return None,
    })
}

pub(in crate::driver) fn collection(name: &str) -> bool {
    matches!(
        name,
        VEC | STRING
            | BOX
            | COW
            | TREE
            | LIST
            | DEQUE
            | SET
            | HEAP
            | "alloc::byte_str::ByteString"
            | "alloc::wtf8::Wtf8Buf"
            | "alloc::rcs::arc::Arc"
            | "alloc::rcs::rc::Rc"
            | "hashbrown::map::HashMap"
            | "hashbrown::set::HashSet"
            | HASH_MAP
            | HASH_SET
            | "std::ffi::os_str::OsString"
            | "std::path::PathBuf"
    )
}

fn borrowed(item: Ty<'_>) -> bool {
    match item.kind() {
        ty::Ref(..) => true,
        ty::Tuple(fields) => fields.iter().any(borrowed),
        _ => false,
    }
}

fn adapter(book: &RuleBook<'_>, ty: Ty<'_>) -> Option<String> {
    book.trusted_key(ty.ty_adt_def()?.did())
}

/// Inspect both arms of Chain. Map changes the item, even for an identity closure
fn elements(book: &RuleBook<'_>, iterator: Ty<'_>) -> Decision {
    use Decision::{Collect, Follow, Unknown};
    let ty::Adt(_, args) = iterator.kind() else {
        return match iterator.kind() {
            ty::Ref(_, inner, _) => elements(book, *inner),
            ty::Param(_) | ty::Alias(..) | ty::Dynamic(..) => Unknown,
            _ => Follow,
        };
    };
    match adapter(book, iterator).as_deref() {
        Some(COPIED | CLONED) => Collect,
        Some("core::iter::adapters::map::Map") => Follow,
        Some(
            "core::iter::adapters::take::Take"
            | "core::iter::adapters::skip::Skip"
            | "core::iter::adapters::rev::Rev"
            | "core::iter::adapters::filter::Filter"
            | "core::iter::adapters::step_by::StepBy"
            | "core::iter::adapters::peekable::Peekable"
            | "core::iter::adapters::fuse::Fuse"
            | "core::iter::adapters::inspect::Inspect",
        ) => elements(book, args.type_at(0)),
        Some("core::iter::adapters::chain::Chain") => {
            match (
                elements(book, args.type_at(0)),
                elements(book, args.type_at(1)),
            ) {
                (Unknown, _) | (_, Unknown) => Unknown,
                (Collect, _) | (_, Collect) => Collect,
                _ => Follow,
            }
        }
        // an unfamiliar wrapper may still pass borrowed elements through unchanged
        _ if iterator.walk().any(|arg| {
            arg.as_type()
                .is_some_and(|ty| matches!(adapter(book, ty).as_deref(), Some(COPIED | CLONED)))
        }) =>
        {
            Unknown
        }
        _ => Follow,
    }
}

pub(in crate::driver) fn classify<'tcx>(
    tcx: TyCtxt<'tcx>,
    book: &RuleBook<'tcx>,
    instance: Instance<'tcx>,
) -> Decision {
    use Decision::{Collect, Duplicate, Follow, Unknown};
    let id = instance.def_id();
    if tcx.def_kind(id) != DefKind::AssocFn {
        return Follow;
    }
    let method = tcx.trait_item_of(id).unwrap_or(id);
    let Some(method) = book.trusted_key(method) else {
        return Follow;
    };
    let Some(tr) = book.implemented_trait(id) else {
        // the default clone_from calls clone. Compiler shims clone the fields
        return Follow;
    };
    let receiver = tr.self_ty();
    match method.as_str() {
        "core::clone::Clone::clone" | "core::clone::Clone::clone_from" => {
            // String::clone_from hands the whole operation to its byte vector
            if method.ends_with("::clone_from")
                && matches!(adapter(book, receiver).as_deref(), Some(STRING))
            {
                return Follow;
            }
            clone_review(book, receiver).unwrap_or(Unknown)
        }
        "alloc::borrow::ToOwned::to_owned" | "alloc::borrow::ToOwned::clone_into" => {
            match receiver.kind() {
                ty::Param(_) => Follow,
                ty::Str if method.ends_with("::clone_into") => Follow,
                ty::Str => Duplicate("str"),
                ty::Slice(_) => Duplicate("slice"),
                _ => Unknown,
            }
        }
        "core::iter::traits::collect::FromIterator::from_iter"
        | "core::iter::traits::collect::Extend::extend" => {
            let name = adapter(book, receiver);
            if !name.as_deref().is_some_and(collection) {
                return if matches!(receiver.kind(), ty::Tuple(..))
                    || matches!(
                        name.as_deref(),
                        Some("core::option::Option" | "core::result::Result")
                    ) {
                    Follow
                } else {
                    Unknown
                };
            }
            let item = tr.args.type_at(1);
            // the trees, boxed slices, heap and deque collect through a vector. The list,
            // hash tables and character collector pass the iterator straight to extend
            let from_iter = method.ends_with("::from_iter");
            let forwards = match name.as_deref() {
                Some(HEAP | HASH_MAP | HASH_SET) => true,
                Some(BOX | DEQUE | TREE) => from_iter,
                Some(SET | LIST) => from_iter || borrowed(item),
                Some(STRING) => {
                    matches!(item.peel_refs().kind(), ty::Char) && (from_iter || borrowed(item))
                }
                _ => false,
            };
            if forwards {
                return Follow;
            }
            // Extend<T> on Vec<&T> stores references. Only the declared Extend<&T> duplicates T
            if borrowed(item) {
                Collect
            } else {
                instance
                    .args
                    .types()
                    .last()
                    .map_or(Unknown, |ty| elements(book, ty))
            }
        }
        "core::convert::From::from" if borrowed(tr.args.type_at(1)) => {
            match adapter(book, receiver).as_deref() {
                // Vec and String call to_vec, to_owned or clone. Cow only holds the reference
                Some(VEC | STRING | COW) => Follow,
                Some(
                    "core::io::borrowed_buf::BorrowedBuf"
                    | "core::offload::RawRegion"
                    | "core::option::Option"
                    | "core::ptr::non_null::NonNull",
                ) => Follow,
                None => Follow,
                _ => Unknown,
            }
        }
        _ => Follow,
    }
}
