use bloodlust_checker::graph::{Fact, UnknownDimension};

use super::{
    Checked, ExpansionLimits, Reached, Source, Workspace, analyze_with, marked, try_analyze_in,
};

/// Findings of the clause behind one root: everything known first, then everything unknown
fn sources(root: &Reached<'_>) -> (Vec<String>, Vec<String>) {
    let named = |is_wanted: &dyn Fn(Fact) -> bool| {
        let mut names = root
            .observed()
            .filter(|observation| is_wanted(observation.fact))
            .map(|observation| observation.operation.clone())
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        names
    };

    (
        named(&|fact| fact == Fact::MayVary),
        named(&|fact| {
            matches!(fact, Fact::Unknown(unknown)
                if unknown.dimension == UnknownDimension::Variation)
        }),
    )
}

fn compile(workspace: &Workspace, text: &str, is_inlined: bool) -> Checked {
    let source = Source {
        name: "sample",
        package: "sample",
        text: &marked(text),
        dependencies: &["helper"],
        is_inlined,
    };
    try_analyze_in(workspace, &source, ExpansionLimits::DEFAULT).unwrap()
}

/// Statements behind helpers of this crate and of another one, with the names that must appear
#[test]
fn inlining_moves_no_source_out_of_sight() {
    const HELPER: &str = "
        #[inline(always)] pub fn address(x: &u32) -> usize { x as *const u32 as usize }
        #[inline(always)] pub fn same(x: &u32, y: &u32) -> bool { std::ptr::eq(x, y) }
        #[inline(always)] pub fn total(x: f32, y: f32) -> f32 { x + y }
        #[inline(always)] pub fn last(x: &[u32]) -> Option<&u32> { x.iter().next_back() }";
    const TEXT: &str = r#"
        #[repr(C)] pub struct Padded { a: u8, b: u32 }
        static mut PLAIN: u32 = 0;
        #[inline(always)] fn plain() -> u32 { unsafe { PLAIN } }
        #[root] fn address(x: &u32) -> usize { helper::address(x) }
        #[root] fn same(x: &u32, y: &u32) -> bool { helper::same(x, y) }
        #[root] fn total(x: f32, y: f32) -> f32 { helper::total(x, y) }
        #[root] fn state() -> u32 { plain() }
        #[root] fn bytes(x: Padded) -> [u8; 8] { unsafe { std::mem::transmute(x) } }
        #[root] fn last(x: &[u32]) -> Option<&u32> { helper::last(x) }
        #[root] fn walk(x: &[u32]) -> u32 { x.iter().fold(0, |a, b| a ^ b) }
        #[root] fn element(x: &[&u32], y: &u32) -> bool {
            x.iter().any(|z| std::ptr::eq(*z, y))
        }
    "#;
    for is_inlined in [false, true] {
        let workspace = Workspace::new();
        let helper = Source {
            name: "helper",
            package: "helper",
            text: HELPER,
            dependencies: &[],
            is_inlined,
        };
        workspace.compile(&helper, |_| ());
        let checked = compile(&workspace, TEXT, is_inlined);
        let varies = |path: &str| sources(&checked.root(path));
        let shows = |operation: &str| (vec![operation.to_owned()], vec![]);

        assert_eq!(
            varies("crate::address"),
            shows("address of a pointer as a number")
        );
        assert_eq!(varies("crate::same"), shows("comparison of two addresses"));
        assert_eq!(varies("crate::total"), shows("arithmetic with floats"));
        // optimized code can share the pointer checks of the debug profile, which only adds a finding
        let state = varies("crate::state").0;
        assert!(
            state.contains(&"mutable static `sample::PLAIN`".to_owned()),
            "{state:?}"
        );
        let bytes = "`sample::Padded` seen as `[u8; 8]`".to_owned();
        assert_eq!(varies("crate::bytes"), (vec![], vec![bytes]));
        // the iterator compares addresses too, and its review covers no callback
        assert_eq!(varies("crate::last"), (vec![], vec![]));
        assert_eq!(varies("crate::walk"), (vec![], vec![]));
        assert_eq!(
            varies("crate::element"),
            shows("comparison of two addresses")
        );
    }
}

#[test]
fn a_review_of_the_library_covers_no_crate_with_the_same_paths() {
    let workspace = Workspace::new();
    // the paths of two reviewed functions, in a crate with the name of the library
    workspace.dependency(
        "alloc",
        "alloc",
        "pub mod rcs { pub mod rc {
            pub fn is_dangling(x: *const u32) -> bool { x as usize == 7 }
        } }
        pub mod slice { pub mod sort { pub mod stable { pub mod quicksort {
            pub fn stable_partition(x: *const u32, y: *const u32) -> bool { x < y }
        } } } }",
    );
    let checked = analyze_with(
        &workspace,
        &marked(
            "#[root] fn dangling(x: *const u32) -> bool { alloc::rcs::rc::is_dangling(x) }
            #[root] fn partition(x: *const u32, y: *const u32) -> bool {
                alloc::slice::sort::stable::quicksort::stable_partition(x, y)
            }
            #[root] fn library(x: std::rc::Weak<u32>) -> bool { x.upgrade().is_some() }",
        ),
        &["alloc"],
    );
    let varies = |path: &str| sources(&checked.root(path)).0;
    assert_eq!(
        varies("crate::dangling"),
        ["address of a pointer as a number"]
    );
    assert_eq!(varies("crate::partition"), ["comparison of two addresses"]);
    assert_eq!(varies("crate::library"), [""; 0]);
}

/// The type of a value decides what a view of its storage can show
#[test]
fn only_bytes_with_a_value_may_change_their_type() {
    let checked = super::analyze(&marked(
        r#"
        use std::{mem::{ManuallyDrop, MaybeUninit, transmute}, num::NonZeroU32, ptr::NonNull};
        use std::sync::atomic::AtomicU32;
        #[repr(C)] pub struct Full { a: u16, b: u16, c: u32 }
        #[repr(transparent)] pub struct Wrapped(u32);
        #[repr(C)] pub union Same { a: u32, b: u32 }
        #[root] fn words(x: [u16; 2]) -> [u16; 2] { unsafe { transmute::<u32, _>(transmute(x)) } }
        #[root] fn fields(x: Full) -> u64 { unsafe { transmute(x) } }
        #[root] fn wrapped(x: &Wrapped) -> &u32 { unsafe { transmute(x) } }
        #[root] fn niche(x: Option<NonZeroU32>) -> u32 { unsafe { transmute(x) } }
        #[root] fn union(x: Same) -> u32 { unsafe { x.b } }
        #[root] fn view(x: &[u32; 2]) -> &[u8; 8] { unsafe { &*(x as *const [u32; 2]).cast() } }
        #[root] fn option(x: Option<u32>) -> [MaybeUninit<u8>; 8] { unsafe { transmute(x) } }
        #[root] fn tuple(x: &(u8, u32)) -> &[MaybeUninit<u8>; 8] {
            unsafe { &*(x as *const (u8, u32)).cast() }
        }
        #[root] fn pointer(x: NonNull<u8>) -> usize { unsafe { transmute(x) } }
        #[repr(C)] pub union Either { atomic: ManuallyDrop<AtomicU32>, plain: u32 }
        #[repr(C)] pub struct Counted { count: AtomicU32, size: u32 }
        pub enum Only { One(AtomicU32) }
        #[root] fn atomic(x: &AtomicU32) -> &u32 { unsafe { transmute(x) } }
        #[root] fn atomics(x: &[AtomicU32]) -> &[u32] { unsafe { &*(x as *const [_] as *const _) } }
        #[root] fn atomic_union(x: &Either) -> u32 { unsafe { x.plain } }
        #[root] fn atomic_field(x: &Counted) -> &[u32; 2] { unsafe { transmute(x) } }
        #[root] fn atomic_enum(x: &Only) -> &u32 { unsafe { transmute(x) } }
        #[root] fn atomic_pointer(x: &AtomicU32) -> *mut u32 { x.as_ptr() }
        #[root] fn atomic_owned(x: &mut AtomicU32) -> u32 { *x.get_mut() }
        #[root] fn atomic_moved(x: AtomicU32) -> AtomicU32 { AtomicU32::new(x.into_inner()) }
        "#,
    ));
    let varies = |path: &str| sources(&checked.root(path));
    for path in [
        "words",
        "fields",
        "wrapped",
        "niche",
        "union",
        "view",
        "atomic_owned",
        "atomic_moved",
    ] {
        assert_eq!(
            varies(&format!("crate::{path}")),
            (vec![], vec![]),
            "{path}"
        );
    }
    for path in [
        "option",
        "tuple",
        "atomic",
        "atomics",
        "atomic_union",
        "atomic_field",
        "atomic_enum",
    ] {
        let (known, unknown) = varies(&format!("crate::{path}"));
        assert_eq!((known.len(), unknown.len()), (0, 1), "{path}: {unknown:?}");
        let is_named =
            unknown[0].contains(" seen as ") || unknown[0].starts_with("field of the union");
        assert!(is_named, "{path}: {unknown:?}");
    }
    assert_eq!(
        varies("crate::pointer").0,
        ["address of a pointer as a number"]
    );
    assert_eq!(varies("crate::atomic_pointer").0, ["storage of an atomic"]);
}
