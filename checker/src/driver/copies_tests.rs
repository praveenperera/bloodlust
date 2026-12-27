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
    assert_eq!(roots.len(), 11);
    for root in &roots {
        let name = root.path().as_str().rsplit("::").next().unwrap();
        let Quantities::Checked { prefixes, .. } = root.bounds() else {
            panic!()
        };
        let shift = matches!(name, "insert" | "remove" | "drain" | "custom");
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
