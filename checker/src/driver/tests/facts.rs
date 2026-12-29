//! Compare the unannotated walk with the same bodies checked as contracts

use bloodlust_checker::{
    facts::{
        BodyFacts, Closure, FactsReport, GapReason, PlaceFact,
        compare::{Cause, Side, compare},
    },
    graph::UnknownReason,
    policy::Service,
    quantities::{Count, Quantities},
    report::{CheckScope, RootReport},
};

use super::super::{marker, walk::Walker};
use super::{
    BuildIdentity, ExpansionLimits, FeatureSet, Source, TargetKind, Workspace, build_graph, marked,
    request,
};
use rustc_middle::ty::TyCtxt;

fn facts(text: &str, limits: ExpansionLimits) -> FactsReport {
    let workspace = Workspace::new();
    workspace.dependency(
        "outside",
        "outside",
        r#"
        pub fn apply(f: impl FnOnce()) { f(); }
        pub fn clock() { std::time::Instant::now(); }
    "#,
    );
    let source = Source {
        name: "sample",
        package: "sample",
        text,
        dependencies: &["outside"],
        is_inlined: false,
    };
    workspace.compile(&source, |tcx| collect(tcx, limits))
}

fn collect(tcx: TyCtxt<'_>, limits: ExpansionLimits) -> FactsReport {
    let request = request(TargetKind::Lib, "/test/report.json".into());
    let build = BuildIdentity {
        run_id: request.run_id,
        package: request.package,
        target: request.target,
        compiler_commit: "4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25".parse().unwrap(),
        host: request.host,
        features: FeatureSet::default(),
        profile: request.profile,
    };
    Walker::new(tcx, limits).facts(build).unwrap().report
}

pub(super) fn compare_controls(tcx: TyCtxt<'_>, roots: &[RootReport]) {
    let report = collect(tcx, ExpansionLimits::DEFAULT);
    for root in roots {
        let path = root.path();
        if root
            .inferred()
            .unknowns
            .iter()
            .any(|u| u.reason == UnknownReason::UnsupportedRoot)
        {
            // markers can also be put on non-functions and on const fns with a run-time guard
            let marker = marker::discover(tcx)
                .unwrap()
                .into_iter()
                .find(|m| &m.path == path)
                .unwrap();
            assert!(matches!(marker.form, marker::RootForm::Unsupported(_)));
            if tcx.hir_maybe_body_owned_by(marker.def_id).is_some()
                && !tcx.is_const_fn(marker.def_id.to_def_id())
            {
                assert!(
                    report.gaps().iter().any(|gap| gap
                        .key
                        .as_ref()
                        .is_some_and(|key| &key.path == path && key.is_definition())),
                    "{path}"
                );
            }
            continue;
        }
        let found = body(&report, path.as_str());
        assert_eq!(root.inferred(), &found.inferred, "{path}");
        assert_eq!(root.scope(), &found.scope, "{path}");
        let Quantities::Checked { prefixes, .. } = root.bounds() else {
            panic!("{path}")
        };
        for (checked, actual) in [
            (&prefixes.allocations, &found.counts.allocations),
            (&prefixes.copies, &found.counts.copies),
        ] {
            // walking more roots can select another witness of the same repeating work
            if let (Count::Repeated { recursive: a, .. }, Count::Repeated { recursive: b, .. }) =
                (checked, actual)
            {
                assert_eq!(a, b, "{path}");
            } else {
                assert_eq!(checked, actual, "{path}");
            }
        }
    }
}

fn body<'a>(report: &'a FactsReport, name: &str) -> &'a BodyFacts {
    report
        .bodies()
        .iter()
        .find(|b| {
            b.key.path.as_str() == name && b.key.closures.is_empty() && b.key.arguments.is_empty()
        })
        .unwrap_or_else(|| panic!("missing {name}"))
}

fn numbered(constants: &[u32], number: u32) -> Closure {
    Closure {
        constants: constants.to_vec(),
        number,
    }
}

#[test]
fn functions_closures_instances_and_gaps() {
    let text = r#"
        fn leaf(x: &[u8]) -> Vec<u8> { x.to_vec() }
        fn middle() { leaf(b"bytes"); }
        fn top() { middle(); }
        fn apply(f: impl FnOnce()) { f() }
        fn closure() { apply(|| outside::clock()); }
        fn callback() { outside::apply(|| outside::clock()); }
        fn unused() { let _f = || outside::clock(); }
        fn recur(n: u8) { if n > 0 { recur(n-1); middle(); } }
        async fn future() { middle(); }
        trait Trait { fn default(&self) { middle(); } fn action(&self); }
        impl Trait for u8 { fn action(&self) { middle(); } }
        macro_rules! clock { () => { fn generated() { outside::clock(); } }; }
        clock!();
        unsafe fn raw() {}
        fn open<T: Trait>(x: T) { x.action(); }
        fn closed() { open(42u8); }
    "#;
    let report = facts(text, ExpansionLimits::DEFAULT);
    let runs = |b: &BodyFacts| {
        b.runs
            .iter()
            .map(|&i| &report.bodies()[i])
            .collect::<Vec<_>>()
    };
    let top = body(&report, "crate::top");
    assert_eq!(top.counts.allocations, Count::Finite { maximum: 1 });
    assert_eq!(top.counts.copies, Count::Finite { maximum: 1 });
    assert!(top.places.is_empty());
    let middle = body(&report, "crate::middle");
    let leaf = body(&report, "crate::leaf");
    assert_eq!(runs(top), [middle]);
    assert_eq!(runs(middle), [leaf]);
    assert_eq!(
        leaf.places
            .iter()
            .filter(|p| p.fact == PlaceFact::Copy {})
            .count(),
        1
    );
    let applied = runs(body(&report, "crate::closure"))[0];
    assert_eq!(applied.key.path.as_str(), "crate::apply<impl#0>");
    assert_eq!(applied.key.arguments.len(), 1);
    let closure = runs(applied)[0];
    assert_eq!(closure.key.closures, [numbered(&[], 0)]);
    assert!(closure.inferred.effects.contains(Service::Clock));
    let callback = body(&report, "crate::callback");
    assert!(callback.places.is_empty());
    assert_eq!(runs(callback)[0].key.closures, [numbered(&[], 0)]);
    assert!(callback.inferred.effects.contains(Service::Clock));
    let generated = body(&report, "crate::generated");
    let clock = generated
        .places
        .iter()
        .find(|p| {
            p.fact
                == PlaceFact::Service {
                    service: Service::Clock,
                }
        })
        .unwrap();
    assert!(
        clock
            .through
            .iter()
            .any(|name| name.contains("outside::clock"))
    );
    assert_eq!(clock.source.as_ref().unwrap().line.get(), 14);
    let recur = body(&report, "crate::recur");
    assert!(runs(recur).contains(&recur));
    assert!(matches!(
        recur.counts.copies,
        Count::Repeated {
            recursive: true,
            ..
        }
    ));
    let open = body(&report, "crate::open<T>");
    assert!(
        matches!(&open.scope, CheckScope::Generic { through_caller } if !through_caller.is_empty())
    );
    let concrete = runs(body(&report, "crate::closed"))[0];
    assert_eq!(concrete.key.arguments, ["u8"]);
    assert_eq!(concrete.key.path, open.key.path);
    assert!(matches!(concrete.scope, CheckScope::Concrete {}));
    assert!(runs(concrete)[0].key.path.as_str().ends_with("::action"));
    assert_eq!(concrete.counts.copies, Count::Finite { maximum: 1 });
    assert!(
        !body(&report, "crate::unused")
            .inferred
            .effects
            .contains(Service::Clock)
    );
    for (name, reason) in [
        ("future", GapReason::Async),
        ("unused", GapReason::NotFollowed),
        ("default", GapReason::UnsupportedForm),
        ("raw", GapReason::UnsupportedForm),
    ] {
        assert!(
            report
                .gaps()
                .iter()
                .any(|gap| gap.name.contains(name) && gap.reason == reason),
            "{name}: {:?}",
            report.gaps()
        );
    }
    assert_eq!(report.gaps().len(), 4);
}

#[test]
fn expansion_limits_leave_gaps() {
    let dependency = facts(
        "fn local() { outside::clock(); }",
        ExpansionLimits {
            instances: 2,
            edges: 100,
        },
    );
    assert!(dependency.gaps().is_empty());
    assert_eq!(dependency.affected_by_limit(), 1);
    assert!(body(&dependency, "crate::local").places.iter().any(|p|
        matches!(p.fact, PlaceFact::Unknown { unknown } if unknown.reason == UnknownReason::ExpansionCap)));

    for limits in [
        ExpansionLimits {
            instances: 1,
            edges: 100,
        },
        ExpansionLimits {
            instances: 100,
            edges: 1,
        },
    ] {
        let report = facts("fn a() { b(); b(); } fn b() { outside::clock(); }", limits);
        assert!(!report.gaps().is_empty());
        assert_eq!(report.affected_by_limit(), 2);
        assert!(
            report
                .gaps()
                .iter()
                .all(|g| g.key.is_some() && g.reason == GapReason::ExpansionCap)
        );
        assert!(report.bodies().iter().all(|b| {
            b.inferred
                .unknowns
                .iter()
                .any(|u| u.reason == UnknownReason::ExpansionCap)
        }));
    }
}

#[test]
fn facts_equal_contracts_on_the_same_functions() {
    let code = r#"
        #[root] fn top() { middle() }
        #[root] fn middle() { leaf() }
        #[root] fn leaf() { let _ = b"abc".to_vec(); }
        #[root] fn generic<T: FnOnce()>(f:T) { f() }
        #[root] fn used() { generic(|| { std::time::Instant::now(); }); }
        #[root] fn recurse(n:u8) { if n>0 { leaf(); recurse(n-1); } }
    "#;
    let report = facts(&code.replace("#[root]", ""), ExpansionLimits::DEFAULT);
    let source = Source {
        name: "sample",
        package: "sample",
        text: &marked(code),
        dependencies: &[],
        is_inlined: false,
    };
    let checked = Workspace::new().compile(&source, |tcx| {
        build_graph(tcx, ExpansionLimits::DEFAULT).unwrap()
    });
    let roots = checked
        .input
        .reports(&checked.graph, &checked.callers)
        .unwrap();
    assert_eq!(roots.len(), 6);
    for root in roots {
        let b = body(&report, root.path().as_str());
        assert_eq!(root.inferred(), &b.inferred);
        assert_eq!(root.scope(), &b.scope);
        let Quantities::Checked { prefixes, .. } = root.bounds() else {
            panic!()
        };
        for (checked, found) in [
            (&prefixes.allocations, &b.counts.allocations),
            (&prefixes.copies, &b.counts.copies),
        ] {
            match (checked, found) {
                (Count::Repeated { recursive: a, .. }, Count::Repeated { recursive: b, .. }) => {
                    assert_eq!(a, b)
                }
                (Count::Unknown { reason: a, .. }, Count::Unknown { reason: b, .. }) => {
                    assert_eq!(a, b)
                }
                _ => assert_eq!(checked, found),
            }
        }
    }
}

#[test]
fn one_instance_accounts_for_every_known_receiver() {
    let report = facts(
        r#"
        trait Work { fn run(&self); }
        struct Plain;
        struct Heap;
        impl Work for Plain { fn run(&self) {} }
        impl Work for Heap { fn run(&self) { let _ = b"abc".to_vec(); } }
        fn generic<T: Work + ?Sized>(x: &T) { x.run(); }
        fn clean() { generic::<dyn Work>(&Plain); }
        fn allocates() { generic::<dyn Work>(&Heap); }
    "#,
        ExpansionLimits::DEFAULT,
    );
    let mut instances = report
        .bodies()
        .iter()
        .filter(|b| b.key.path.as_str() == "crate::generic<T>" && !b.key.arguments.is_empty());
    let instance = instances.next().unwrap();
    assert!(instances.next().is_none());
    assert!(!body(&report, "crate::clean").inferred.may_allocate);
    assert!(body(&report, "crate::allocates").inferred.may_allocate);
    assert!(instance.inferred.may_allocate);
    assert_eq!(instance.counts.allocations, Count::Finite { maximum: 1 });
    assert_eq!(instance.counts.copies, Count::Finite { maximum: 1 });
    assert_eq!(instance.runs.len(), 2);
}

#[test]
fn generic_closure_reports_its_caller_context() {
    let report = facts(
        r#"
        trait Work { fn outer(&self); fn inner(&self); }
        fn both<T: Work>(x: &T) { x.outer(); (|| x.inner())(); }
    "#,
        ExpansionLimits::DEFAULT,
    );
    let outer = body(&report, "crate::both<T>");
    let inner = &report.bodies()[*outer.runs.first().unwrap()];
    assert_eq!(inner.key.closures, [numbered(&[], 0)]);
    assert_eq!(inner.scope, outer.scope);
    let CheckScope::Generic { through_caller } = &inner.scope else {
        panic!()
    };
    assert_eq!(through_caller.len(), 2);
}

#[test]
fn item_paths_distinguish_the_value_namespace() {
    let code = r#"
        mod clock {
            #[root] pub fn now() { std::time::Instant::now(); let _ = b"abc".to_vec(); }
            pub fn each<T: Iterator>(mut t: T) { t.next(); }
            pub fn holds() { (|| { std::time::Instant::now(); })() }
        }
        fn clock() {
            #[root] fn now() {}
            fn each<T: Clone>(t: T) { t.clone(); }
            fn holds() { (|| {})() }
            now(); each(1u8); holds();
        }
        const X: () = { fn now() {} };
        static Y: () = { fn now() {} };
    "#;
    let report = facts(&code.replace("#[root]", ""), ExpansionLimits::DEFAULT);
    let public = body(&report, "crate::clock::now");
    assert!(public.inferred.effects.contains(Service::Clock));
    assert_eq!(public.counts.copies, Count::Finite { maximum: 1 });
    assert!(
        !body(&report, "crate::{fn clock}::now")
            .inferred
            .may_allocate
    );
    for name in [
        "crate::clock::each<T>",
        "crate::{fn clock}::each<T>",
        "crate::{const X}::now",
        "crate::{static Y}::now",
    ] {
        assert_eq!(body(&report, name).key.path.as_str(), name);
    }
    for (name, clock) in [
        ("crate::clock::holds", true),
        ("crate::{fn clock}::holds", false),
    ] {
        let outer = body(&report, name);
        let closure = &report.bodies()[*outer.runs.first().unwrap()];
        assert_eq!(closure.key.path, outer.key.path);
        assert_eq!(closure.inferred.effects.contains(Service::Clock), clock);
    }
    let checked = super::analyze(&marked(code));
    assert_eq!(
        checked.paths(),
        ["crate::clock::now", "crate::{fn clock}::now"]
    );
}

#[test]
fn item_paths_keep_both_gaps_and_bodies() {
    let report = facts(
        r#"
        mod parse { pub unsafe fn helper() {} pub async fn run() {} }
        fn parse() { fn helper() {} helper(); async fn run() {} }
    "#,
        ExpansionLimits::DEFAULT,
    );
    assert_eq!(report.bodies().len(), 2);
    assert_eq!(
        body(&report, "crate::{fn parse}::helper").counts.copies,
        Count::Finite { maximum: 0 }
    );
    assert_eq!(report.gaps().len(), 3);
    for name in [
        "crate::parse::helper",
        "crate::parse::run",
        "crate::{fn parse}::run",
    ] {
        assert!(
            report
                .gaps()
                .iter()
                .any(|g| g.key.as_ref().unwrap().path.as_str() == name)
        );
    }
}

#[test]
fn generic_and_concrete_callers_keep_the_same_owner() {
    let report = facts(
        r#"
        fn helper() -> Vec<u8> { b"abc".to_vec() }
        fn generic<T: Clone>(t: &T) { helper(); }
        fn concrete() { helper(); }
        unsafe fn raw() { std::time::Instant::now(); }
        fn calls_raw() { unsafe { raw() } }
    "#,
        ExpansionLimits::DEFAULT,
    );
    let helper = body(&report, "crate::helper");
    assert!(helper.places.iter().any(|p| p.fact == PlaceFact::Copy {}));
    for path in ["crate::generic<T>", "crate::concrete"] {
        let caller = body(&report, path);
        assert!(caller.places.is_empty(), "{path}");
        assert_eq!(caller.runs.len(), 1);
        assert_eq!(&report.bodies()[*caller.runs.first().unwrap()], helper);
    }
    assert!(
        body(&report, "crate::calls_raw")
            .places
            .iter()
            .any(|p| p.through.iter().any(|f| f.ends_with("::raw")))
    );
}

#[test]
fn closure_gaps_explain_what_the_walk_could_follow() {
    let opaque = facts(
        "fn spawned() { std::thread::spawn(|| {std::time::Instant::now();}).join(); }",
        ExpansionLimits::DEFAULT,
    );
    assert_eq!(opaque.gaps().len(), 1);
    assert_eq!(
        serde_json::to_string(&opaque.gaps()[0].reason).unwrap(),
        r#""not-followed""#
    );
    let cut = facts(
        "fn cut() { (|| outside::clock())(); }",
        ExpansionLimits {
            instances: 1,
            edges: 100,
        },
    );
    let closure = cut
        .gaps()
        .iter()
        .find(|g| !g.key.as_ref().unwrap().closures.is_empty())
        .unwrap();
    assert_eq!(closure.reason, GapReason::ExpansionCap);
}

#[test]
fn one_new_call_is_the_only_cause_of_the_counts_it_hides() {
    for (helpers, old, new) in [
        (
            r#"unsafe fn raw() { unsafe { std::arch::asm!("nop") } }"#,
            "fn wait() {}",
            "fn wait() { unsafe { raw() } }",
        ),
        (
            r#"fn inner<T>(_: &T) { unsafe { std::arch::asm!("nop") } }"#,
            "fn wait<T>(t: &T) {}",
            "fn wait<T>(t: &T) { inner(t) }",
        ),
        (
            r#"fn run(f: &dyn Fn()) { f(); unsafe { std::arch::asm!("nop") } }"#,
            "fn wait() {}",
            "fn wait() { run(&|| {}) }",
        ),
        (
            r#"unsafe extern "C" { fn getpid() -> i32; } unsafe fn raw() { unsafe { getpid(); } }"#,
            "fn wait() {}",
            "fn wait() { unsafe { raw() } }",
        ),
        (
            r#"unsafe extern "C" { fn getpid() -> i32; } fn run(f: &dyn Fn()) { f(); unsafe { getpid(); } }"#,
            "fn wait() {}",
            "fn wait() { run(&|| {}) }",
        ),
    ] {
        let before = facts(&format!("{helpers}\n{old}"), ExpansionLimits::DEFAULT);
        let after = facts(&format!("{helpers}\n{new}"), ExpansionLimits::DEFAULT);
        let changed = compare(&before, &after).unwrap();
        let causes: Vec<_> = changed
            .changes
            .iter()
            .filter(|(_, bodies)| bodies.keys().any(|key| key.path.as_str().contains("wait")))
            .filter(|(cause, _)| !matches!(cause, Cause::Body(_)))
            .collect();
        assert_eq!(causes.len(), 1, "{new}: {causes:?}");
        assert!(matches!(causes[0].0, Cause::Place(Side::After, _, 0)));
        // possible waiting and variation, or everything, plus both counts
        assert!(
            causes[0].1.values().next().unwrap().len() >= 3,
            "{causes:?}"
        );
    }
}

#[test]
fn functions_in_closures_and_unnamed_constants_stay_apart() {
    let code = r#"
        fn a() -> usize {
            let f = || { #[root] fn helper() { std::time::Instant::now(); } helper(); 1 };
            let n = const { #[root] fn helper() {} 3 };
            f() + n
        }
        struct Tuple([u8; { #[root] const fn size() -> usize { 3 } size() }]);
    "#;
    let report = facts(&code.replace("#[root]", ""), ExpansionLimits::DEFAULT);
    let closure = "crate::{fn a}::{closure#0}::helper";
    let constant = "crate::{fn a}::{constant#0}::helper";
    assert!(
        body(&report, closure)
            .inferred
            .effects
            .contains(Service::Clock)
    );
    assert!(body(&report, constant).inferred.effects.is_empty());
    let field = "crate::Tuple::0::{constant#0}::size";
    assert!(body(&report, field).inferred.effects.is_empty());
    assert_eq!(
        super::analyze(&marked(code)).paths(),
        [closure, constant, field]
    );
}

#[test]
fn closures_in_unnamed_constants_belong_to_the_code_around_them() {
    let report = facts(
        r#"
        static NAMED: fn() = || {};
        static INLINE: fn() = const { || {} };
        type Shared = [(); { let _ = || {}; 0 }];
        const Shared: fn() = const { || {} };
        struct Holder([(); { let _ = || {}; 0 }]);
        enum Flavor { Vanilla = { let _ = || {}; 0 } }
        fn lengths(_: [u8; { let _ = || {}; 3 }]) {
            struct Local([u8; { let _ = || {}; 3 }]);
            let _: [u8; { let _ = || {}; 3 }] = [0; { let _ = || {}; 3 }];
            sized::<{ let _ = || {}; 3 }>();
        }
        fn sized<const N: usize>() {}
        fn a() {
            let run = || {
                let run = const { const { || { std::time::Instant::now(); } } };
                run();
            };
            run();
        }
    "#,
        ExpansionLimits::DEFAULT,
    );
    let gaps: Vec<_> = report
        .gaps()
        .iter()
        .map(|gap| (gap.key.as_ref().unwrap(), gap.reason))
        .map(|(key, reason)| (key.path.as_str(), key.closures.clone(), reason))
        .collect();
    assert_eq!(
        gaps,
        [
            (
                "crate::NAMED",
                vec![numbered(&[], 0)],
                GapReason::NotFollowed
            ),
            (
                "crate::INLINE",
                vec![numbered(&[0], 0)],
                GapReason::NotFollowed
            ),
            (
                "crate::Shared",
                vec![numbered(&[0], 0)],
                GapReason::NotFollowed
            ),
        ]
    );
    let nested = [numbered(&[], 0), numbered(&[0, 0], 0)];
    let called = report
        .bodies()
        .iter()
        .find(|b| b.key.path.as_str() == "crate::a" && b.key.closures == nested)
        .unwrap();
    assert!(called.places.iter().any(|p| matches!(
        p.fact,
        PlaceFact::Service {
            service: Service::Clock
        }
    )));
}

#[test]
fn a_generic_caller_adds_no_work_to_a_closure_that_returns_a_pointer() {
    let code = "
        fn copy(to: &mut [u8; 4], from: &[u8; 4]) {
            unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), to.as_mut_ptr(), 4) }
        }
        type Copy = fn(&mut [u8; 4], &[u8; 4]);
        fn pointer() -> Copy { (|| copy as Copy)() }
        fn instance<const N: usize>() -> Copy { copy as Copy }
        fn instances() -> Copy { instance::<1>() }";
    let caller = "
        fn generic<T>(_: &T) -> Copy { instances(); pointer() }";
    let before = facts(code, ExpansionLimits::DEFAULT);
    let after = facts(&format!("{code}{caller}"), ExpansionLimits::DEFAULT);
    let work = |report: &FactsReport, body: &BodyFacts| {
        let runs = body.runs.iter().map(|&i| report.bodies()[i].key.clone());
        // each sample has its own folder
        let places = body.places.iter().map(|place| {
            let line = place.source.as_ref().map(|source| source.line);
            (
                place.fact,
                place.operation.clone(),
                line,
                place.through.clone(),
            )
        });
        (places.collect::<Vec<_>>(), runs.collect::<Vec<_>>())
    };
    assert_eq!(before.bodies().len(), 6);
    for body in before.bodies() {
        let same = after.bodies().iter().find(|b| b.key == body.key).unwrap();
        assert_eq!(work(&after, same), work(&before, body), "{:?}", body.key);
        let copies = body.key.path.as_str() == "crate::copy";
        assert_eq!(body.runs.is_empty() && !body.places.is_empty(), copies);
    }
}

#[test]
fn a_generic_caller_lists_a_callback_of_a_helper_that_copies_itself() {
    let report = facts(
        "
        type Copy = fn(&mut [u8; 4], &[u8; 4]);
        fn extra(to: &mut [u8; 4], from: &[u8; 4]) {
            unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), to.as_mut_ptr(), 4) }
        }
        fn pointer(to: &mut [u8; 4], from: &[u8; 4]) -> Copy {
            unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), to.as_mut_ptr(), 4) }
            extra
        }
        fn generic<T>(_: &T, to: &mut [u8; 4], from: &[u8; 4]) -> Copy { pointer(to, from) }
        fn concrete(to: &mut [u8; 4], from: &[u8; 4]) -> Copy { pointer(to, from) }",
        ExpansionLimits::DEFAULT,
    );
    let runs = |path| {
        let runs = body(&report, path).runs.iter();
        runs.map(|&i| report.bodies()[i].key.path.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(runs("crate::concrete"), ["crate::pointer"]);
    assert_eq!(runs("crate::generic<T>"), ["crate::extra"]);
    let places = &body(&report, "crate::generic<T>").places;
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].fact, PlaceFact::Copy {});
}

#[test]
fn a_generic_caller_lists_a_callback_that_repeats_the_operation_of_a_helper() {
    let report = facts(
        "
        fn pointer() -> fn() {
            std::time::Instant::now();
            || { std::time::Instant::now(); }
        }
        fn generic<T>(_: &T) -> fn() { pointer() }",
        ExpansionLimits::DEFAULT,
    );
    let generic = body(&report, "crate::generic<T>");
    let runs: Vec<_> = generic
        .runs
        .iter()
        .map(|&i| &report.bodies()[i].key)
        .collect();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].path.as_str(), "crate::pointer");
    assert_eq!(runs[0].closures, [numbered(&[], 0)]);
    let service = Service::Clock;
    let facts: Vec<_> = generic.places.iter().map(|place| place.fact).collect();
    assert_eq!(
        facts,
        [PlaceFact::Service { service }, PlaceFact::Variation {}]
    );
}

#[test]
fn arguments_defined_in_bodies_keep_their_instances_apart() {
    let report = facts(
        r#"
        trait Work { fn run(self); }
        fn take(f: impl FnOnce()) { f() }
        fn work<T: Work>(t: T) { t.run() }
        fn each<A: Work, B>(pair: (A, B)) { pair.0.run() }
        mod clock {
            pub struct Kind;
            impl super::Work for Kind { fn run(self) { std::time::Instant::now(); } }
            pub fn now() { super::take(|| { std::time::Instant::now(); }); }
        }
        fn clock() {
            struct Kind;
            impl Work for Kind { fn run(self) {} }
            fn now() { take(|| {}) }
            now();
            work(Kind);
            work(clock::Kind);
            each((Kind, clock::Kind));
            each((clock::Kind, Kind));
        }
    "#,
        ExpansionLimits::DEFAULT,
    );
    for name in ["crate::take<impl#0>", "crate::work<T>", "crate::each<A, B>"] {
        let instances: Vec<_> = report
            .bodies()
            .iter()
            .filter(|b| b.key.path.as_str() == name && !b.key.arguments.is_empty())
            .collect();
        assert_eq!(instances.len(), 2, "{name}: {:?}", report.bodies());
        // only one of the two runs the clock
        assert_eq!(
            instances
                .iter()
                .filter(|b| b.inferred.effects.contains(Service::Clock))
                .count(),
            1,
            "{name}"
        );
    }
    let plain = facts(
        "fn take<T>(_: T) {} mod m { pub struct S; } fn a() { take((m::S, || {})) }",
        ExpansionLimits::DEFAULT,
    );
    let instance = plain
        .bodies()
        .iter()
        .find(|b| b.key.path.as_str() == "crate::take<T>" && !b.key.arguments.is_empty())
        .unwrap();
    assert!(!instance.key.arguments[0].contains("crate::"));
}
