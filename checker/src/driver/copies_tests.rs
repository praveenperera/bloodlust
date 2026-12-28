//! Check the copy rule boundaries with the pinned library

use bloodlust_checker::{
    quantities::{Count, Movement, Quantities},
    report::Verdict,
};

use super::{analyze, reports, result};

#[test]
fn buffer_operations_are_logical_and_keep_their_call_sites() {
    let text = r#"
        use std::{rc::Rc,sync::Arc,borrow::Cow};
        #[root] fn copied(a: &[u8], b: &mut [u8]) { b.copy_from_slice(a); }
        #[root] fn cloned(a: &[u8], b: &mut [u8]) { b.clone_from_slice(a); }
        #[root] fn extend(a: &[u8], b: &mut Vec<u8>) { b.extend_from_slice(a); }
        #[root] fn borrowed(a:&[u8], b:&mut Vec<u8>) { b.extend(a); }
        #[root] fn consumed(a:Vec<u8>, b:&mut Vec<u8>) { b.extend(a); }
        #[root] fn vector(a: &[u8]) -> Vec<u8> { a.to_vec() }
        #[root] fn owned(a: &[u8]) -> Vec<u8> { a.to_owned() }
        #[root] fn text(a: &str) -> String { a.to_owned() }
        #[root] fn printed(a: &str) -> String { a.to_string() }
        #[root] fn vec_clone(a: &Vec<u8>) -> Vec<u8> { a.clone() }
        #[root] fn string_clone(a: &String) -> String { a.clone() }
        #[root] fn box_clone(a: &Box<[u8]>) -> Box<[u8]> { a.clone() }
        #[root] fn raw(a: &[u8;2], b: &mut [u8;2]) {
            unsafe { std::ptr::copy_nonoverlapping(a.as_ptr(),b.as_mut_ptr(),2) }
        }
        #[root] fn raw_method(a: &[u8;2], b: &mut [u8;2]) {
            unsafe { a.as_ptr().copy_to_nonoverlapping(b.as_mut_ptr(),2) }
        }
        #[derive(Clone)] struct Header { bytes: Vec<u8> }
        #[root] fn hidden(h: &Header) -> Header { h.clone() }
        #[root] fn cow(c: Cow<'_,str>) -> String { c.into_owned() }
        #[root] fn resize(a: &mut Vec<Vec<u8>>, n: usize) { a.resize(n,vec![]); }
        #[root] fn iter(a: &[String]) -> Vec<String> { a.iter().cloned().collect() }
        #[root] fn moved(a: Vec<u8>, b: u16) -> (Vec<u8>,u16) { (a,b) }
        #[root] fn shared(a: Rc<u8>,b: Arc<u8>) -> (Rc<u8>,Arc<u8>) { (a.clone(),b.clone()) }
        #[root] fn format_num(n:u8) -> String { format!("value: {n}") }
        #[root] fn shift(v: &mut Vec<u8>) { v.insert(0,5); v.remove(0); drop(v.drain(..1)); }
        #[root] fn grow(v: &mut Vec<u8>) { v.push(1); }
        #[root] fn twice(a: &[u8]) -> (Vec<u8>,Vec<u8>) { (a.to_vec(),a.to_vec()) }
        #[root] fn looped(a: &[u8],n: usize) { for _ in 0..n { drop(a.to_vec()); } }
        #[allowed] fn allowed(a: &[u8]) -> Vec<u8> { a.to_vec() }
    "#
    .replace(
        "#[root]",
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]"#,
    )
    .replace(
        "#[allowed]",
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=1))]"#,
    );
    let roots = reports(analyze(&text));
    for root in &roots {
        let name = root.path().as_str().rsplit("::").next().unwrap();
        let Quantities::Checked {
            prefixes,
            operations,
            ..
        } = result(&roots, name)
        else {
            panic!()
        };
        let expected = match name {
            "moved" | "consumed" | "shared" | "format_num" | "shift" | "grow" => 0,
            "twice" => 2,
            "looped" | "resize" | "iter" => {
                assert!(
                    matches!(prefixes.copies, Count::Repeated { .. }),
                    "{name} {:?}",
                    prefixes.copies
                );
                assert_eq!(root.verdict(), Verdict::Fail);
                assert!(!operations.is_empty());
                continue;
            }
            _ => 1,
        };
        assert_eq!(
            prefixes.copies,
            Count::Finite { maximum: expected },
            "{name} {operations:?}"
        );
        assert_eq!(
            root.verdict(),
            if expected == 0 || name == "allowed" {
                Verdict::Pass
            } else {
                Verdict::Fail
            },
            "{name} {:?}",
            root.findings()
        );
        if expected != 0 {
            assert!(
                operations
                    .iter()
                    .any(|op| op.path.iter().any(|p| p.site.is_some())),
                "{name}"
            );
        }
        if name == "hidden" {
            assert!(operations.iter().any(
                |op| matches!(&op.movement,Movement::Copy {buffer} if buffer=="Vec")
                    && op.path.len() > 1
            ));
        }
        if name == "shift" || name == "grow" {
            assert!(
                matches!(prefixes.relocations,Count::Finite {maximum} if maximum>0),
                "{name} {:?}",
                prefixes.relocations
            );
        }
    }
    assert_eq!(roots.len(), 26);
}

#[test]
fn missing_copy_review_is_local_to_the_new_clause() {
    let text = r#"
        #[bloodlust_check_run_1::v2(schema=2,effects(env),alloc="unlimited",clauses())]
        fn plain() { drop(std::env::var_os("HOME")); }
        #[bloodlust_check_run_1::v2(schema=2,effects(env),alloc="unlimited",clauses(copies=2))]
        fn limited() { drop(std::env::var_os("HOME")); }
    "#;
    let roots = reports(analyze(text));
    for root in roots {
        let Quantities::Checked { prefixes, .. } = root.bounds() else {
            panic!()
        };
        assert!(
            matches!(prefixes.copies, Count::Unknown { .. }),
            "{prefixes:?}"
        );
        assert_eq!(
            root.verdict(),
            if root.path().as_str().ends_with("plain") {
                Verdict::Pass
            } else {
                Verdict::Fail
            }
        );
    }
}

#[test]
fn more_slice_and_pointer_forms_and_their_negative_controls() {
    let text = super::marked(
        r#"
        #![feature(allocator_ext)]
        use std::{alloc::{Allocator,Layout,AllocError},ptr::NonNull};
        struct Storage;
        unsafe impl Allocator for Storage {
            fn allocate(&self,_:Layout) -> Result<NonNull<[u8]>,AllocError> {Err(AllocError)}
            unsafe fn deallocate(&self,_:NonNull<u8>,_:Layout) {}
        }
        struct Refuse;
        unsafe impl std::alloc::GlobalAlloc for Refuse {
            unsafe fn alloc(&self,_:Layout)->*mut u8 {std::ptr::null_mut()}
            unsafe fn dealloc(&self,_:*mut u8,_:Layout) {}
            unsafe fn realloc(&self,_:*mut u8,_:Layout,_:usize)->*mut u8 {std::ptr::null_mut()}
        }
        #[root] fn resize(p:*mut u8,l:Layout,n:usize)->*mut u8 {
            unsafe {std::alloc::GlobalAlloc::realloc(&Refuse,p,l,n)}
        }
        #[root] fn custom(v:&mut Vec<u8,Storage>) {v.push(1);}
        #[root] fn within(b:&mut [u8]) {b.copy_within(0..1,1);}
        #[root] fn extend(b:&mut Vec<u8>) {b.extend_from_within(..);}
        #[root] fn allocate(b:&[u8]) -> Vec<u8> {b.to_vec_in(std::alloc::Global)}
        #[root] fn append(b:&mut String,s:&str) {b.push_str(s);}
        #[root] fn overlap(b:&mut [u8;4]) {unsafe {std::ptr::copy(b.as_ptr(),b.as_mut_ptr().add(1),3);}}
        #[root] fn insert(b:&mut Vec<u8>) {b.insert(0,1);}
        #[root] fn remove(b:&mut Vec<u8>) {b.remove(0);}
        #[root] fn drain(b:&mut Vec<u8>) {drop(b.drain(0..1));}
        #[root] fn fake() { struct Vec; impl Vec {fn clone(&self) {}} Vec.clone(); }
        #[root] fn scalar(b:&Box<u32>) -> Box<u32> {b.clone()}
    "#,
    );
    let roots = reports(analyze(&text));
    assert_eq!(roots.len(), 12);
    for root in &roots {
        let name = root.path().as_str().rsplit("::").next().unwrap();
        let Quantities::Checked { prefixes, .. } = root.bounds() else {
            panic!()
        };
        let shift = matches!(name, "insert" | "remove" | "drain" | "custom" | "resize");
        let maximum = u64::from(!shift && !matches!(name, "fake" | "scalar"));
        assert_eq!(prefixes.copies, Count::Finite { maximum }, "{name}");
        if shift {
            assert!(
                matches!(prefixes.relocations,Count::Finite{maximum} if maximum>=1),
                "{name} {prefixes:?}"
            );
        }
    }
}

#[test]
fn an_unreviewed_library_transfer_is_not_free() {
    let roots = reports(analyze(
        r#"
        #[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]
        fn repeat(bytes:&[u8], n:usize) -> Vec<u8> { bytes.repeat(n) }
    "#,
    ));
    let Quantities::Checked { prefixes, .. } = result(&roots, "repeat") else {
        panic!()
    };
    assert!(
        matches!(
            prefixes.copies,
            Count::Unknown { .. } | Count::Repeated { .. }
        ),
        "{prefixes:?}"
    );
    assert_eq!(roots[0].verdict(), Verdict::Fail);
}

#[test]
fn collection_inventory() {
    use crate::driver::{
        copies::collections,
        rules::RuleBook,
        tests::{Source, Workspace},
    };
    use rustc_hir::def::DefKind;
    use rustc_middle::ty;
    use rustc_span::def_id::{DefId, DefIndex};
    let source = Source {
        name: "sample",
        package: "sample",
        text: "",
        dependencies: &[],
        is_inlined: false,
    };
    Workspace::new().compile(&source, |tcx| {
        let book = RuleBook::new(tcx);
        let mut totals = [0; 3];
        for &krate in tcx.crates(()) {
            if !matches!(
                tcx.crate_name(krate).as_str(),
                "alloc" | "std" | "hashbrown"
            ) {
                continue;
            }
            for index in 0..tcx.num_extern_def_ids(krate) {
                let id = DefId {
                    krate,
                    index: DefIndex::from_usize(index),
                };
                if !matches!(tcx.def_kind(id), DefKind::Impl { .. }) {
                    continue;
                }
                let Some(tr) = tcx.impl_opt_trait_ref(id) else {
                    continue;
                };
                let tr = tr.skip_binder();
                let reviewed = match book.definition_key(tr.def_id).as_str() {
                    // check every receiver, including smart pointers and private storage types
                    "core::clone::Clone" => {
                        totals[0] += 1;
                        collections::clone_review(&book, tr.self_ty()).is_some()
                    }
                    "core::iter::traits::collect::Extend"
                    | "core::iter::traits::collect::FromIterator" => {
                        totals[1] += 1;
                        if matches!(tr.args.type_at(1).kind(), ty::Ref(..)) {
                            totals[2] += 1;
                        }
                        let def = tr.self_ty().ty_adt_def().expect("new kind of receiver");
                        collections::collection(&book.definition_key(def.did()))
                    }
                    _ => continue,
                };
                assert!(reviewed, "missing copy review for {tr:?}");
            }
        }
        assert_eq!(totals, [190, 77, 22]);
    });
}

#[test]
fn collection_operations() {
    let source = r#"
use std::collections::*;
use std::rc::Rc;
use std::sync::Arc;

#[root] pub fn deque_clone(a: &VecDeque<u8>) -> VecDeque<u8> { a.clone() }
#[root] pub fn btree_clone(a: &BTreeMap<u8, u8>) -> BTreeMap<u8, u8> { a.clone() }
#[root] pub fn btree_set_clone(a: &BTreeSet<u8>) -> BTreeSet<u8> { a.clone() }
#[root] pub fn list_clone(a: &LinkedList<u8>) -> LinkedList<u8> { a.clone() }
#[root] pub fn heap_clone(a: &BinaryHeap<u8>) -> BinaryHeap<u8> { a.clone() }
#[root] pub fn map_clone(a: &HashMap<u8, u8>) -> HashMap<u8, u8> { a.clone() }
#[root] pub fn deque_extend(a: &[u8], out: &mut VecDeque<u8>) { out.extend(a) }
#[root] pub fn deque_from(a: &[u8; 64]) -> VecDeque<u8> { VecDeque::from(*a) }
#[root] pub fn vec_extend(a: &[u8], out: &mut Vec<u8>) { out.extend(a) }
#[root] pub fn copied_collect(a: &[u8]) -> Vec<u8> { a.iter().copied().collect() }
#[root] pub fn cloned_collect(a: &[u64]) -> Vec<u64> { a.iter().cloned().collect() }
#[root] pub fn cloned_boxed(a: &[u64]) -> Box<[u64]> { a.iter().cloned().collect() }
#[root] pub fn cloned_rc(a: &[u64]) -> Rc<[u64]> { a.iter().cloned().collect() }
#[root] pub fn copied_extend(a: &[u8], out: &mut Vec<u8>) { out.extend(a.iter().copied()) }
#[root] pub fn copied_deque(a: &[u8]) -> VecDeque<u8> { a.iter().copied().collect() }
#[root] pub fn chars_collect(a: &str) -> String { a.chars().collect() }
#[root] pub fn arc_from(a: &[u8]) -> Arc<[u8]> { Arc::from(a) }
#[root] pub fn vec_from(a: &[u8]) -> Vec<u8> { Vec::from(a) }
#[root] pub fn concat(a: &[Vec<u8>]) -> Vec<u8> { a.concat() }
#[root] pub fn splice(a: &[u8], out: &mut Vec<u8>) { out.splice(0..0, a.iter().copied()); }
#[root] pub fn rc_make_mut(a: &mut Rc<[u8]>) { Rc::make_mut(a); }
#[root] pub fn cow(a: std::borrow::Cow<'_, str>) -> String { a.into_owned() }
#[root] pub fn array_clone(a: &Box<[u8; 4096]>) -> Box<[u8; 4096]> { a.clone() }
#[root] pub fn clone_from(a: &[Vec<u8>; 2], out: &mut [Vec<u8>; 2]) { out.clone_from(a) }
#[root] pub fn swap_with(a: &mut [u8], b: &mut [u8]) { a.swap_with_slice(b) }

#[root] pub fn clean_rc(a: &Arc<Vec<u8>>) -> Arc<Vec<u8>> { a.clone() }
#[root] pub fn clean_map(a: &[u8]) -> Vec<usize> { a.iter().map(|&b| usize::from(b) + 1).collect() }
#[root] pub fn clean_move(a: Vec<u8>, out: &mut VecDeque<Vec<u8>>) { out.push_back(a) }
#[root] pub fn clean_option(a: Option<u32>) -> Option<u32> { a.clone() }
#[root] fn adapt(a:&[u8]) -> Vec<u8> { a.iter().copied().take(3).skip(1).rev().filter(|x|*x>4).chain(std::iter::once(0)).step_by(2).peekable().fuse().inspect(|_|{}).collect() }
#[root] fn mapped(a:&[u8]) -> Vec<u8> {a.iter().copied().map(|x|x+1).collect()}
#[root] fn manual(a:&[u8]) -> Vec<u8> {let mut v=Vec::new(); for x in a {v.push(*x);} v}
#[root] fn deref(a:&[u8]) -> Vec<u8> {a.iter().map(|x| *x).collect()}
#[root] fn refs<'a>(a:&'a [u8], out:&mut Vec<&'a u8>) {out.extend(a.iter());}
#[root] fn both(a:&[u8]) -> Vec<u8> {a.iter().copied().chain(a.iter().copied()).collect()}
#[root] fn right(a:&[u8]) -> Vec<u8> {std::iter::once(0).chain(a.iter().cloned()).collect()}
#[root] fn left(a:&[u8]) -> Vec<u8> {a.iter().copied().chain(std::iter::once(0)).collect()}
#[root] fn list_from(a:&LinkedList<u8>,b:&mut LinkedList<u8>) {b.clone_from(a);}
#[root] fn deque_from_clone(a:&VecDeque<u8>,b:&mut VecDeque<u8>) {b.clone_from(a);}
#[root] fn tree_from(a:&BTreeMap<u8,u8>,b:&mut BTreeMap<u8,u8>) {b.clone_from(a);}
#[root] fn vec_from_clone(a:&Vec<u8>,b:&mut Vec<u8>) {b.clone_from(a);}
#[root] fn tuple(a:&(Option<u8>,u32))->(Option<u8>,u32){a.clone()}
#[root] fn tuple_vec(a:&(Option<Vec<u8>>,u32))->(Option<Vec<u8>>,u32){a.clone()}
#[root] fn nested_map(a:&[u8]) -> Vec<u8> {a.iter().copied().map(|x|x).filter(|_| true).collect()}
#[root] fn from_iter(a:&[u8])->Vec<u8> {Vec::from_iter(a.iter().copied())}
#[root] fn heap_collect(a:&[u8])->BinaryHeap<u8>{a.iter().copied().collect()}
#[root] fn heap_extend(a:&[u8],b:&mut BinaryHeap<u8>){b.extend(a);}
#[root] fn list_extend(a:&[u8],b:&mut LinkedList<u8>){b.extend(a);}
#[root] fn char_extend(a:&[char],b:&mut String){b.extend(a);}
#[root] fn collected_list(a:&[u8])->LinkedList<u8> {a.iter().copied().collect()}
#[root] fn cloned_string(a:&[char])->String{a.iter().cloned().collect()}
#[root] fn cloned_slice(a:&[u8],out:&mut Vec<u8>){a.clone_into(out);}
#[root] fn unknown_from(a:&std::time::Duration,b:&mut std::time::Duration) {b.clone_from(a);}
#[root] fn unknown_clone(a:&std::time::Duration)->std::time::Duration {a.clone()}
#[root] fn wrap(a:&mut VecDeque<u8>) { a.push_front(3); a.remove(2); a.insert(2,1); a.make_contiguous(); }
"#;
    use crate::driver::tests::{ExpansionLimits, Source, Workspace, try_analyze_in};
    let text = source.replace(
        "#[root]",
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]"#,
    );
    for is_inlined in [false, true] {
        let source = Source {
            name: "sample",
            package: "sample",
            text: &text,
            dependencies: &[],
            is_inlined,
        };
        let roots =
            reports(try_analyze_in(&Workspace::new(), &source, ExpansionLimits::DEFAULT).unwrap());
        assert_eq!(roots.len(), 55);
        let mut failures = Vec::new();
        for root in &roots {
            let Quantities::Checked {
                prefixes,
                operations,
                ..
            } = root.bounds()
            else {
                panic!()
            };
            let name = root.path().as_str().rsplit("::").next().unwrap();
            let expected = match name {
                "clean_rc" | "clean_map" | "clean_move" | "clean_option" | "chars_collect"
                | "array_clone" | "swap_with" | "mapped" | "nested_map" | "wrap" | "manual"
                | "deref" | "refs" | "tuple" => 0,
                "map_clone" | "deque_from" | "cloned_rc" | "arc_from" | "splice"
                | "rc_make_mut" | "unknown_from" | "unknown_clone" => {
                    assert!(
                        matches!(prefixes.copies, Count::Unknown { .. }),
                        "{name}: {prefixes:?}"
                    );
                    assert_eq!(root.verdict(), Verdict::Fail);
                    continue;
                }
                "concat" | "clone_from" => {
                    assert!(
                        matches!(prefixes.copies, Count::Repeated { .. }),
                        "{name}: {prefixes:?}"
                    );
                    assert_eq!(root.verdict(), Verdict::Fail);
                    continue;
                }
                _ => 1,
            };
            if prefixes.copies != (Count::Finite { maximum: expected })
                || (root.verdict() == Verdict::Pass) != (expected == 0)
            {
                failures.push(format!(
                    "{name}: {:?} {:?}",
                    prefixes.copies,
                    operations
                        .iter()
                        .filter(|op| matches!(op.movement, Movement::Copy { .. }))
                        .map(|op| &op.name)
                        .collect::<Vec<_>>()
                ));
            }
            if expected == 1 {
                assert!(
                    operations
                        .iter()
                        .any(|op| matches!(op.movement, Movement::Copy { .. })
                            && op.path.iter().any(|point| point.site.is_some())),
                    "{name}: no copy site"
                );
            }
            if matches!(name, "wrap" | "clean_move") {
                assert!(
                    matches!(prefixes.relocations,Count::Finite{maximum} if maximum>0),
                    "{name}: {prefixes:?}"
                );
            }
        }
        assert!(
            failures.is_empty(),
            "inlined {is_inlined}: {}",
            failures.join("\n")
        );
    }
}

#[test]
fn body_inventory() {
    use crate::driver::{
        copies::bodies,
        rules::RuleBook,
        tests::{Source, Workspace},
    };
    use rustc_hir::def::DefKind;
    use rustc_span::def_id::{DefId, DefIndex};
    let source = Source {
        name: "sample",
        package: "sample",
        text: "",
        dependencies: &[],
        is_inlined: false,
    };
    Workspace::new().compile(&source, |tcx| {
        let book = RuleBook::new(tcx);
        let mut count = 0;
        let mut checked_omission = false;
        let mut candidates = 0;
        let mut iterators = 0;
        let mut routes = std::collections::BTreeSet::new();
        for &krate in tcx.crates(()) {
            if !matches!(
                tcx.crate_name(krate).as_str(),
                "alloc" | "std" | "hashbrown" | "core"
            ) {
                continue;
            }
            for index in 0..tcx.num_extern_def_ids(krate) {
                let id = DefId {
                    krate,
                    index: DefIndex::from_usize(index),
                };
                match tcx.def_kind(id) {
                    DefKind::Impl { .. } if let Some(tr) = tcx.impl_opt_trait_ref(id) => {
                        let tr = tr.skip_binder();
                        if book.definition_key(tr.def_id)
                            == "core::iter::traits::iterator::Iterator"
                            && bodies::hidden(tcx, &book, tr.self_ty(), &mut Default::default())
                        {
                            let receiver = tr
                                .self_ty()
                                .ty_adt_def()
                                .expect("new iterator representation");
                            let name = book.definition_key(receiver.did());
                            assert!(
                                crate::driver::copies::collections::copies_items(&name),
                                "unreviewed iterator {name}"
                            );
                            iterators += 1;
                        }
                    }
                    DefKind::AssocFn | DefKind::Fn | DefKind::Closure
                        if tcx.is_mir_available(id) =>
                    {
                        count += 1;
                        let mir = tcx.optimized_mir(id);
                        audit_forwarders(tcx, &book, mir, &mut routes);
                        if bodies::requires_review(tcx, mir) {
                            let name = book.definition_key(id);
                            assert!(
                                bodies::review(&name).is_some(),
                                "unreviewed element transfers in {name}"
                            );
                            if name == "core::mem::maybe_uninit::[]::write_clone_of_slice" {
                                // simulate a new library path for the same transfer
                                let decision = bodies::Inventory::default()
                                    .decision(tcx, &book, id, "new_path");
                                assert_eq!(
                                    decision,
                                    crate::driver::copies::collections::Decision::Unknown
                                );
                                checked_omission = true;
                            }
                            candidates += 1;
                        }
                    }
                    _ => (),
                }
            }
        }
        assert!(checked_omission);
        assert_eq!((count, candidates, iterators), (31028, 206, 3));
        let expected = PRIVATE_ROUTES
            .iter()
            .map(|&(callee, caller)| (callee.to_owned(), caller.to_owned()))
            .collect();
        assert_eq!(routes, expected);
    });
}

// a new caller could bypass the operation that owns a raw transfer
const PRIVATE_ROUTES: &[(&str, &str)] = &[
    (
        "<alloc::vec::Vec as alloc::vec::spec_extend::SpecExtend>::spec_extend",
        "alloc::vec::Vec::extend_from_slice",
    ),
    (
        "alloc::collections::SpecExtend::spec_extend",
        "<alloc::collections::linked_list::LinkedList as core::iter::traits::collect::Extend>::extend",
    ),
    (
        "alloc::collections::vec_deque::SpecExtendFromWithin::spec_extend_from_within",
        "alloc::collections::vec_deque::VecDeque::extend_from_within",
    ),
    (
        "alloc::collections::vec_deque::SpecExtendFromWithin::spec_prepend_from_within",
        "alloc::collections::vec_deque::VecDeque::prepend_from_within",
    ),
    (
        "alloc::collections::vec_deque::VecDeque::copy_slice",
        "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::spec_extend::SpecExtend>::spec_extend",
    ),
    (
        "alloc::collections::vec_deque::VecDeque::copy_slice",
        "alloc::collections::vec_deque::VecDeque::append",
    ),
    (
        "alloc::collections::vec_deque::VecDeque::copy_slice",
        "alloc::collections::vec_deque::spec_extend::prepend",
    ),
    (
        "alloc::collections::vec_deque::VecDeque::copy_slice_reversed",
        "alloc::collections::vec_deque::spec_extend::prepend_reversed",
    ),
    (
        "alloc::collections::vec_deque::VecDeque::copy_slice_reversed::copy_nonoverlapping_reversed",
        "alloc::collections::vec_deque::VecDeque::copy_slice_reversed",
    ),
    (
        "alloc::collections::vec_deque::spec_extend::SpecExtend::spec_extend",
        "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::spec_extend::SpecExtend>::spec_extend",
    ),
    (
        "alloc::collections::vec_deque::spec_extend::SpecExtend::spec_extend",
        "<alloc::collections::vec_deque::VecDeque as core::iter::traits::collect::Extend>::extend",
    ),
    (
        "alloc::collections::vec_deque::spec_extend::SpecExtendFront::spec_extend_front",
        "alloc::collections::vec_deque::VecDeque::extend_front",
    ),
    (
        "alloc::collections::vec_deque::spec_extend::prepend",
        "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::spec_extend::SpecExtendFront>::spec_extend_front",
    ),
    (
        "alloc::collections::vec_deque::spec_extend::prepend_reversed",
        "<alloc::collections::vec_deque::VecDeque as alloc::collections::vec_deque::spec_extend::SpecExtendFront>::spec_extend_front",
    ),
    (
        "alloc::slice::SpecCloneIntoVec::clone_into",
        "<[] as alloc::borrow::ToOwned>::clone_into",
    ),
    (
        "alloc::slice::SpecCloneIntoVec::clone_into",
        "<alloc::vec::Vec as core::clone::Clone>::clone_from",
    ),
    (
        "alloc::slice::[]::to_vec_in::ConvertVec::to_vec",
        "alloc::slice::[]::to_vec_in",
    ),
    (
        "alloc::vec::ExtendFromWithinSpec::spec_extend_from_within",
        "alloc::vec::Vec::extend_from_within",
    ),
    (
        "alloc::vec::Vec::append_elements",
        "<alloc::vec::Vec as alloc::vec::spec_extend::SpecExtend>::spec_extend",
    ),
    (
        "alloc::vec::Vec::append_elements",
        "alloc::vec::Vec::append",
    ),
    (
        "alloc::vec::Vec::append_elements_unreserved",
        "alloc::vec::Vec::append_elements",
    ),
    (
        "alloc::vec::spec_extend::SpecExtend::spec_extend",
        "<alloc::vec::Vec as alloc::vec::spec_extend::SpecExtend>::spec_extend",
    ),
    (
        "alloc::vec::spec_extend::SpecExtend::spec_extend",
        "<alloc::vec::Vec as alloc::vec::spec_from_iter::SpecFromIter>::from_iter",
    ),
    (
        "alloc::vec::spec_extend::SpecExtend::spec_extend",
        "<alloc::vec::Vec as alloc::vec::spec_from_iter_nested::SpecFromIterNested>::from_iter",
    ),
    (
        "alloc::vec::spec_extend::SpecExtend::spec_extend",
        "<alloc::vec::Vec as core::iter::traits::collect::Extend>::extend",
    ),
    (
        "alloc::vec::spec_extend::SpecExtend::spec_extend",
        "alloc::vec::Vec::extend_from_slice",
    ),
    (
        "core::clone::uninit::CopySpec::clone_one",
        "<_ as core::clone::CloneToUninit>::clone_to_uninit",
    ),
    (
        "core::slice::CloneFromSpec::spec_clone_from",
        "core::slice::[]::clone_from_slice",
    ),
    (
        "core::slice::copy_from_slice_impl",
        "<[] as core::slice::CloneFromSpec>::spec_clone_from",
    ),
    (
        "core::slice::copy_from_slice_impl",
        "core::slice::[]::copy_from_slice",
    ),
];

#[test]
fn collection_destinations_and_direct_transfers() {
    use crate::driver::tests::{ExpansionLimits, Source, Workspace, try_analyze_in};
    let text = r#"
    #![feature(deque_extend_front,maybe_uninit_fill)]
    use std::{collections::*,mem::MaybeUninit};
    #[derive(Clone)] pub struct X(pub u8);
    struct Wrap<'a>(std::iter::Copied<std::slice::Iter<'a,u8>>);
    impl Iterator for Wrap<'_> {type Item=u8;fn next(&mut self)->Option<u8>{self.0.next()}}

    #[zero] fn unzip(a:&[(u8,u8)])->(Vec<u8>,Vec<u8>){a.iter().copied().unzip()}
    #[zero] fn tuple(a:&[(u8,u8)])->(Vec<u8>,Vec<u8>){a.iter().copied().collect()}
    #[zero] fn partition(a:&[u8])->(Vec<u8>,Vec<u8>){a.iter().copied().partition(|x|*x>3)}
    #[one] fn too_few(a:&[u8])->(Vec<u8>,Vec<u8>){a.iter().copied().partition(|x|*x>3)}
    #[zero] fn triple(a:&[(u8,u8,u8)])->(Vec<u8>,Vec<u8>,Vec<u8>){a.iter().cloned().collect()}
    #[zero] fn unary(a:&[(u8,)])->(Vec<u8>,){a.iter().cloned().collect()}
    #[zero] fn nested(a:&[(u8,(u8,u8))])->(Vec<u8>,(Vec<u8>,Vec<u8>)){a.iter().copied().unzip()}
    #[zero] fn mapped_unzip(a:&[(u8,u8)])->(Vec<u8>,Vec<u8>){a.iter().map(|&(x,y)|(y,x)).unzip()}
    #[zero] fn borrowed_split(a:&[u8])->(Vec<u8>,Vec<u8>){a.iter().partition(|x|**x>3)}
    #[zero] fn ref_split(a:&[u8])->(Vec<&u8>,Vec<&u8>){a.iter().partition(|x|**x>3)}
    #[zero] fn mixed(a:&[u8])->(Vec<u8>,Vec<&u8>){a.iter().zip(a.iter()).unzip()}
    #[zero] fn mapped_partition(a:&[u8])->(Vec<u8>,Vec<u8>){a.iter().copied().map(|x|x+1).partition(|x|*x>3)}
    #[zero] fn bytes(a:&str)->Vec<u8>{a.bytes().collect()}
    #[zero] fn bytes_copied(a:&str)->Vec<u8>{a.as_bytes().iter().copied().collect()}
    #[zero] fn bytes_extend(a:&str,v:&mut Vec<u8>){v.extend(a.bytes())}
    #[zero] fn deque_bytes(a:&str,v:&mut VecDeque<u8>){v.extend(a.bytes())}
    #[zero] fn mapped_bytes(a:&str)->Vec<u8>{a.bytes().map(|x|x+1).collect()}
    #[zero] fn wrapped(a:&[u8])->Vec<u8>{Wrap(a.iter().copied()).collect()}
    #[zero] fn wrapped_rev(a:&[u8])->Vec<u8>{Wrap(a.iter().copied()).take(3).collect()}
    #[zero] fn front(a:&[u8],v:&mut VecDeque<u8>){v.extend_front(a.iter().copied().filter(|_|true))}
    #[zero] fn front_map(a:&[u8],v:&mut VecDeque<u8>){v.extend_front(a.iter().map(|x|*x))}

    #[zero] fn front_slice(a:&[u8],v:&mut VecDeque<u8>){v.extend_front(a.iter().copied())}
    #[zero] fn front_rev(a:&[u8],v:&mut VecDeque<u8>){v.extend_front(a.iter().copied().rev())}
    #[zero] fn within(v:&mut VecDeque<u8>){v.extend_from_within(..)}
    #[zero] fn prepend(v:&mut VecDeque<u8>){v.prepend_from_within(..)}
    #[zero] fn write_iter(a:&[u8],out:&mut [MaybeUninit<u8>]){out.write_iter(a.iter().copied());}
    #[zero] fn write_mapped(a:&[u8],out:&mut [MaybeUninit<u8>]){out.write_iter(a.iter().map(|x| *x));}
    #[zero] fn write_clone(a:&[X],out:&mut [MaybeUninit<X>]){out.write_clone_of_slice(a);}
    #[zero] fn write_copy(a:&[u8],out:&mut [MaybeUninit<u8>]){out.write_copy_of_slice(a);}
    #[zero] fn clone_slice(a:&[X],out:&mut [X]){out.clone_from_slice(a);}
    #[zero] fn fill(out:&mut [X]){out.fill(X(1));}
    #[zero] fn resize(out:&mut Vec<X>){out.resize(15,X(1));}

    #[zero] fn try_remove(v:&mut Vec<u8>)->Option<u8>{v.try_remove(0)}
    #[zero] fn remove(v:&mut Vec<u8>)->u8{v.remove(0)}
    #[zero] fn insert_mut(v:&mut Vec<u8>){*v.insert_mut(0,1)=2;}
    #[zero] fn insert(v:&mut Vec<u8>){v.insert(0,1);}
    #[zero] fn drain_param(d:std::vec::Drain<'_,u8>){drop(d)}
    #[zero] fn drain(v:&mut Vec<u8>){drop(v.drain(..1))}
    #[zero] fn forget(v:&mut Vec<u8>){std::mem::forget(v.drain(..1))}
    #[zero] fn push_mut(v:&mut Vec<u8>){*v.push_mut(1)=2;}
    #[zero] fn deque_insert_mut(v:&mut VecDeque<u8>){*v.insert_mut(1,1)=2;}
    #[zero] fn deque_insert(v:&mut VecDeque<u8>){v.insert(1,1);}
    #[zero] fn append(v:&mut Vec<u8>,a:&mut Vec<u8>){v.append(a)}
    #[zero] fn append_deque(v:&mut VecDeque<u8>,a:&mut VecDeque<u8>){v.append(a)}
    #[zero] fn swap(a:&mut [u8],b:&mut [u8]){a.swap_with_slice(b)}
    #[zero] fn sort(a:&mut [u32]){a.sort()}

    #[one] fn cow(a:&[u8])->std::borrow::Cow<'_,[u8]>{a.iter().copied().collect()}
    #[one] fn tree(a:&[u32])->BTreeSet<u32>{a.iter().copied().collect()}
    #[one] fn tree_map(a:&[(u32,u32)])->BTreeMap<u32,u32>{a.iter().copied().collect()}
    #[zero] fn tree_clone(a:&BTreeSet<u32>)->BTreeSet<u32>{a.iter().cloned().collect()}
    #[zero] fn union(a:&BTreeSet<u32>,b:&BTreeSet<u32>)->BTreeSet<u32>{a|b}
    #[zero] fn intersection(a:&BTreeSet<u32>,b:&BTreeSet<u32>)->BTreeSet<u32>{a&b}
    #[zero] fn difference(a:&BTreeSet<u32>,b:&BTreeSet<u32>)->BTreeSet<u32>{a-b}
    #[zero] fn symmetric_difference(a:&BTreeSet<u32>,b:&BTreeSet<u32>)->BTreeSet<u32>{a^b}
    #[zero] fn owned(a:[u32;4])->BTreeSet<u32>{a.into()}
    #[zero] fn mapped_tree(a:&[u32])->BTreeSet<u32>{a.iter().map(|x|x+1).collect()}
    "#;
    let count = text.matches("#[zero]").count() + text.matches("#[one]").count();
    let text = text
        .replace(
            "#[zero]",
            r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]"#,
        )
        .replace(
            "#[one]",
            r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=1))]"#,
        );
    let mut failures = vec![];
    for is_inlined in [false, true] {
        let source = Source {
            name: "sample",
            package: "sample",
            text: &text,
            dependencies: &[],
            is_inlined,
        };
        let roots =
            reports(try_analyze_in(&Workspace::new(), &source, ExpansionLimits::DEFAULT).unwrap());
        assert_eq!(roots.len(), count);
        for root in &roots {
            let name = root.path().as_str().rsplit("::").next().unwrap();
            let Quantities::Checked {
                prefixes,
                operations,
                ..
            } = root.bounds()
            else {
                panic!()
            };
            let maximum = match name {
                "union" | "intersection" | "difference" | "symmetric_difference" => 1,
                "front_slice" | "front_rev" | "within" | "prepend" | "write_iter" => 1,
                "mixed" => 1,
                "borrowed_split" | "unzip" | "partition" | "tuple" | "too_few" => 2,
                "triple" | "nested" => 3,
                "bytes" | "bytes_copied" | "bytes_extend" | "deque_bytes" | "write_clone"
                | "write_copy" | "clone_slice" | "front" | "unary" | "cow" | "tree"
                | "tree_map" | "tree_clone" => 1,
                _ => 0,
            };
            let shifts = match name {
                "remove" | "try_remove" | "drain" | "drain_param" | "push_mut" => Some(1),
                "insert" | "insert_mut" => Some(2),
                "forget" => Some(0),
                _ => None,
            };
            let pass = maximum == 0 || matches!(name, "cow" | "tree" | "tree_map");
            if prefixes.copies != (Count::Finite { maximum })
                || shifts.is_some_and(|maximum| prefixes.relocations != (Count::Finite { maximum }))
                || (root.verdict() == Verdict::Pass) != pass
            {
                failures.push(format!(
                    "{is_inlined} {name} {:?} {:?} {:?}",
                    prefixes.copies,
                    prefixes.relocations,
                    operations
                        .iter()
                        .filter(|op| matches!(op.movement, Movement::Copy { .. }))
                        .map(|op| &op.name)
                        .collect::<Vec<_>>()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn audit_forwarders<'tcx>(
    tcx: rustc_middle::ty::TyCtxt<'tcx>,
    book: &crate::driver::rules::RuleBook<'tcx>,
    body: &rustc_middle::mir::Body<'tcx>,
    routes: &mut std::collections::BTreeSet<(String, String)>,
) {
    use rustc_middle::{mir::TerminatorKind, ty};
    let mut inspect = |callee: rustc_span::def_id::DefId,
                       scope: Option<rustc_middle::mir::SourceScope>| {
        let Some(sym) = tcx.opt_item_name(callee) else {
            return;
        };
        if !matches!(
            sym.as_str(),
            "copy_from_slice_impl"
                | "spec_clone_from"
                | "to_vec"
                | "clone_one"
                | "spec_extend_from_within"
                | "append_elements_unreserved"
                | "append_elements"
                | "try_append_elements"
                | "copy_slice"
                | "copy_slice_reversed"
                | "copy_nonoverlapping_reversed"
                | "prepend"
                | "spec_extend"
                | "clone_into"
                | "spec_extend_front"
                | "prepend_reversed"
                | "spec_prepend_from_within"
        ) {
            return;
        }
        let mut caller = body.source.def_id();
        let mut current = scope;
        while let Some(scope) = current {
            let data = &body.source_scopes[scope];
            if let Some((instance, _)) = data.inlined {
                caller = instance.def_id();
                break;
            }
            current = data.inlined_parent_scope.or(data.parent_scope);
        }
        let key = book.definition_key(callee);
        if key == "alloc::slice::[]::to_vec"
            || (sym.as_str() == "clone_into" && key != "alloc::slice::SpecCloneIntoVec::clone_into")
        {
            return;
        }
        routes.insert((key, book.definition_key(caller)));
    };
    for scope in &body.source_scopes {
        if let Some((instance, _)) = scope.inlined {
            inspect(
                instance.def_id(),
                scope.inlined_parent_scope.or(scope.parent_scope),
            );
        }
    }
    for data in body.basic_blocks.iter() {
        let term = data.terminator();
        if let TerminatorKind::Call { func, .. } | TerminatorKind::TailCall { func, .. } =
            &term.kind
            && let ty::FnDef(id, _) = func.ty(&body.local_decls, tcx).kind()
        {
            inspect(*id, Some(term.source_info.scope));
        }
    }
}

#[test]
fn pointer_wrappers_charge_the_underlying_transfer_once() {
    use crate::driver::tests::{ExpansionLimits, Source, Workspace, try_analyze_in};
    let methods = [
        "std::ptr::copy(p,q,n)",
        "std::ptr::copy_nonoverlapping(p,q,n)",
        "p.cast_const().copy_to(q,n)",
        "p.cast_const().copy_to_nonoverlapping(q,n)",
        "p.copy_to(q,n)",
        "p.copy_to_nonoverlapping(q,n)",
        "q.copy_from(p,n)",
        "q.copy_from_nonoverlapping(p,n)",
    ];
    let text = methods
        .iter()
        .enumerate()
        .map(|(i, call)| {
            format!(
                r#"
        #[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]
        fn transfer_{i}(p:*mut u8,q:*mut u8,n:usize){{unsafe{{{call}}}}}
    "#
            )
        })
        .collect::<String>();
    for is_inlined in [false, true] {
        let source = Source {
            name: "sample",
            package: "sample",
            text: &text,
            dependencies: &[],
            is_inlined,
        };
        let roots =
            reports(try_analyze_in(&Workspace::new(), &source, ExpansionLimits::DEFAULT).unwrap());
        assert_eq!(roots.len(), methods.len());
        for root in &roots {
            let Quantities::Checked { prefixes, .. } = root.bounds() else {
                panic!()
            };
            assert_eq!(
                prefixes.copies,
                Count::Finite { maximum: 1 },
                "{} {is_inlined}",
                root.path().as_str()
            );
            assert_eq!(root.verdict(), Verdict::Fail);
        }
    }
}

#[test]
fn collectors_charge_only_the_buffers_they_fill() {
    use crate::driver::tests::{ExpansionLimits, Source, Workspace, try_analyze_in};
    let text = r#"
    #![feature(allocator_ext)]
    use std::{alloc::{Allocator, Layout, AllocError}, ptr::NonNull, time::Duration};

    #[derive(Default)]
    struct Count(usize);
    impl<T> Extend<T> for Count {
        fn extend<I: IntoIterator<Item=T>>(&mut self, items:I) {
            for _ in items { self.0 += 1; }
        }
    }

    #[derive(Default)]
    struct Forward(Vec<u8>);
    impl Extend<u8> for Forward {
        fn extend<I: IntoIterator<Item=u8>>(&mut self, items:I) {
            self.0.extend(items);
        }
    }

    #[derive(Default)]
    struct Duplicate([u8;4]);
    impl Extend<u8> for Duplicate {
        fn extend<I: IntoIterator<Item=u8>>(&mut self, items:I) {
            for x in items { self.0.copy_from_slice(&[x;4]); }
        }
    }

    #[derive(Clone,Copy)]
    struct Local;
    impl Extend<Local> for Duration {
        fn extend<I: IntoIterator<Item=Local>>(&mut self, _:I) {}
    }

    struct Storage;
    unsafe impl Allocator for Storage {
        fn allocate(&self,_:Layout) -> Result<NonNull<[u8]>,AllocError> { Err(AllocError) }
        unsafe fn deallocate(&self,_:NonNull<u8>,_:Layout) {}
    }

    #[zero] fn scalar(a:&[u8])->(Count,Count){a.iter().copied().partition(|x|*x>3)}
    #[zero] fn tuple(a:&[(u8,u8)])->(Count,Count){a.iter().cloned().collect()}
    #[zero] fn unzip(a:&[(u8,u8)])->(Count,Count){a.iter().copied().unzip()}
    #[zero] fn direct(a:&[u8],out:&mut Count){out.extend(a.iter().copied())}
    #[zero] fn scalar_borrowed(a:&[u8])->(Count,Count){a.iter().partition(|x|**x>3)}
    #[zero] fn unit(a:&[()])->((),()){a.iter().copied().partition(|_|true)}
    #[one] fn mixed(a:&[(u8,u8)])->(Count,Vec<u8>){a.iter().copied().unzip()}
    #[one] fn mixed_borrowed(a:&[u8])->(Count,Vec<u8>){a.iter().zip(a.iter()).unzip()}
    #[one] fn skip_unit(a:&[((),u8)])->((),Vec<u8>){a.iter().cloned().collect()}
    #[zero] fn nested(a:&[(u8,(u8,u8))])->(Vec<u8>,(Count,Vec<u8>)){a.iter().copied().collect()}
    #[zero] fn both(a:&[(u8,u8)])->(Vec<u8>,Vec<u8>){a.iter().copied().unzip()}
    #[one] fn custom(a:&[(u8,u8)],out:&mut (Count,Vec<u8,Storage>)){out.extend(a.iter().copied())}
    #[one] fn behind_ref(a:&[u8],out:&mut &mut Vec<u8>){out.extend(a.iter().copied())}
    #[zero] fn forward_parts(a:&[u8])->(Forward,Forward){a.iter().copied().partition(|x|*x>3)}
    #[zero] fn forward_all(a:&[u8],out:&mut Forward){out.extend(a.iter().copied())}
    #[zero] fn duplicate(a:&[u8])->(Duplicate,Duplicate){a.iter().copied().partition(|x|*x>3)}
    #[zero] fn unreviewed(a:&[Local])->(Duration,Duration){a.iter().copied().partition(|_|true)}
    "#;
    let text = text
        .replace(
            "#[zero]",
            r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]"#,
        )
        .replace(
            "#[one]",
            r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=1))]"#,
        );
    for is_inlined in [false, true] {
        let source = Source {
            name: "sample",
            package: "sample",
            text: &text,
            dependencies: &[],
            is_inlined,
        };
        let roots =
            reports(try_analyze_in(&Workspace::new(), &source, ExpansionLimits::DEFAULT).unwrap());
        assert_eq!(roots.len(), 17);
        for root in roots {
            let name = root.path().as_str().rsplit("::").next().unwrap();
            let Quantities::Checked { prefixes, .. } = root.bounds() else {
                panic!()
            };
            let copies = &prefixes.copies;
            let (expected, verdict) = match name {
                "scalar" | "tuple" | "unzip" | "direct" | "scalar_borrowed" | "unit"
                | "forward_parts" => (
                    matches!(copies, Count::Finite { maximum: 0 }),
                    Verdict::Pass,
                ),
                "mixed" | "mixed_borrowed" | "skip_unit" | "custom" | "behind_ref" => (
                    matches!(copies, Count::Finite { maximum: 1 }),
                    Verdict::Pass,
                ),
                "forward_all" => (
                    matches!(copies, Count::Finite { maximum: 1 }),
                    Verdict::Fail,
                ),
                "nested" | "both" => (
                    matches!(copies, Count::Finite { maximum: 2 }),
                    Verdict::Fail,
                ),
                "duplicate" => (matches!(copies, Count::Repeated { .. }), Verdict::Fail),
                "unreviewed" => (matches!(copies, Count::Unknown { .. }), Verdict::Fail),
                _ => panic!("{name}"),
            };
            assert!(expected, "{name} {is_inlined} {copies:?}");
            assert_eq!(root.verdict(), verdict, "{name} {is_inlined}");
        }
    }
}

#[test]
fn filling_with_one_value_copies_no_buffer() {
    use crate::driver::tests::{ExpansionLimits, Source, Workspace, try_analyze_in};
    let text = r#"
    #![feature(allocator_api,maybe_uninit_fill)]
    use std::{collections::VecDeque,mem::MaybeUninit};
    #[derive(Clone,Copy)] struct Pair(u8,u32);
    static BYTES:[u8;4]=[1;4];
    struct Table([u8;4]);
    impl Clone for Table {fn clone(&self)->Self{let mut a=[0;4];a.copy_from_slice(&BYTES);Self(a)}}
    struct Raw(u8);
    impl Clone for Raw {
        fn clone(&self)->Self{
            let mut a=0; unsafe{std::ptr::copy_nonoverlapping(&self.0,&mut a,1)}; Self(a)
        }
    }

    #[root] fn zero_resize(v:&mut Vec<u8>,n:usize){v.resize(n,7);}
    #[root] fn zero_resize_word(v:&mut Vec<u32>,n:usize){v.resize(n,7);}
    #[root] fn zero_resize_pair(v:&mut Vec<Pair>,n:usize){v.resize(n,Pair(1,2));}
    #[root] fn zero_resize_array(v:&mut Vec<[u8;64]>,n:usize){v.resize(n,[1;64]);}
    #[root] fn zero_resize_ref<'a>(v:&mut Vec<&'a str>,n:usize,s:&'a str){v.resize(n,s);}
    #[root] fn zero_system(v:&mut Vec<u8,std::alloc::System>,n:usize){v.resize(n,7);}
    #[root] fn zero_macro(n:usize)->Vec<u8>{vec![7;n]}
    #[root] fn zero_macro_zeroed(n:usize)->Vec<u8>{vec![0;n]}
    #[root] fn zero_macro_word(n:usize)->Vec<u32>{vec![7;n]}
    #[root] fn zero_macro_pair(n:usize)->Vec<Pair>{vec![Pair(1,2);n]}
    #[root] fn zero_macro_float(n:usize)->Vec<f32>{vec![1.5;n]}
    #[root] fn zero_fill(v:&mut [u8]){v.fill(1);}
    #[root] fn zero_fill_word(v:&mut [u32],x:u32){v.fill(x);}
    #[root] fn zero_fill_pair(v:&mut [Pair]){v.fill(Pair(1,2));}
    #[root] fn zero_fill_uninit(v:&mut [MaybeUninit<Pair>]){v.write_filled(Pair(1,2));}
    #[root] fn zero_repeat_n(n:usize)->Vec<u32>{std::iter::repeat_n(7,n).collect()}
    #[root] fn zero_deque(v:&mut VecDeque<u32>,n:usize){v.resize(n,7);}

    #[root] fn one_beside(v:&mut Vec<u8>,a:&[u8]){v.resize(64,0);v[..a.len()].copy_from_slice(a);}
    #[root] fn one_within(v:&mut Vec<u8>){v.resize(64,0);v.extend_from_within(..32);}
    #[root] fn many_nested(v:&mut Vec<Vec<u8>>,n:usize,x:Vec<u8>){v.resize(n,x);}
    #[root] fn many_macro(n:usize,x:String)->Vec<String>{vec![x;n]}
    #[root] fn many_table(v:&mut Vec<Table>,n:usize){v.resize(n,Table([0;4]));}
    #[root] fn many_raw(v:&mut Vec<Raw>,n:usize){v.resize(n,Raw(1));}
    #[root] fn many_fill(v:&mut [Vec<u8>],x:Vec<u8>){v.fill(x);}

    #[root] fn unknown_repeat(a:&[u8],n:usize)->Vec<u8>{a.repeat(n)}
    #[root] fn unknown_generic<T:Copy>(v:&mut Vec<T>,n:usize,x:T){v.resize(n,x);}
    "#;
    let count = text.matches("#[root]").count();
    let text = text.replace(
        "#[root]",
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]"#,
    );
    let mut failures = vec![];
    for is_inlined in [false, true] {
        let source = Source {
            name: "sample",
            package: "sample",
            text: &text,
            dependencies: &[],
            is_inlined,
        };
        let roots =
            reports(try_analyze_in(&Workspace::new(), &source, ExpansionLimits::DEFAULT).unwrap());
        assert_eq!(roots.len(), count);
        for root in &roots {
            let name = root.path().as_str().rsplit("::").next().unwrap();
            let Quantities::Checked { prefixes, .. } = root.bounds() else {
                panic!("{name}")
            };
            let (kind, _) = name.split_once('_').unwrap();
            let is_expected = match kind {
                "zero" => prefixes.copies == Count::Finite { maximum: 0 },
                "one" => prefixes.copies == Count::Finite { maximum: 1 },
                "many" => matches!(prefixes.copies, Count::Repeated { .. }),
                "unknown" => matches!(prefixes.copies, Count::Unknown { .. }),
                _ => unreachable!(),
            };
            // only growth can move the old elements
            let relocations = match name {
                "zero_resize" | "zero_resize_word" | "zero_resize_pair" | "zero_resize_array"
                | "zero_resize_ref" | "zero_system" | "one_beside" => Some(1),
                "zero_fill" | "zero_fill_word" | "zero_fill_pair" | "zero_fill_uninit" => Some(0),
                _ => None,
            };
            if !is_expected
                || relocations
                    .is_some_and(|maximum| prefixes.relocations != Count::Finite { maximum })
                || (root.verdict() == Verdict::Pass) != (kind == "zero")
            {
                failures.push(format!(
                    "{is_inlined} {name} {:?} {:?} {:?}",
                    prefixes.copies,
                    prefixes.relocations,
                    root.verdict()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
