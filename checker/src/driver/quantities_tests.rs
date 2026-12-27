//! Contracts on real compiler bodies

use bloodlust_checker::{
    quantities::{Count, Quantities},
    report::RootReport,
};

use super::{Checked, Workspace, analyze, analyze_with, marked};

fn reports(Checked(analysis): Checked) -> Vec<RootReport> {
    analysis.input.reports(&analysis.graph).unwrap()
}

fn result<'a>(reports: &'a [RootReport], name: &str) -> &'a Quantities {
    reports
        .iter()
        .find(|r| r.path().as_str().rsplit("::").next() == Some(name))
        .unwrap()
        .bounds()
}

fn allocations<'a>(reports: &'a [RootReport], name: &str) -> (&'a Count, Option<&'a Count>) {
    let Quantities::Checked {
        prefixes, returns, ..
    } = result(reports, name)
    else {
        panic!()
    };
    (
        &prefixes.allocations,
        returns.as_ref().map(|v| &v.allocations),
    )
}

#[test]
fn heap_requests_follow_real_branches_and_cleanups() {
    let roots = reports(analyze(&marked(
        r#"
        #[root] fn capacity(n: usize) -> Vec<u8> { Vec::with_capacity(n) }
        #[root] fn slice(a: &[u8]) -> Vec<u8> { a.to_vec() }
        #[root] fn boxed(n: u8) -> Box<u8> { Box::new(n) }
        #[root] fn push(mut a: Vec<u8>) { a.push(1); }
        #[root] fn two(mut a: Vec<u8>, b: bool) {
            if b { a.push(1); a.push(2); } else { a.push(3); }
        }
        #[root] fn string(s: &str) -> String {
            let mut a = String::with_capacity(128);
            a.push_str(s); a.push_str(s); a
        }
        #[root] fn repeat(n: usize) {
            let mut a = vec![];
            for i in 0..n { a.push(i); }
        }
        #[root] fn recursion(n: u8) {
            if n > 0 { drop(Box::new(n)); recursion(n-1); }
        }
        struct Tail;
        impl Drop for Tail { fn drop(&mut self) { drop(Box::new(1)); } }
        #[root] fn cleanup(a: &[u8], t: Tail) -> u8 {
            let _v = a.to_vec();
            a[0]
        }
    "#,
    )));
    for (name, maximum) in [
        ("capacity", 1),
        ("slice", 1),
        ("boxed", 1),
        ("push", 1),
        ("two", 2),
        ("string", 3),
        ("cleanup", 2),
    ] {
        let count = Count::Finite { maximum };
        assert_eq!(allocations(&roots, name), (&count, Some(&count)), "{name}");
    }
    for (name, recurses) in [("repeat", false), ("recursion", true)] {
        let (all, _) = allocations(&roots, name);
        assert!(
            matches!(all, Count::Repeated {recursive,cycle} if *recursive == recurses && cycle.iter().any(|p| p.site.is_some())),
            "{name} {all:?}"
        );
    }
}

#[test]
fn only_guarded_returns_get_a_limit() {
    let workspace = Workspace::new();
    workspace.runtime(&["budget"]);
    let roots = reports(analyze_with(
        &workspace,
        &marked(
            r#"
        struct Tail;
        impl Drop for Tail { fn drop(&mut self) { drop(Box::new(1)); } }
        #[root] fn limited(n: usize, t: Tail) {
            let _guard = bloodlust::__private::enter_budget(bloodlust::Limits::requests(2), "limited");
            for i in 0..n { drop(Box::new(i)); }
        }
        #[root] fn caller(n: usize) { limited(n, Tail); }
        fn zero(n:usize) {
            let _guard = bloodlust::__private::enter_budget(bloodlust::Limits::NONE,"zero");
            for i in 0..n {drop(Box::new(i));}
        }
        #[root] fn zero_caller(n:usize) { zero(n); }
        fn bypass() {
            use std::alloc::{GlobalAlloc,Layout,System};
            let _guard = bloodlust::__private::enter_budget(bloodlust::Limits::requests(0),"bypass");
            let layout=Layout::new::<u64>();
            unsafe {
                let p=System.alloc(layout);
                if !p.is_null() {System.dealloc(p,layout);}
            }
        }
        #[root] fn system() {bypass();}
        fn moved() {
            let g=bloodlust::__private::enter_budget(bloodlust::Limits::requests(0),"moved");
            drop(g);
            drop(Box::new(1));
        }
        #[root] fn outside() {moved();}
    "#,
        ),
        &["bloodlust"],
    ));
    assert_eq!(
        allocations(&roots, "system").1,
        Some(&Count::Finite { maximum: 1 })
    );
    assert_eq!(
        allocations(&roots, "outside").1,
        Some(&Count::Finite { maximum: 1 })
    );
    assert_eq!(
        allocations(&roots, "zero_caller").1,
        Some(&Count::Finite { maximum: 0 })
    );
    let (all, normal) = allocations(&roots, "caller");
    assert_eq!(normal, Some(&Count::Finite { maximum: 3 }));
    assert!(matches!(all, Count::Repeated { .. }));
    assert!(matches!(
        allocations(&roots, "limited").1,
        Some(Count::Repeated { .. })
    ));
}

#[test]
fn transfers_survive_mir_optimization() {
    use super::{ExpansionLimits, Source, try_analyze_in};
    let text = marked(
        r#"
        #![feature(explicit_tail_calls)]
        #[inline(never)] fn child(x:u8) -> Box<u8> {Box::new(x)}
        #[root] fn tail(x:u8) -> Box<u8> { become child(x) }
        #[root] fn assembly() { unsafe {std::arch::asm!("nop")} }
        struct Dropper;
        impl Drop for Dropper {fn drop(&mut self) {drop(child(3));}}
        #[root] fn cleanup(x:&[u8], a: Dropper) -> u8 {
            let y=x[0]; std::mem::forget(a); y
        }
    "#,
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
        let one = Count::Finite { maximum: 1 };
        let zero = Count::Finite { maximum: 0 };
        assert_eq!(allocations(&roots, "tail"), (&one, Some(&one)));
        assert_eq!(allocations(&roots, "cleanup"), (&one, Some(&zero)));
        assert!(
            matches!(allocations(&roots,"assembly").0,Count::Unknown {at,..} if at.site.is_some())
        );
    }
}

#[path = "charges_tests.rs"]
mod charges;
#[path = "copies_tests.rs"]
mod copies;
