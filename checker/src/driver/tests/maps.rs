//! Map and set operations with the standard hasher and a deterministic builder

use super::{
    Checked, ExpansionLimits, Service, Source, UnknownReason, Workspace, analyze, analyze_with,
    build_graph, marked,
};

const OPERATIONS: &str = r#"
    use std::collections::{HashMap, HashSet};
    use std::hash::{BuildHasherDefault, DefaultHasher, RandomState};
    type Map = HashMap<u32, u32, BUILDER>;
    type Set = HashSet<u32, BUILDER>;
    #[root] fn map_new() -> Map { Map::NEW }
    #[root] fn map_capacity(n: usize) -> Map { Map::CAPACITY }
    #[root] fn map_get(m: &Map) -> Option<&u32> { m.get(&7) }
    #[root] fn map_get_mut(m: &mut Map) -> Option<&mut u32> { m.get_mut(&7) }
    #[root] fn map_contains(m: &Map) -> bool { m.contains_key(&7) }
    #[root] fn map_insert(m: &mut Map) -> Option<u32> { m.insert(7, 0) }
    #[root] fn map_try(m: &mut Map, n: usize) -> bool { m.try_reserve(n).is_ok() }
    #[root] fn map_entry(m: &mut Map) -> std::collections::hash_map::Entry<'_, u32, u32> { m.entry(7) }
    #[root] fn map_remove(m: &mut Map) -> Option<u32> { m.remove(&7) }
    #[root] fn map_iter(m: &Map) -> usize { m.iter().count() }
    #[root] fn map_retain(m: &mut Map) { m.retain(|k, v| k != v); }
    #[root] fn map_index(m: &Map) -> u32 { m[&7] }
    #[root] fn set_new() -> Set { Set::NEW }
    #[root] fn set_capacity(n: usize) -> Set { Set::CAPACITY }
    #[root] fn set_get(s: &Set) -> Option<&u32> { s.get(&7) }
    #[root] fn set_contains(s: &Set) -> bool { s.contains(&7) }
    #[root] fn set_insert(s: &mut Set) -> bool { s.insert(7) }
    #[root] fn set_try(s: &mut Set, n: usize) -> bool { s.try_reserve(n).is_ok() }
    #[root] fn set_remove(s: &mut Set) -> bool { s.remove(&7) }
    #[root] fn set_iter(s: &Set) -> usize { s.iter().count() }
    #[root] fn set_retain(s: &mut Set) { s.retain(|k| *k != 0); }
"#;

#[test]
fn maps_and_sets() {
    for (builder, new, capacity, startup) in [
        (
            "RandomState",
            "new()",
            "with_capacity(n)",
            &[Service::Fs][..],
        ),
        (
            "BuildHasherDefault<DefaultHasher>",
            "with_hasher(Default::default())",
            "with_capacity_and_hasher(n, Default::default())",
            &[][..],
        ),
    ] {
        let source = OPERATIONS
            .replace("BUILDER", builder)
            .replace("NEW", new)
            .replace("CAPACITY", capacity);
        let checked = analyze(&marked(&source));
        for collection in ["map", "set"] {
            let op = |name: &str| checked.root(&format!("crate::{collection}_{name}"));
            op("new").assert(startup, false, &[]);
            op("capacity").assert(startup, true, &[]);
            op("insert").assert(&[], true, &[]);
            assert!(op("insert").may_exhaust());
            assert!(op("capacity").may_exhaust());
            op("try").assert(&[], true, &[]);
            assert!(!op("try").may_exhaust());
            for name in ["get", "contains", "remove", "iter", "retain"] {
                op(name).assert(&[], false, &[]);
            }
        }
        checked.root("crate::map_get_mut").assert(&[], false, &[]);
        checked.root("crate::map_index").assert(&[], false, &[]);
        checked.root("crate::map_entry").assert(&[], true, &[]);
    }
}

#[test]
fn maps_virtual_calls_use_the_selected_slot() {
    let checked = analyze(&marked(
        r#"
        trait Base { fn plain(&self) -> u8; }
        trait Work: Base { fn run(&mut self); fn unused(&self); }
        struct Job(u8);
        impl Base for Job { fn plain(&self) -> u8 { self.0 } }
        impl Work for Job {
            fn run(&mut self) { std::time::Instant::now(); }
            fn unused(&self) { std::hint::black_box(Box::new(1)); }
        }
        #[root] fn clean(x: u8) -> u8 {
            let job = Job(x);
            let object: &dyn Work = &job;
            let copy = object;
            copy.plain()
        }
        #[root] fn clock(x: u8) {
            let mut job = Job(x);
            let object: &mut dyn Work = &mut job;
            let borrowed = &mut *object;
            borrowed.run();
        }
        #[root] fn closure(mut x: u8) {
            let mut f = || { x += 1; std::hint::black_box(Box::new(x)); };
            let object: &mut dyn FnMut() = &mut f;
            for _ in 0..2 { object(); }
        }
    "#,
    ));
    checked.root("crate::clean").assert(&[], false, &[]);
    checked
        .root("crate::clock")
        .assert(&[Service::Clock], false, &[]);
    checked.root("crate::closure").assert(&[], true, &[]);
}

#[test]
fn maps_virtual_calls_require_an_unmodified_origin() {
    let checked = analyze(&marked(
        r#"
        trait Work { fn run(&self); }
        trait More: Work {}
        struct Plain;
        impl Work for Plain { fn run(&self) {} }
        impl More for Plain {}
        struct Timed;
        impl Work for Timed { fn run(&self) { std::time::Instant::now(); } }
        struct Slot<'a>(&'a dyn Work);
        fn pick() -> &'static dyn Work { &Timed }
        fn replace(slot: &mut &dyn Work) { *slot = &Timed; }
        #[root] fn ambiguous(b: bool) {
            let x: &dyn Work = if b { &Plain } else { &Timed };
            x.run();
        }
        #[root] fn borrowed() {
            let mut x: &dyn Work = &Plain;
            replace(&mut x);
            x.run();
        }
        #[root] fn raw() {
            let mut x: &dyn Work = &Plain;
            let slot = &raw mut x;
            unsafe { *slot = &Timed; }
            x.run();
        }
        #[root] fn parameter(x: &dyn Work) { x.run(); }
        #[root] fn field() { let x = Slot(&Timed); x.0.run(); }
        #[root] fn returned() { pick().run(); }
        #[root] fn repeated(n: usize) {
            let mut x: &dyn Work = &Plain;
            for _ in 0..n { x = &Timed; }
            x.run();
        }
        #[root] fn upcast() {
            let more: &dyn More = &Plain;
            let x: &dyn Work = more;
            x.run();
        }
        #[root] fn drop_object() {
            let object: Box<dyn Work> = Box::new(Plain);
            drop(object);
        }
    "#,
    ));
    for name in [
        "ambiguous",
        "borrowed",
        "raw",
        "parameter",
        "field",
        "returned",
        "repeated",
        "upcast",
        "drop_object",
    ] {
        let root = checked.root(&format!("crate::{name}"));
        assert_eq!(
            root.unknowns(),
            [UnknownReason::DynamicDispatch],
            "{}",
            root.dump()
        );
    }
}

#[test]
fn maps_direct_calls_keep_borrowed_targets_separate() {
    let checked = analyze(&marked(
        r#"
        trait Work { fn run(&self); }
        struct Timed;
        struct Plain;
        impl Work for Timed { fn run(&self) { std::time::Instant::now(); } }
        impl Work for Plain { fn run(&self) {} }
        fn invoke(x: &dyn Work) { x.run(); }
        fn forward(flag: bool, x: &dyn Work) {
            if flag { forward(false, x); } else { invoke(x); }
        }
        fn overwrite(mut x: &dyn Work) { x = &Timed; x.run(); }
        fn replace(x: &mut &dyn Work) { *x = &Timed; }
        fn aliased(mut x: &dyn Work) { replace(&mut x); x.run(); }
        fn second(_: &dyn Work, y: &dyn Work) { y.run(); }
        fn generic<T: Work + ?Sized>(x: &T) { nested(x); }
        fn nested<T: Work + ?Sized>(x: &T) { x.run(); }
        fn nested_overwrite<'a, T: Work + ?Sized>(mut x: &'a T, y: &'a T) { x = y; nested(x); }
        #[root] fn clean() { forward(true, &Plain); }
        #[root] fn clock() { forward(true, &Timed); }
        #[root] fn unknown(x: &dyn Work) { forward(true, x); }
        #[root] fn modified() { overwrite(&Plain); }
        #[root] fn through_alias() { aliased(&Plain); }
        #[root] fn different(x: &dyn Work) { second(&Plain, x); }
        #[root] fn later(x: &dyn Work) { second(x, &Timed); }
        #[root] fn generic_clean() { generic::<dyn Work>(&Plain); }
        #[root] fn generic_clock() { generic::<dyn Work>(&Timed); }
        #[root] fn generic_unknown(x: &dyn Work) { generic(x); }
        #[root] fn generic_modified(x: &dyn Work) { nested_overwrite::<dyn Work>(&Plain, x); }
    "#,
    ));
    for name in ["clean", "generic_clean"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[], false, &[]);
    }
    for name in ["clock", "later", "generic_clock"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[Service::Clock], false, &[]);
    }
    for name in [
        "unknown",
        "different",
        "modified",
        "through_alias",
        "generic_unknown",
        "generic_modified",
    ] {
        checked.root(&format!("crate::{name}")).assert(
            &[],
            false,
            &[UnknownReason::DynamicDispatch],
        );
    }
}

#[test]
fn table_cleanup_tracks_the_element_of_each_borrowed_map() {
    let checked = analyze(&marked(
        r#"
        use std::collections::HashMap;
        struct Plain;
        struct Timed;
        impl Drop for Plain { fn drop(&mut self) {} }
        impl Drop for Timed { fn drop(&mut self) { std::time::Instant::now(); } }
        fn grow<V>(m: &mut HashMap<u32,V>) { m.reserve(5); }
        #[root] fn clean(m: &mut HashMap<u32,Plain>) { grow(m); }
        #[root] fn timed(m: &mut HashMap<u32,Timed>) { grow(m); }
        #[root] fn both(m: &mut HashMap<u32,Plain>, n: &mut HashMap<u32,Timed>) {
            grow(m);
            grow(n);
        }
        #[root] fn fallible(m: &mut HashMap<u32,Timed>) -> bool {
            m.try_reserve(5).is_ok()
        }
    "#,
    ));
    checked.root("crate::clean").assert(&[], true, &[]);
    for name in ["timed", "both", "fallible"] {
        let root = checked.root(&format!("crate::{name}"));
        root.assert(&[Service::Clock], true, &[]);
        assert_eq!(root.may_exhaust(), name != "fallible");
    }
}

#[test]
fn table_rules_exclude_an_external_hashbrown() {
    let workspace = Workspace::new();
    workspace.dependency(
        "hashbrown",
        "hashbrown",
        r#"
        pub mod raw {
            pub enum Fallibility { Fallible, Infallible }
            impl Fallibility {
                pub fn capacity_overflow(self) { std::time::Instant::now(); }
                pub fn alloc_err(self) { std::hint::black_box(Box::new(3)); }
            }
        }
    "#,
    );
    let checked = analyze_with(
        &workspace,
        &marked(
            r#"
        use hashbrown::raw::Fallibility;
        #[root] fn capacity() { Fallibility::Infallible.capacity_overflow(); }
        #[root] fn alloc() { Fallibility::Fallible.alloc_err(); }
    "#,
        ),
        &["hashbrown"],
    );
    checked
        .root("crate::capacity")
        .assert(&[Service::Clock], false, &[]);
    checked.root("crate::alloc").assert(&[], true, &[]);
}

#[test]
fn table_set_entry_on_compilers_with_the_feature() {
    // stable Rust still gates this API, so use the driver's library test harness
    let text = marked(
        r#"
        #![feature(hash_set_entry)]
        use std::collections::HashSet;
        use std::hash::{BuildHasherDefault,DefaultHasher};
        #[root] fn fixed() {
            let mut set = HashSet::<u32,BuildHasherDefault<DefaultHasher>>::default();
            set.entry(1).or_insert();
        }
        #[root] fn random() {
            let mut set = HashSet::new();
            set.entry(1u32).or_insert();
        }
    "#,
    );
    let source = Source {
        name: "sample",
        package: "sample",
        text: &text,
        dependencies: &[],
        is_inlined: false,
    };
    for level in [0, 3] {
        let flags = ["--edition=2024".into(), format!("-Copt-level={level}")];
        let checked = Workspace::new().compile_with_flags(&source, &flags, |tcx| {
            Checked(build_graph(tcx, ExpansionLimits::DEFAULT).unwrap())
        });
        checked.root("crate::fixed").assert(&[], true, &[]);
        checked
            .root("crate::random")
            .assert(&[Service::Fs], true, &[]);
    }
}

#[test]
fn generic_table_callbacks() {
    let checked = analyze(&marked(
        r#"
        use std::{collections::HashMap, hash::{BuildHasher,Hash}};
        #[root] fn insert<K: Eq + Hash, V, S: BuildHasher>(map: &mut HashMap<K,V,S>, k: K, v: V) { map.insert(k, v); }
        #[root] fn key<K: Eq + Hash>(map: &mut HashMap<K,u32>, k: K) {map.insert(k, 1);}
    "#,
    ));
    checked.root("crate::key<K>").assert(&[], true, &[]);
    checked
        .root("crate::insert<K, V, S>")
        .assert(&[], true, &[UnknownReason::HandedOver]);
}
