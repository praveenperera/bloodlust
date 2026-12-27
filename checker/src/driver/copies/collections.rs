//! Copy contracts at library trait boundaries, including element-by-element implementations

use rustc_hir::def::DefKind;
use rustc_middle::ty::{self, Instance, Ty, TyCtxt};
use std::num::NonZeroUsize;

use super::RuleBook;

#[path = "clones.rs"]
mod clones;

/// Following a body retains any charges for its elements, allocator and callbacks
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::driver) enum Decision {
    Follow,
    Duplicate(&'static str),
    Collect(NonZeroUsize),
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

/// Whether the consumer receives duplicated elements or new values
#[derive(Clone, Copy)]
enum Elements {
    Copied,
    Produced,
    Unknown,
}

/// Library iterators that duplicate borrowed items, including private adaptors
pub(in crate::driver) fn copies_items(name: &str) -> bool {
    matches!(name, COPIED | CLONED | "core::str::iter::Bytes")
}

/// Inspect both arms of Chain. A map or a user iterator defines its own output
fn elements<'tcx>(tcx: TyCtxt<'tcx>, book: &RuleBook<'tcx>, iterator: Ty<'tcx>) -> Elements {
    use Elements::{Copied, Produced, Unknown};
    let ty::Adt(def, args) = iterator.kind() else {
        return match iterator.kind() {
            ty::Ref(_, inner, _) => elements(tcx, book, *inner),
            ty::Param(_) | ty::Alias(..) | ty::Dynamic(..) => Unknown,
            _ => Produced,
        };
    };
    if !book.is_standard(def.did()) {
        return Produced;
    }
    match book.definition_key(def.did()).as_str() {
        name if copies_items(name) => Copied,
        "core::iter::adapters::map::Map" => Produced,
        "core::iter::adapters::take::Take"
        | "core::iter::adapters::skip::Skip"
        | "core::iter::adapters::rev::Rev"
        | "core::iter::adapters::filter::Filter"
        | "core::iter::adapters::step_by::StepBy"
        | "core::iter::adapters::peekable::Peekable"
        | "core::iter::adapters::fuse::Fuse"
        | "core::iter::adapters::inspect::Inspect" => elements(tcx, book, args.type_at(0)),
        "core::iter::adapters::chain::Chain" => {
            match (
                elements(tcx, book, args.type_at(0)),
                elements(tcx, book, args.type_at(1)),
            ) {
                (Unknown, _) | (_, Unknown) => Unknown,
                (Copied, _) | (_, Copied) => Copied,
                _ => Produced,
            }
        }
        // an unreviewed library wrapper can hide the adaptor behind private fields
        _ if iterator.walk().any(|arg| {
            arg.as_type()
                .is_some_and(|ty| adapter(book, ty).as_deref().is_some_and(copies_items))
        }) || super::bodies::hidden(tcx, book, iterator, &mut Default::default()) =>
        {
            Unknown
        }
        _ => Produced,
    }
}

/// A collection can store the item itself, or copy a value from a borrowed item
enum Destination {
    StoresItem,
    ConvertsItem,
    User,
    Discard,
    Unknown,
}

fn destination<'tcx>(book: &RuleBook<'tcx>, output: Ty<'tcx>, input: Ty<'tcx>) -> Destination {
    if output.is_unit() {
        return Destination::Discard;
    }
    let ty::Adt(def, args) = output.kind() else {
        return Destination::Unknown;
    };
    if !book.is_standard(def.did()) {
        return Destination::User;
    }
    let name = book.definition_key(def.did());
    if !collection(&name) {
        return Destination::Unknown;
    }
    // compare only the stored types. Allocators and hash builders are independent
    let stores_item = match name.as_str() {
        VEC | DEQUE | LIST | SET | HEAP | HASH_SET | "hashbrown::set::HashSet" => {
            args.types().next() == Some(input)
        }
        TREE | HASH_MAP | "hashbrown::map::HashMap" => {
            matches!(input.kind(), ty::Tuple(pair) if pair.iter().eq(args.types().take(2)))
        }
        _ => false,
    };
    if stores_item {
        Destination::StoresItem
    } else {
        Destination::ConvertsItem
    }
}

/// Partition and tuple Extend distribute items one at a time. Only a reviewed
/// buffer destination owns a charge. User collectors retain their own call edges
fn distribute<'tcx>(
    tcx: TyCtxt<'tcx>,
    env: ty::TypingEnv<'tcx>,
    book: &RuleBook<'tcx>,
    iterator: Ty<'tcx>,
    output: Ty<'tcx>,
    copies_per_leaf: usize,
) -> Decision {
    let elements = elements(tcx, book, iterator);
    let Some(id) = tcx.get_diagnostic_item(rustc_span::sym::IntoIteratorItem) else {
        return Decision::Unknown;
    };
    let item = Ty::new_projection(tcx, ty::IsRigid::No, id, [iterator]);
    let Ok(item) = tcx.try_normalize_erasing_regions(env, ty::Unnormalized::new(item)) else {
        return Decision::Unknown;
    };
    let mut pending = vec![(output, item)];
    let mut count = 0;
    // shared type aliases can describe exponentially many destinations
    for _ in 0..4096 {
        let Some((out, input)) = pending.pop() else {
            return NonZeroUsize::new(count).map_or(Decision::Follow, Decision::Collect);
        };
        let out = out.peel_refs();
        if let ty::Tuple(fields) = out.kind()
            && !fields.is_empty()
        {
            let ty::Tuple(items) = input.kind() else {
                return Decision::Unknown;
            };
            if fields.len() != items.len() {
                return Decision::Unknown;
            }
            pending.extend(fields.iter().zip(items.iter()));
            continue;
        }
        use Destination::{ConvertsItem, Discard, StoresItem, Unknown, User};
        match (destination(book, out, input), elements) {
            (User | Discard, _) => {}
            (Unknown, _) | (StoresItem | ConvertsItem, Elements::Unknown) => {
                return Decision::Unknown;
            }
            (StoresItem | ConvertsItem, Elements::Copied) => count += copies_per_leaf,
            (StoresItem, Elements::Produced) => {}
            (ConvertsItem, Elements::Produced) => match input.kind() {
                ty::Alias(..) | ty::Param(_) => return Decision::Unknown,
                _ if borrowed(input) => count += copies_per_leaf,
                _ => {}
            },
        }
    }
    Decision::Unknown
}

fn collect<'tcx>(tcx: TyCtxt<'tcx>, book: &RuleBook<'tcx>, iterator: Option<Ty<'tcx>>) -> Decision {
    match iterator.map(|ty| elements(tcx, book, ty)) {
        Some(Elements::Produced) => Decision::Follow,
        Some(Elements::Copied) => Decision::Collect(NonZeroUsize::MIN),
        _ => Decision::Unknown,
    }
}

/// Decide which transfer belongs to this instance before walking its callees
pub(in crate::driver) fn classify<'tcx>(
    tcx: TyCtxt<'tcx>,
    env: ty::TypingEnv<'tcx>,
    book: &RuleBook<'tcx>,
    instance: Instance<'tcx>,
    inventory: &super::bodies::Inventory,
    key: &str,
) -> Decision {
    use Decision::{Collect, Duplicate, Follow, Unknown};
    let id = instance.def_id();
    let body = inventory.decision(tcx, book, id, key);
    if body != Follow {
        return body;
    }
    if tcx.def_kind(id) != DefKind::AssocFn {
        return Follow;
    }
    let method = tcx.trait_item_of(id).unwrap_or(id);
    let Some(method) = book.trusted_key(method) else {
        return Follow;
    };
    match method.as_str() {
        // partition uses two extend_one calls in a fold. unzip passes its iterator to
        // the tuple's Extend implementation, which owns that charge instead
        "core::iter::traits::iterator::Iterator::partition" => {
            return distribute(
                tcx,
                env,
                book,
                instance.args.type_at(0),
                instance.args.type_at(1),
                2,
            );
        }
        // set operators send cloned items directly to the sorted constructor
        // whereas ordinary collection passes a consumed vector
        "alloc::collections::btree::set::BTreeSet::from_sorted_iter"
        | "core::mem::maybe_uninit::[]::write_iter"
        | "alloc::collections::vec_deque::VecDeque::extend_front"
        | "alloc::vec::Vec::splice"
        | "alloc::collections::vec_deque::VecDeque::splice" => {
            return collect(tcx, book, instance.args.types().last());
        }
        _ => (),
    }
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
            let from_iter = method.ends_with("::from_iter");
            if let ty::Tuple(fields) = receiver.kind() {
                // the unary impl maps away the tuple before extending. Larger tuples
                // delegate from_iter to extend, then distribute with extend_one
                if from_iter && fields.len() > 1 {
                    return Follow;
                }
                let Some(output) = super::super::visit::instantiate(tcx, env, instance, receiver)
                else {
                    return Unknown;
                };
                let Some(input) = instance.args.types().last() else {
                    return Unknown;
                };
                return distribute(tcx, env, book, input, output, 1);
            }
            if !name.as_deref().is_some_and(collection) {
                return if matches!(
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
            let forwards = match name.as_deref() {
                Some(HEAP | HASH_MAP | HASH_SET) => true,
                Some(BOX | DEQUE | TREE | COW) => from_iter,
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
                Collect(NonZeroUsize::MIN)
            } else {
                collect(tcx, book, instance.args.types().last())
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
