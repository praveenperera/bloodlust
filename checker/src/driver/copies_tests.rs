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
        r#"#[bloodlust_check_run_1::v1(schema=1,effects(),alloc="unlimited",copies=0)]"#,
    )
    .replace(
        "#[allowed]",
        r#"#[bloodlust_check_run_1::v1(schema=1,effects(),alloc="unlimited",copies=1)]"#,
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
        #[bloodlust_check_run_1::v1(schema=1,effects(env),alloc="unlimited")]
        fn plain() { drop(std::env::var_os("HOME")); }
        #[bloodlust_check_run_1::v1(schema=1,effects(env),alloc="unlimited",copies=2)]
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
        #[bloodlust_check_run_1::v1(schema=1,effects(),alloc="unlimited",copies=0)]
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
        r#"#[bloodlust_check_run_1::v1(schema=1,effects(),alloc="unlimited",copies=0)]"#,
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
