//! Contracts on real compiler bodies

use bloodlust_checker::{
    quantities::{Count, Quantities},
    report::{Assumption, DiagnosticCode, RootReport, Verdict},
    work::Coverage,
};

use super::{Checked, Workspace, analyze, analyze_with, marked};

fn reports(checked: Checked) -> Vec<RootReport> {
    checked.reports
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

#[test]
fn pure_assembly_hides_steps_and_what_it_does_in_its_own_frame() {
    let roots = reports(analyze(
        &r#"
        use std::arch::asm;
        #[root] fn register(mut x: u64) -> u64 {
            unsafe { asm!("inc {}", inout(reg) x, options(pure, nomem, nostack)) }; x
        }
        #[root] fn reads(x: &u64) -> u64 {
            let y; unsafe { asm!("mov {}, [{}]", out(reg) y, in(reg) x, options(pure, readonly, nostack)) }; y
        }
        #[root] fn beside(x: &[u8], mut y: u64) -> (Vec<u8>, u64) {
            unsafe { asm!("inc {}", inout(reg) y, options(pure, nomem, nostack)) }; (x.to_vec(), y)
        }
        #[root] fn frame(x: &[u64; 2]) -> u64 {
            let y;
            unsafe {
                asm!(
                    "sub rsp, 16", "mov rdi, rsp", "mov ecx, 2", "rep movsq", "mov rax, [rsp + 8]",
                    "add rsp, 16", inout("rsi") x.as_ptr() => _, out("rdi") _, out("rcx") _,
                    out("rax") y, options(pure, readonly),
                )
            };
            y
        }
        #[root] fn own_memory(mut x: u64) -> u64 {
            unsafe { asm!("push {0}", "pop {0}", inout(reg) x, options(pure, nomem)) }; x
        }
        #[root] fn nomem(mut x: u64) -> u64 {
            unsafe { asm!("inc {}", inout(reg) x, options(nomem)) }; x
        }
        #[root] fn readonly(mut x: u64) -> u64 {
            unsafe { asm!("inc {}", inout(reg) x, options(readonly)) }; x
        }
        #[root] fn plain(mut x: u64) -> u64 { unsafe { asm!("inc {}", inout(reg) x) }; x }
        #[root] fn both(mut x: u64) -> u64 {
            unsafe {
                asm!("inc {}", inout(reg) x, options(pure, nomem, nostack));
                asm!("inc {}", inout(reg) x);
            }
            x
        }
        #[root] fn target(x: u64) -> u64 {
            fn copies(x: u64) -> u64 { drop([1u8].to_vec()); x }
            let mut f: fn(u64) -> u64 = copies;
            unsafe { asm!("/* {} */", inout(reg) f, options(pure, nomem, nostack)) };
            f(x)
        }
    "#
        .replace(
            "#[root]",
            r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(steps))]"#,
        ),
    ));
    let counts = |name| {
        let Quantities::Checked {
            prefixes, steps, ..
        } = result(&roots, name)
        else {
            panic!("{name}")
        };
        assert!(
            matches!(steps.as_ref().unwrap().coverage, Coverage::Unknown { .. }),
            "{name}: {steps:?}"
        );
        [
            &prefixes.allocations,
            &prefixes.copies,
            &prefixes.relocations,
        ]
    };
    let finite = |maximum| Count::Finite { maximum };
    for name in ["register", "reads"] {
        assert_eq!(counts(name), [&finite(0); 3], "{name}");
    }
    assert_eq!(counts("beside"), [&finite(1), &finite(1), &finite(0)]);
    // copying into its own frame and moving contents there breaks none of the block's promises
    for name in ["frame", "own_memory"] {
        let [allocations, copies, relocations] = counts(name);
        assert_eq!(allocations, &finite(0), "{name}");
        for count in [copies, relocations] {
            assert!(matches!(count, Count::Unknown { .. }), "{name}: {count:?}");
        }
    }
    for name in ["nomem", "readonly", "plain", "both", "target"] {
        for count in counts(name) {
            assert!(matches!(count, Count::Unknown { .. }), "{name}: {count:?}");
        }
    }
}

#[path = "charges_tests.rs"]
mod charges;
#[path = "copies_tests.rs"]
mod copies;
#[path = "places_tests.rs"]
mod places;

#[test]
fn a_shared_instance_preserves_each_method_table() {
    let roots = reports(analyze(&marked(
        r#"
        trait Draw { fn draw(&self, b: &[u8]); }
        struct Quiet;
        struct Copying;
        impl Draw for Quiet { fn draw(&self, _: &[u8]) {} }
        impl Draw for Copying { fn draw(&self, b: &[u8]) { drop(b.to_vec()); } }
        fn helper(d: &dyn Draw, b: &[u8]) { d.draw(b); }
        #[root] fn quiet(b: &[u8]) { helper(&Quiet,b); }
        #[root] fn copying(b: &[u8]) { helper(&Copying,b); }
        #[root] fn both(b: &[u8]) { helper(&Copying,b); helper(&Quiet,b); }
    "#,
    )));
    for (name, maximum) in [("quiet", 0), ("copying", 1), ("both", 1)] {
        let Quantities::Checked { prefixes, .. } = result(&roots, name) else {
            panic!()
        };
        assert_eq!(prefixes.allocations, Count::Finite { maximum }, "{name}");
        assert_eq!(prefixes.copies, Count::Finite { maximum }, "{name}");
    }
}

#[test]
fn callbacks_keep_their_costs_and_missing_reviews() {
    let roots = reports(analyze(&marked(
        r#"
        struct Tail;
        impl Drop for Tail { fn drop(&mut self) { drop(Box::new(1)); } }
        #[root] fn once(o:&std::sync::Once) {
            let t=Tail;
            o.call_once(move || {drop(t);drop(Box::new(2));});
        }
        #[root] fn caught() { drop(std::panic::catch_unwind(||Box::new(1))); }
        #[root] fn lazy() {
            static L:std::sync::LazyLock<Box<u8>>=std::sync::LazyLock::new(||Box::new(2));
            std::hint::black_box(&*L);
        }
    "#,
    )));
    for name in ["once", "caught", "lazy"] {
        let Quantities::Checked { prefixes, .. } = result(&roots, name) else {
            panic!()
        };
        assert!(
            matches!(prefixes.copies, Count::Unknown { .. }),
            "{name}: {prefixes:?}"
        );
        assert!(
            matches!(
                prefixes.allocations,
                Count::Unknown { .. } | Count::Finite { maximum: 1.. }
            ),
            "{name}: {prefixes:?}"
        );
    }
    assert!(matches!(
        allocations(&roots, "once").0,
        Count::Finite { maximum: 2.. }
    ));
}

#[test]
fn cpu_detection_is_specific_to_the_reviewed_library() {
    let roots = reports(analyze(
        r#"
        mod std_detect { pub mod detect {pub mod cache {
            pub fn detect_and_initialize(a:&[u8])->Vec<u8> {a.to_vec()}
        }}}
        #[bloodlust_check_run_1::v2(schema=2,effects(),alloc="none-static-only",clauses(copies=0,steps))]
        fn native() -> bool {std::arch::is_x86_feature_detected!("avx2")}
        #[bloodlust_check_run_1::v2(schema=2,effects(),alloc="none-static-only",clauses(copies=0,steps))]
        fn local(a:&[u8])->Vec<u8> {std_detect::detect::cache::detect_and_initialize(a)}
    "#,
    ));
    for root in &roots {
        let native = root.path().as_str().ends_with("native");
        let Quantities::Checked { prefixes, .. } = root.bounds() else {
            panic!()
        };
        let expected = Count::Finite {
            maximum: u64::from(!native),
        };
        assert_eq!(prefixes.allocations, expected);
        assert_eq!(prefixes.copies, expected);
        assert_eq!(
            root.verdict() == bloodlust_checker::report::Verdict::Pass,
            native,
            "{root:?}"
        );
    }
    assert_eq!(roots.len(), 2);
}

#[test]
fn growing_tables_keep_transfers_loops_and_cleanup_drops() {
    use super::{ExpansionLimits, Source, try_analyze_in};
    use bloodlust_checker::{report::Verdict, work::Coverage};
    let text = r#"
        use std::collections::HashMap;
        type Map = HashMap<u32,u32>;
        #[bloodlust_check_run_1::v2(schema=2,effects(fs),alloc="unlimited",clauses(copies=0))]
        fn empty() -> Map { Map::new() }
        #[bloodlust_check_run_1::v2(schema=2,effects(fs),alloc="unlimited",clauses(steps))]
        fn seed() -> Map { Map::new() }
        #[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]
        fn grow(m:&mut Map) { m.insert(1, 2); }
        #[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=1))]
        fn fallible(m:&mut Map, n:usize) -> bool { m.try_reserve(n).is_ok() }
        #[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(steps))]
        fn scan(m:&mut Map) { m.insert(1, 2); }
        struct T(Vec<u8>);
        impl Drop for T {fn drop(&mut self) {drop(self.0.clone())}}
        #[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=2))]
        fn cleanup(m:&mut HashMap<u32,T>, n:usize) {m.reserve(n)}
    "#;
    for is_inlined in [false, true] {
        let source = Source {
            name: "sample",
            package: "sample",
            text,
            dependencies: &[],
            is_inlined,
        };
        let roots =
            reports(try_analyze_in(&Workspace::new(), &source, ExpansionLimits::DEFAULT).unwrap());
        assert_eq!(roots.len(), 6);
        for root in &roots {
            let name = root.path().as_str().rsplit("::").next().unwrap();
            let Quantities::Checked {
                prefixes, steps, ..
            } = root.bounds()
            else {
                panic!()
            };
            match name {
                "empty" => assert_eq!(prefixes.copies, Count::Finite { maximum: 0 }),
                "seed" => assert!(matches!(
                    &steps.as_ref().unwrap().coverage,
                    Coverage::Unknown { at, .. } if at.function.contains("hashmap_random_keys")
                )),
                "grow" | "fallible" => {
                    assert_eq!(prefixes.allocations, Count::Finite { maximum: 1 });
                    assert_eq!(prefixes.copies, Count::Finite { maximum: 1 });
                    assert_eq!(prefixes.relocations, Count::Finite { maximum: 1 });
                }
                "scan" => assert!(matches!(
                    &steps.as_ref().unwrap().coverage,
                    Coverage::Unticked { cycles, .. } if cycles.iter().flatten().any(|p| p.site.is_some())
                )),
                "cleanup" => {
                    assert!(matches!(prefixes.allocations, Count::Repeated { .. }));
                    assert!(matches!(prefixes.copies, Count::Repeated { .. }));
                }
                _ => panic!(),
            }
            assert_eq!(
                root.verdict() == Verdict::Pass,
                matches!(name, "empty" | "fallible"),
                "{name}"
            );
        }
    }
}

#[test]
fn first_thread_local_access_includes_the_initializer_and_the_callback() {
    let roots = reports(analyze(&marked(
        r#"
        thread_local!(static SLOT: usize = {
            std::hint::black_box([1u8, 2].to_vec()).len()
        });
        #[root] fn read(bytes:&[u8]) -> usize {
            SLOT.with(|n| *n + std::hint::black_box(bytes.to_vec()).len())
        }
    "#,
    )));
    let Quantities::Checked { prefixes, .. } = result(&roots, "read") else {
        panic!()
    };
    assert_eq!(prefixes.copies, Count::Finite { maximum: 2 });
    assert_eq!(prefixes.allocations, Count::Finite { maximum: 2 });
}

#[test]
fn caller_operations_have_no_fixed_execution_count() {
    use bloodlust_checker::{
        graph::UnknownReason,
        report::{CheckScope, Verdict},
        work::Coverage,
    };

    let text = r#"
        trait Action { const RUN: fn(); }
        struct Job;
        impl Action for Job { const RUN: fn() = work; }
        fn work() { drop(std::hint::black_box([1u8, 2].to_vec())); }
        static SLOT: fn() = work;
        thread_local! { static LOCAL: fn() = const { work }; }
        trait Sink {
            fn pointer(&self, f: fn());
            fn action<T: Action>(&self, t: T);
        }
        #[root] fn associated<S: Sink>(s: &S) { s.action(Job); }
        #[root] fn stored<S: Sink>(s: &S) { s.pointer(SLOT); }
        #[root] fn local<S: Sink>(s: &S) { LOCAL.with(|f| s.pointer(*f)); }
        #[root] fn no_callback<F: Fn()>(f: &F) { f(); }
        #[root] fn discard<T>(_value: T) {}
        #[root] fn synthetic<F: FnOnce()>(once: &std::sync::Once, f: F) { once.call_once(f); }
        #[root] fn fixed<T>(_: &T) { (Job::RUN)(); }
        #[root] fn clean<T>(_: &T) { let _f = Job::RUN; }
    "#
    .replace(
        "#[root]",
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=1,steps))]"#,
    );
    let roots = reports(analyze(&text));
    assert_eq!(roots.len(), 8);
    for root in &roots {
        let path = root.path().as_str();
        let CheckScope::Generic { through_caller } = root.scope() else {
            panic!("{path}")
        };
        let Quantities::Checked {
            prefixes,
            returns: Some(returns),
            steps: Some(work),
            operations,
        } = root.bounds()
        else {
            panic!("{path}")
        };
        match path {
            "crate::fixed<T>" | "crate::clean<T>" => {
                assert!(through_caller.is_empty());
                // loading an address is not an invocation. A direct call runs it once
                let maximum = u64::from(path == "crate::fixed<T>");
                assert_eq!(prefixes.allocations, Count::Finite { maximum }, "{path}");
                assert_eq!(prefixes.copies, Count::Finite { maximum }, "{path}");
                assert_eq!(root.verdict(), Verdict::Pass, "{path} {work:?}");
            }
            _ => {
                assert!(!through_caller.is_empty(), "{path}");
                assert_eq!(root.verdict(), Verdict::Fail, "{path}");
                for counts in [prefixes, returns] {
                    for metric in [&counts.allocations, &counts.copies, &counts.relocations] {
                        assert!(
                            matches!(
                                metric,
                                Count::Unknown {
                                    reason: UnknownReason::HandedOver,
                                    ..
                                }
                            ),
                            "{path} {metric:?}"
                        );
                    }
                }
                assert!(
                    matches!(
                        work.coverage,
                        Coverage::Unknown {
                            reason: UnknownReason::HandedOver,
                            ..
                        }
                    ),
                    "{path} {work:?}"
                );
                if matches!(
                    path,
                    "crate::associated<S>" | "crate::stored<S>" | "crate::local<S>"
                ) {
                    assert!(
                        operations.iter().any(|op| op.name.ends_with("::to_vec")),
                        "{path} {operations:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn work_inside_the_global_allocator_is_an_assumption_of_the_result() {
    let text = r#"
        use std::{alloc::{GlobalAlloc,Layout,System},hint::black_box};
        struct Heap;
        fn work() {
            let mut out = [0u8;4];
            out.copy_from_slice(&[1,2,3,4]);
            black_box(out);
            for n in 0..1000 { black_box(n); }
        }
        unsafe impl GlobalAlloc for Heap {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 { work(); unsafe { System.alloc(layout) } }
            unsafe fn dealloc(&self, p: *mut u8, layout: Layout) { work(); unsafe { System.dealloc(p,layout) } }
        }
        #[global_allocator] static HEAP: Heap = Heap;
        #[root] fn ROOT
    "#;
    for (root, verdict, assumed) in [
        (
            "request() -> Box<u128> { Box::new(17) }",
            Verdict::Pass,
            true,
        ),
        ("release(_block: Box<u128>) {}", Verdict::Pass, true),
        ("neither(a: u32) -> u32 { a & 1 }", Verdict::Pass, false),
        ("direct() { work(); }", Verdict::Fail, false),
    ] {
        let checked = analyze(&text.replace("ROOT", root).replace(
            "#[root]",
            r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0,steps))]"#,
        ));
        assert_eq!(
            checked
                .assumptions
                .contains(&Assumption::AllocatorInternals),
            assumed,
            "{root}"
        );
        let roots = reports(checked);
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].verdict(), verdict, "{root}");
    }
}

#[test]
fn a_copy_type_can_run_user_code_in_clone() {
    use bloodlust_checker::{
        graph::UnknownReason,
        policy::Service,
        report::{CallerOperation, CheckScope, Verdict},
    };
    let text = r#"
        struct Element(u32);
        impl Copy for Element {}
        impl Clone for Element {
            fn clone(&self) -> Self {
                std::time::Instant::now();
                let mut out = [0u8; 8];
                out.copy_from_slice(std::hint::black_box(&[1; 8]));
                std::hint::black_box(out);
                *self
            }
        }
        #[one] fn duplicate<T: Copy>(a: &[T]) -> Vec<T> { a.to_vec() }
        #[one] fn copied<T: Copy>(a: &[T]) -> Vec<T> { a.iter().copied().collect() }
        #[zero] fn mapped<T: Copy>(a: &[T]) -> Vec<T> { a.iter().map(|x| *x).collect() }
        #[zero] fn refs<T>(a: &[T]) -> Vec<&T> { a.iter().collect() }
        #[one] fn custom(a: &[Element]) -> Vec<Element> { duplicate(a) }
        #[one] fn bytes(a: &[u8]) -> Vec<u8> { duplicate(a) }
        #[one] fn copy_elements(a: &[Element]) -> Vec<Element> { copied(a) }
        #[zero] fn map_elements(a: &[Element]) -> Vec<Element> { mapped(a) }
        #[zero] fn borrow_elements(a: &[Element]) -> Vec<&Element> { refs(a) }
    "#
    .replace(
        "#[one]",
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=1))]"#,
    )
    .replace(
        "#[zero]",
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(copies=0))]"#,
    );
    let checked = analyze(&text);
    checked
        .root("crate::custom")
        .assert(&[Service::Clock], true, &[]);
    checked.root("crate::duplicate<T>").assert(&[], true, &[]);
    let roots = reports(checked);
    assert_eq!(roots.len(), 9);
    for root in roots {
        let path = root.path().as_str();
        let Quantities::Checked {
            prefixes,
            returns: Some(returns),
            ..
        } = root.bounds()
        else {
            panic!("{path}")
        };
        match path {
            "crate::duplicate<T>" => {
                let CheckScope::Generic { through_caller } = root.scope() else {
                    panic!()
                };
                assert!(
                    through_caller.iter().any(
                        |op| matches!(op,CallerOperation::Call(name) if name.ends_with("::clone"))
                    ),
                    "{through_caller:?}"
                );
                for counts in [prefixes, returns] {
                    assert!(
                        matches!(
                            counts.copies,
                            Count::Unknown {
                                reason: UnknownReason::HandedOver,
                                ..
                            }
                        ),
                        "{counts:?}"
                    );
                }
                assert_eq!(root.verdict(), Verdict::Fail);
            }
            "crate::custom" => {
                assert!(
                    matches!(prefixes.copies, Count::Repeated { .. }),
                    "{prefixes:?}"
                );
                assert_eq!(root.verdict(), Verdict::Fail);
            }
            _ => {
                let maximum = u64::from(matches!(
                    path,
                    "crate::bytes" | "crate::copy_elements" | "crate::copied<T>"
                ));
                for counts in [prefixes, returns] {
                    assert_eq!(counts.copies, Count::Finite { maximum }, "{path}");
                }
                assert_eq!(root.verdict(), Verdict::Pass, "{path}");
            }
        }
    }
}

#[test]
fn a_request_limit_without_a_guard_covers_every_path() {
    let limit = |maximum: u64| {
        format!(
            "#[bloodlust_check_run_1::v2(schema=2,effects(),alloc=\"limited-static-only\",allocations={maximum},clauses())]"
        )
    };
    let text = r#"
        fn helper(n: u8) -> Box<u8> { Box::new(n) }
        struct Tail;
        impl Drop for Tail { fn drop(&mut self) { drop(Box::new(1)); } }
        #[zero] fn none(n: u8) -> u8 { n }
        #[zero] fn some(n: u8) -> Box<u8> { Box::new(n) }
        #[one] fn within(n: u8) -> Box<u8> { helper(n) }
        #[one] fn branches(n: u8) -> Box<u8> { if n > 3 { Box::new(1) } else { helper(n) } }
        #[one] fn beyond(n: u8) -> (Box<u8>, Box<u8>) { (helper(n), Box::new(n)) }
        #[one] fn unwinding(a: &[u8], _tail: Tail) -> Box<u8> { let b = Box::new(a[0]); b }
        #[one] fn looping(n: u8) { for i in 0..n { drop(helper(i)); } }
        #[one] fn hidden(f: fn(u8) -> u8, n: u8) -> u8 { f(n) }
        #[one] fn callback(f: impl Fn()) { f() }
        #[one] fn generic<T: Copy>(t: T) -> Box<T> { Box::new(t) }
        #[one] fn owned<T>(t: T) -> Box<T> { Box::new(t) }
        #[one] fn clones<T: Clone>(t: &T) -> T { t.clone() }
        #[one] const fn constant(n: u8) -> u8 { n }
        #[two] fn both(n: u8, _tail: Tail) -> Box<u8> { helper(n) }
    "#
    .replace("#[zero]", &limit(0))
    .replace("#[one]", &limit(1))
    .replace("#[two]", &limit(2));
    let roots = reports(analyze(&text));
    let code = |name: &str| {
        let root = roots
            .iter()
            .find(|root| {
                let path = root.path().as_str();
                path.rsplit("::").next().unwrap().split('<').next() == Some(name)
            })
            .unwrap();
        let limit = root.bounds().findings(root.declared()).requests;
        let findings = root.findings().iter().map(|found| found.violation().code());
        assert_eq!(
            root.limit_places().requests.is_some(),
            limit == Some(DiagnosticCode::RequestLimit),
            "{name}"
        );
        let codes = findings.chain(limit).collect::<Vec<_>>();
        assert_eq!(root.verdict() == Verdict::Pass, codes.is_empty(), "{name}");
        codes
    };
    use DiagnosticCode::{PotentialAllocation, RequestLimit, UnresolvedCall};
    for name in ["none", "within", "branches", "generic", "constant", "both"] {
        assert_eq!(code(name), [], "{name}");
    }
    assert_eq!(code("some"), [PotentialAllocation]);
    for name in ["beyond", "unwinding", "looping"] {
        assert_eq!(code(name), [RequestLimit], "{name}");
    }
    assert_eq!(code("hidden"), [UnresolvedCall, UnresolvedCall]);
    // a caller can hand over a function or destructor with any number of requests
    for name in ["callback", "clones", "owned"] {
        assert_eq!(code(name), [UnresolvedCall], "{name}");
    }
}
