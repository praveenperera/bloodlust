//! Values that must be finished, in every way that a program can lose or keep one
//!
//! The fixture says itself what has to happen. Each function in `dropped`, `escaped` and `unsure`
//! needs a finding of that kind, and nothing in `kept` and `everyday` may have any. `refused` holds the
//! correct programs that the guide calls out of reach, and `open` generic code without a use. A new
//! function there is a new control, so none can be forgotten

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

use serde_json::Value;

use crate::{
    Control,
    controls::Area,
    harness::{
        Checked, Consumer, Profile, Selection, Target, build_library, check_fixture, fixtures,
    },
};

const DUTIES: Selection = Selection {
    package: "matrix-duties",
    target: Target::Lib,
    features: "",
    expect: "static-matrix/duties/expect.json",
};
const HANDLES: Selection = Selection {
    package: "matrix-handles",
    target: Target::Lib,
    features: "",
    expect: "static-matrix/handles/expect.json",
};
const RECEIVED: Selection = Selection {
    package: "matrix-received",
    target: Target::Lib,
    features: "",
    expect: "static-matrix/received/expect.json",
};
/// Program of the same package without a loss
const RECEIVER: Selection = Selection {
    target: Target::Bin,
    expect: "static-matrix/received/expect-program.json",
    ..RECEIVED
};

/// What the name of a module in the fixtures promises about each of its functions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Dropped,
    Escaped,
    Unsure,
    Kept,
    Everyday,
    Refused,
    Open,
}

impl Fate {
    /// Everything that both fixtures have
    const COMMON: [Self; 4] = [Self::Dropped, Self::Escaped, Self::Unsure, Self::Kept];
    const ALL: [Self; 7] = [
        Self::Dropped,
        Self::Escaped,
        Self::Unsure,
        Self::Kept,
        Self::Everyday,
        Self::Refused,
        Self::Open,
    ];

    const fn module(self) -> &'static str {
        match self {
            Self::Dropped => "dropped",
            Self::Escaped => "escaped",
            Self::Unsure => "unsure",
            Self::Kept => "kept",
            Self::Everyday => "everyday",
            Self::Refused => "refused",
            Self::Open => "open",
        }
    }

    /// Whether the findings of one function are what the module promises
    fn holds(self, found: &[Self]) -> bool {
        match self {
            // a loss can come with a gap behind the same call
            Self::Dropped | Self::Escaped => found.contains(&self),
            Self::Unsure => !found.is_empty() && found.iter().all(|fate| *fate == self),
            Self::Refused => !found.is_empty(),
            Self::Kept | Self::Everyday | Self::Open => found.is_empty(),
        }
    }
}

/// Reads what happened to the value, and requires the code that belongs to it
fn fate(finding: &Value) -> Fate {
    let reason = &finding["reason"];
    let fate = if reason == "dropped" {
        Fate::Dropped
    } else if reason.get("escaped").is_some() {
        Fate::Escaped
    } else {
        assert!(reason.get("unknown").is_some(), "{finding}");
        Fate::Unsure
    };
    let code = finding["code"].as_str().unwrap();
    match fate {
        Fate::Unsure => assert!(matches!(code, "BL201" | "BL202"), "{finding}"),
        _ => assert_eq!(code, "BL103", "{finding}"),
    }

    fate
}

/// Checks every fixture. Only a manifest asks for the two types in `handles`, and nothing in `received`
/// names the value that a dependency hands over
pub fn every_way(profile: Profile) -> Vec<Control> {
    [
        (DUTIES, "duties", "bloodlust::linear::Duty", &Fate::ALL[..]),
        (
            HANDLES,
            "handles",
            "std::thread::JoinHandle, std::io::BufWriter",
            &Fate::COMMON[..],
        ),
        (
            RECEIVED,
            "received",
            "bloodlust::linear::Duty",
            &[Fate::Dropped, Fate::Kept][..],
        ),
    ]
    .into_iter()
    .flat_map(|(selection, directory, followed, fates)| {
        controls(
            profile,
            directory,
            followed,
            fates,
            &check_fixture(selection, profile),
        )
    })
    .chain([no_result_without_a_loss(profile)])
    .collect()
}

/// A crate that never names such a value did not ask for the check, so only a finding is shown
fn no_result_without_a_loss(profile: Profile) -> Control {
    let checked = check_fixture(RECEIVER, profile);
    assert_eq!(checked.status, Some(2), "{}", checked.stderr);
    assert!(
        checked
            .stderr
            .contains("  reviewed: bloodlust::linear::Duty\n  found:    nothing\n"),
        "{}",
        checked.stderr
    );

    Control {
        profile,
        area: Area::Duties,
        name: "received::no_result_without_a_loss".to_owned(),
    }
}

fn controls(
    profile: Profile,
    directory: &str,
    followed: &str,
    expected: &[Fate],
    checked: &Checked,
) -> Vec<Control> {
    assert_eq!(checked.status, Some(1), "{}", checked.stderr);
    assert!(
        checked
            .stderr
            .contains(&format!("FAIL whole crate, must finish: {followed}\n")),
        "{}",
        checked.stderr
    );
    let obligations = &checked.result["report"]["obligations"];
    if directory == "duties" {
        // the inlined Disconnected constructor must not hide the write inside send
        assert!(
            obligations["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|loss| {
                    loss["function"] == "matrix_duties::dropped::channel"
                        && loss["code"] == "BL201"
                        && loss["operation"] == "core::ptr::write"
                }),
            "{}",
            checked.stderr
        );
        assert!(
            checked
                .stderr
                .contains("create and finish the value in a function that is not async"),
            "{}",
            checked.stderr
        );
    }
    assert_eq!(obligations["outcome"], "fail");

    let mut found = BTreeMap::<String, Vec<Fate>>::new();
    for finding in obligations["findings"].as_array().unwrap() {
        found
            .entry(control_name(finding))
            .or_default()
            .push(fate(finding));
    }

    let open = obligations["open"]
        .as_array()
        .unwrap()
        .iter()
        .map(control_name)
        .collect::<BTreeSet<_>>();

    let mut controls = Vec::new();
    let mut wrong = Vec::new();
    for &expected in expected {
        for name in functions(directory, expected) {
            let fates = found.remove(&name).unwrap_or_default();
            if expected == Fate::Escaped {
                // thread_local! generates two statics. Its drop alone is no evidence of an escape
                if name == "escaped::thread_local_static" {
                    assert_eq!(
                        fates.iter().filter(|&&fate| fate == Fate::Escaped).count(),
                        2
                    );
                } else {
                    assert_eq!(fates, [Fate::Escaped], "{name}");
                }
            }
            let is_open = open.contains(&name);
            let is_open_right = match expected {
                Fate::Open => is_open,
                Fate::Kept | Fate::Everyday => !is_open,
                Fate::Dropped | Fate::Escaped | Fate::Unsure | Fate::Refused => true,
            };
            if !expected.holds(&fates) || !is_open_right {
                wrong.push(format!("{name}: {fates:?}, open: {is_open}"));
            }
            controls.push(Control {
                profile,
                area: Area::Duties,
                name: format!("{directory}::{name}"),
            });
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}\n{}", checked.stderr);
    assert!(found.is_empty(), "findings outside of a control: {found:?}");

    controls
}

/// Returns the control that a finding belongs to, as in `dropped::replaced`
///
/// Closures and items inside of a control count for it, so the path can go on behind the name or
/// stand inside of a longer label
fn control_name(finding: &Value) -> String {
    let label = finding["function"].as_str().unwrap();
    let start = Fate::ALL
        .iter()
        .find_map(|fate| label.find(&format!("::{}::", fate.module())))
        .unwrap_or_else(|| panic!("not in a control: {finding}"));

    label[start + 2..]
        .split("::")
        .take(2)
        .map(|part| {
            let end = part.find(|c: char| !c.is_alphanumeric() && c != '_');
            &part[..end.unwrap_or(part.len())]
        })
        .collect::<Vec<_>>()
        .join("::")
}

/// Lists the functions at the top of one module of a fixture
fn functions(directory: &str, fate: Fate) -> Vec<String> {
    let module = fate.module();
    let path = fixtures().join(format!("static-matrix/{directory}/src/{module}.rs"));
    let text = fs::read_to_string(path).unwrap();
    let names = text
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("pub ")?;
            let line = line.strip_prefix("async ").unwrap_or(line);
            let name = line.strip_prefix("fn ")?;
            let end = name.find(|c: char| !c.is_alphanumeric() && c != '_')?;
            Some(format!("{module}::{}", &name[..end]))
        })
        .collect::<Vec<_>>();
    assert!(!names.is_empty(), "no control in {module}");

    names
}

/// Compares all losses, so an unrelated drop or a second copy cannot hide a missing finding
fn check_losses(project: &Consumer, source: &str, expected: &[(&str, &str)]) {
    let checked = check_findings(project, source, expected);
    assert_eq!(
        checked.result["report"]["obligations"]["open"],
        serde_json::json!([]),
        "{}",
        checked.stderr
    );
}

fn check_findings(project: &Consumer, source: &str, expected: &[(&str, &str)]) -> Checked {
    const DEFINITIONS: &str = r#"
        use bl::linear::Duty;
        pub struct Up(Duty);
        impl Up {
            pub fn abort(self) { self.0.fulfil() }
            pub const fn mark(&mut self) {}
            pub const fn look(&self) -> usize { 3 }
        }
        pub const fn made() -> Up { Up(Duty::new()) }
    "#;
    project.write(
        "static-matrix/duties/src/lib.rs",
        &format!("{DEFINITIONS}\n{source}"),
    );
    let checked = project.check(DUTIES, Profile::Dev);
    let obligations = &checked.result["report"]["obligations"];
    let status = i32::from(!expected.is_empty());
    assert_eq!(checked.status, Some(status), "{}", checked.stderr);
    let findings = obligations["findings"].as_array().unwrap();
    assert_eq!(findings.len(), expected.len(), "{}", checked.stderr);
    for &(name, code) in expected {
        let matches = findings.iter().filter(|loss| {
            loss["function"].as_str().unwrap().contains(name) && loss["code"] == code
        });
        assert_eq!(matches.count(), 1, "{name} {code}\n{}", checked.stderr);
    }
    checked
}

#[test]
fn constant_borrows_end_or_keep_the_storage() {
    let project = Consumer::new("constant-storage");
    check_losses(
        &project,
        r#"
        pub fn marked() { const U: Up = { let mut u = made(); u.mark(); u }; U.abort() }
        pub fn looked() { const U: (usize, Up) = { let u = made(); (u.look(), u) }; U.1.abort() }
        pub fn inline() { const { let mut u = made(); u.mark(); u }.abort() }
        pub const N: usize = { let u = Duty::new(); let _r = &u; u.fulfil(); 1 };
        pub const EMPTY: &Option<Up> = &None;
        pub const MIXED: (&Option<Up>, Option<Up>) = (&None, None);
    "#,
        &[],
    );
    check_losses(
        &project,
        r#"
        const A: Up = made();
        pub const DIRECT: &Up = &made();
        pub const RAW: *const Up = &raw const *&made();
        pub const FIELD: &Duty = &made().0;
        pub const NESTED: ((&Up, Option<Up>), usize) = ((&made(), None), 1);
        pub struct Pair { pub a: &'static Up, pub b: Option<Up> }
        pub const STRUCT: Pair = Pair { a: &made(), b: None };
        pub const CAST: *const () = &made() as *const Up as *const ();
        pub const TAIL: &Up = { let _n = 42; &made() };
        pub const FROM_A: &Up = &A;
        pub const fn borrow(arg: &Up) -> &Up { arg }
        pub const INDIRECT: &Up = borrow(DIRECT);
        pub const INLINE: &Up = const { &made() };
        pub static STATIC: &Up = &made();
    "#,
        &[
            ("::DIRECT", "BL103"),
            ("::RAW", "BL103"),
            ("::FIELD", "BL103"),
            ("::NESTED", "BL103"),
            ("::STRUCT", "BL103"),
            ("::CAST", "BL103"),
            ("::TAIL", "BL103"),
            ("::FROM_A", "BL103"),
            ("::INLINE::", "BL103"),
            ("::STATIC", "BL103"),
        ],
    );
}

#[test]
fn copies_of_owned_storage_are_unknown() {
    let project = Consumer::new("copy-storage");
    check_losses(
        &project,
        r#"
        use std::{mem::MaybeUninit, ptr::{self, NonNull}};
        pub fn overwrite(dst: &mut Up, src: &Up) {
            unsafe { ptr::copy_nonoverlapping(src, dst, 1) }
        }
        pub unsafe fn duplicate(u: &Up) -> Up {
            let mut d = MaybeUninit::<Up>::uninit();
            unsafe { ptr::copy_nonoverlapping(u, d.as_mut_ptr(), 1); d.assume_init() }
        }
        pub unsafe fn to_const(src: *const Up, dst: *mut Up) {
            unsafe { src.copy_to_nonoverlapping(dst, 1) }
        }
        pub unsafe fn to_mut(src: *mut Up, dst: *mut Up) {
            unsafe { src.copy_to_nonoverlapping(dst, 1) }
        }
        pub unsafe fn from_ptr(src: *const Up, dst: *mut Up) {
            unsafe { dst.copy_from_nonoverlapping(src, 1) }
        }
        pub unsafe fn to_nonnull(src: NonNull<Up>, dst: NonNull<Up>) {
            unsafe { src.copy_to_nonoverlapping(dst, 1) }
        }
        pub unsafe fn from_nonnull(src: NonNull<Up>, dst: NonNull<Up>) {
            unsafe { dst.copy_from_nonoverlapping(src, 1) }
        }
        #[expect(unstable_imports, reason = "exercise the legacy intrinsic spelling on this compiler")]
        pub unsafe fn intrinsic(src: *const Up, dst: *mut Up) {
            unsafe { std::intrinsics::copy_nonoverlapping(src, dst, 1) }
        }
        pub unsafe fn indirect(src: *const Up, dst: *mut Up) {
            let copy: unsafe fn(*const Up, *mut Up, usize) = ptr::copy_nonoverlapping;
            unsafe { copy(src, dst, 1) }
        }
        pub fn reviewed(mut v: Vec<Up>) -> Vec<Up> { v.insert(0, made()); v }
        pub fn numbers(src: &u8, dst: &mut u8) {
            unsafe { ptr::copy_nonoverlapping(src, dst, 1) }
        }
    "#,
        &[
            ("::overwrite", "BL202"),
            ("::duplicate", "BL202"),
            ("::to_const", "BL202"),
            ("::to_mut", "BL202"),
            ("::from_ptr", "BL202"),
            ("::to_nonnull", "BL202"),
            ("::from_nonnull", "BL202"),
            ("::intrinsic", "BL202"),
            ("::indirect", "BL202"),
        ],
    );
}

#[test]
fn constant_initializers_follow_the_selected_types() {
    let project = Consumer::new("constant-instances");
    project.write(
        "static-matrix/helper/src/lib.rs",
        r#"
        pub const LENGTH: usize = 32;
        pub trait Source: Sized { const NEW: Self; }
        pub struct External<T>(pub T);
        impl<T: Source> External<T> {
            pub const SIZE: usize = LENGTH;
            pub const LOST: usize = { std::mem::forget(T::NEW); 3 };
            pub const OWNED: T = T::NEW;
        }
    "#,
    );
    check_losses(
        &project,
        r#"
        use std::mem::{self, ManuallyDrop};
        use matrix_helper::{Source, External};
        impl Source for Up { const NEW: Up = made(); }
        trait Make: Sized {
            const NEW: Self;
            const HIDE: (usize, Option<Self>) = {
                let _x = ManuallyDrop::new(Self::NEW);
                (1, None)
            };
        }
        impl Make for Up { const NEW: Self = made(); }
        pub fn default_item() -> usize {
            let (n, b) = <Up as Make>::HIDE;
            if let Some(u) = b { u.abort() }
            n
        }
        pub fn generic_inline() -> usize {
            fn inner<T: Make>() -> usize { const { mem::forget(T::NEW); 1 } }
            inner::<Up>()
        }
        struct G<T>(T);
        impl<T: Make> G<T> {
            const FORGET: usize = { mem::forget(T::NEW); 1 };
            const MANUAL: usize = { let _v = ManuallyDrop::new(T::NEW); 1 };
            const MIXED: (usize, Option<T>) = { let _v = ManuallyDrop::new(T::NEW); (1, None) };
            const NESTED: usize = Self::MANUAL;
            const UNUSED_VALUE: usize = { mem::forget(T::NEW); 2 };
        }
        pub fn associated() -> usize {
            let (n, b) = G::<Up>::MIXED;
            if let Some(u) = b { u.abort() }
            n + G::<Up>::FORGET + G::<Up>::NESTED
        }
        trait Chosen { const LOST: usize; }
        impl<T: Make> Chosen for G<T> {
            const LOST: usize = { mem::forget(T::NEW); 1 };
        }
        pub fn implementation() -> usize { <G<Up> as Chosen>::LOST }
        pub fn required() { let _ = G::<Up>::UNUSED_VALUE; }
        pub fn dependency() -> usize { External::<Up>::LOST }
    "#,
        &[
            ("::HIDE", "BL103"),
            ("::generic_inline::", "BL103"),
            ("::FORGET", "BL103"),
            ("::MANUAL", "BL103"),
            ("::MIXED", "BL103"),
            ("::LOST", "BL103"),
            ("::UNUSED_VALUE", "BL103"),
            ("::dependency", "BL201"),
        ],
    );
    check_losses(
        &project,
        r#"
        use matrix_helper::{Source, External};
        impl Source for Up { const NEW: Up = made(); }
        trait Good: Sized { const OWNED: Self; const MORE: Self = Self::OWNED; }
        impl Good for Up { const OWNED: Up = made(); }
        pub fn finish() -> usize {
            fn inline<T: Good>() -> T { const { T::MORE } }
            inline::<Up>().abort();
            External::<Up>::OWNED.abort();
            matrix_helper::LENGTH + External::<Up>::SIZE
        }
    "#,
        &[],
    );
}

#[test]
fn constant_and_function_calls_follow_the_same_arguments() {
    const ITEMS: &str = r#"
        pub trait Source: Sized { const NEW: Self; }
        pub struct Ring<T, M, const N: usize>(T, M);
        impl<T, M: Source, const N: usize> Ring<T, M, N> {
            pub const LOST: usize = { std::mem::forget(M::NEW); N };
            pub const fn lost() -> usize { std::mem::forget(M::NEW); N }
        }
    "#;
    let project = Consumer::new("constant-calls");
    project.write("static-matrix/helper/src/lib.rs", ITEMS);
    // separate runs keep a concrete call from discharging the notes of a generic one
    for (params, args) in [
        ("<T>", "T, Up, 2"),
        ("<const N: usize>", "(), Up, N"),
        ("", "(), Up, 1"),
    ] {
        let calls = format!(
            r#"
            impl Source for Up {{ const NEW: Up = made(); }}
            pub fn by_const{params}() -> usize {{ Ring::<{args}>::LOST }}
            pub fn by_fn{params}() -> usize {{ Ring::<{args}>::lost() }}
        "#
        );
        for (module, declarations, findings) in [
            (
                "matrix_duties",
                ITEMS,
                [(">::LOST", "BL103"), (">::lost", "BL103")],
            ),
            (
                "matrix_helper",
                "use matrix_helper::*;",
                [("::by_const", "BL201"), ("::by_fn", "BL201")],
            ),
        ] {
            let checked = check_findings(&project, &format!("{declarations}\n{calls}"), &findings);
            let mut notes = Vec::new();
            if module == "matrix_duties" && !params.is_empty() {
                for name in ["LOST", "lost"] {
                    notes.push(serde_json::json!({
                        "function": format!("matrix_duties::Ring::<T, M, N>::{name}"),
                        "operations": ["call of core::mem::forget::<M>", "constant <M as Source>::NEW of type M"]
                    }));
                }
            }
            if params == "<T>" {
                for (caller, name) in [("by_const", "LOST"), ("by_fn", "lost")] {
                    notes.push(serde_json::json!({
                        "function": format!("matrix_duties::{caller}"),
                        "operations": [format!("call of {module}::Ring::<T, matrix_duties::Up, 2>::{name}")]
                    }));
                }
            }
            assert_eq!(
                checked.result["report"]["obligations"]["open"],
                serde_json::json!(notes),
                "{}",
                checked.stderr
            );
        }
    }
}

#[test]
fn constant_results_select_which_dependencies_to_follow() {
    const DEFAULTS: &str = r#"
        pub trait Source: Sized {
            const NEW: Self;
            const LOST: usize = { std::mem::forget(Self::NEW); 1 };
        }
        pub const fn lost<T: Source>() -> usize { std::mem::forget(T::NEW); 1 }
    "#;
    const CALLS: &str = r#"
        impl Source for Up { const NEW: Up = made(); }
        pub fn by_const() -> usize { Up::LOST }
        pub fn by_fn() -> usize { lost::<Up>() }
    "#;
    let project = Consumer::new("constant-results");
    project.write("static-matrix/helper/src/lib.rs", DEFAULTS);
    check_losses(
        &project,
        &format!("{DEFAULTS}{CALLS}"),
        &[("::LOST", "BL103"), ("::lost", "BL103")],
    );
    check_losses(
        &project,
        &format!("use matrix_helper::*;{CALLS}"),
        &[("::by_const", "BL201"), ("::by_fn", "BL201")],
    );
    project.write(
        "static-matrix/helper/src/lib.rs",
        r#"
        use bl::linear::Duty;
        pub const OWN: usize = { std::mem::forget(Duty::new()); 1 };
        pub const fn own() -> usize { std::mem::forget(Duty::new()); 1 }
        pub const READY: Duty = { std::mem::forget(Duty::new()); Duty::new() };
        #[inline]
        pub const fn ready() -> Duty { std::mem::forget(Duty::new()); Duty::new() }
        pub struct P<const N: usize, M>(M);
        impl<const N: usize, M> P<N, M> {
            pub const KEEP: &'static Duty = &Duty::new();
        }
    "#,
    );
    check_losses(
        &project,
        r#"
        pub fn by_const() -> usize { matrix_helper::OWN }
        pub fn by_fn() -> usize { matrix_helper::own() }
        pub fn end(u: Up) { u.abort() }
    "#,
        &[],
    );
    check_losses(
        &project,
        r#"
        pub fn by_const() -> Duty { matrix_helper::READY }
        pub fn by_fn() -> Duty { matrix_helper::ready() }
        pub fn borrowed<const N: usize>() -> &'static Duty { matrix_helper::P::<N, Up>::KEEP }
    "#,
        &[
            ("::by_const", "BL201"),
            ("::by_fn", "BL201"),
            ("::borrowed", "BL103"),
        ],
    );
}

#[test]
fn literal_constants_and_const_parameters_leave_no_note() {
    check_losses(
        &Consumer::new("constant-literal"),
        r#"
        pub struct Ring<T>(Vec<T>);
        impl<T> Ring<T> {
            const CAP: usize = 16;
            pub fn cap(&self) -> usize { Self::CAP }
        }
        pub struct Bits<const N: usize>;
        impl<const N: usize> Bits<N> {
            const MASK: usize = N - 1;
            const fn mask_fn() -> usize { N - 1 }
            pub fn mask(&self) -> usize { Self::MASK }
            pub fn mask2(&self) -> usize { Self::mask_fn() }
        }
        pub fn end(u: Up) { u.abort() }
    "#,
        &[],
    );
}

#[test]
fn pattern_constants_leave_no_operand_to_follow() {
    const ITEMS: &str = r#"
        pub trait Make: Sized { const NEW: Self; }
        pub struct G<T>(T);
        impl<T: Make> G<T> {
            pub const LOST: usize = { std::mem::forget(T::NEW); 1 };
        }
    "#;
    let project = Consumer::new("constant-pattern");
    project.write("static-matrix/helper/src/lib.rs", ITEMS);
    for pattern in ["G::<Up>::LOST", "0..=G::<Up>::LOST"] {
        let calls = format!(
            r#"
            impl Make for Up {{ const NEW: Up = made(); }}
            pub fn matched(n: usize) -> bool {{ matches!(n, {pattern}) }}
        "#
        );
        let local = check_findings(&project, &format!("{ITEMS}{calls}"), &[]);
        assert_eq!(
            local.result["report"]["obligations"]["open"],
            serde_json::json!([{
                "function": "matrix_duties::G::<T>::LOST",
                "operations": ["call of core::mem::forget::<T>", "constant <T as Make>::NEW of type T"]
            }])
        );
        assert!(
            local
                .stderr
                .contains("The checker found no use with such a value")
        );
        check_losses(&project, &format!("use matrix_helper::*;{calls}"), &[]);
    }
}

#[test]
fn raw_access_checks_storage_even_without_a_destructor() {
    let project = Consumer::new("raw-storage");
    check_losses(
        &project,
        r#"
        use std::{mem::{ManuallyDrop, MaybeUninit}, ptr};
        pub fn uninit_copy(dst: &mut Up, src: &Up) {
            unsafe { ptr::copy_nonoverlapping(ptr::from_ref(src).cast::<MaybeUninit<Up>>(), ptr::from_mut(dst).cast(), 1) }
        }
        pub fn overwrite(dst: &mut Up, src: Up) {
            unsafe { ptr::copy_nonoverlapping((&raw const src).cast::<MaybeUninit<Up>>(), ptr::from_mut(dst).cast(), 1) }
            src.abort()
        }
        pub fn manual_read(u: &Up) -> Up {
            unsafe { ManuallyDrop::into_inner(ptr::read(ptr::from_ref(u).cast::<ManuallyDrop<Up>>())) }
        }
        pub fn uninit_read(u: &Up) -> Up {
            unsafe { ptr::read(ptr::from_ref(u).cast::<MaybeUninit<Up>>()).assume_init() }
        }
        union Slot { empty: (), full: ManuallyDrop<Up> }
        unsafe fn union_read(p: *const Slot) -> Slot { unsafe { ptr::read(p) } }
        pub unsafe fn assign(p: *mut MaybeUninit<Up>) {
            unsafe { *p = MaybeUninit::uninit() }
        }
        pub fn write(dst: &mut Up) {
            unsafe { ptr::write(ptr::from_mut(dst).cast::<MaybeUninit<Up>>(), MaybeUninit::uninit()) }
        }
        pub unsafe fn move_owner(p: *mut Up, u: Up) { unsafe { ptr::write(p, u) } }
    "#,
        &[
            ("::uninit_copy", "BL202"),
            ("::overwrite", "BL202"),
            ("::manual_read", "BL202"),
            ("::uninit_read", "BL202"),
            ("::union_read", "BL202"),
            ("::assign", "BL202"),
            ("::write", "BL202"),
            ("::move_owner", "BL103"),
        ],
    );
    check_losses(
        &project,
        r#"
        use std::{ptr::{self, NonNull}, slice::Iter};
        pub fn non_null(p: &NonNull<Up>) -> NonNull<Up> { unsafe { ptr::read(p) } }
        pub fn iter<'a>(p: &Iter<'a, Up>) -> Iter<'a, Up> { unsafe { ptr::read(p) } }
        pub fn borrow<'a>(p: &&'a Up) -> &'a Up { unsafe { ptr::read(p) } }
        pub fn pointer(p: &*mut Up) -> *mut Up { unsafe { ptr::read(p) } }
        pub fn end(u: Up) { u.abort() }
    "#,
        &[],
    );
}

#[test]
fn raw_storage_follows_fields_and_owned_buffers() {
    check_losses(
        &Consumer::new("nested-storage"),
        r#"
        use std::{mem::{ManuallyDrop, MaybeUninit}, ptr};
        #[repr(transparent)]
        pub struct Slot(MaybeUninit<Up>);
        impl Drop for Slot { fn drop(&mut self) {} }
        pub struct Wrapper<T>(T);
        impl<T> Drop for Wrapper<T> { fn drop(&mut self) {} }
        pub struct Owner<T>(MaybeUninit<T>);
        impl<T> Drop for Owner<T> { fn drop(&mut self) {} }

        pub fn overwrite(dst: &mut Up, src: Up) {
            unsafe { ptr::copy_nonoverlapping((&raw const src).cast::<Slot>(), ptr::from_mut(dst).cast(), 1) }
            src.abort()
        }
        macro_rules! access {
            ($copy:ident, $write:ident, $ty:ty) => {
                pub unsafe fn $copy(a: *const $ty, b: *mut $ty) {
                    unsafe { ptr::copy_nonoverlapping(a, b, 1) }
                }
                pub unsafe fn $write(b: *mut $ty, a: $ty) { unsafe { ptr::write(b, a) } }
            }
        }
        access!(copy_slot, write_slot, Slot);
        access!(copy_generic, write_generic, Wrapper<MaybeUninit<Up>>);
        access!(copy_owner, write_owner, Owner<Up>);
        access!(copy_vec, write_vec, Vec<MaybeUninit<Up>>);
        access!(copy_box, write_box, Box<ManuallyDrop<Up>>);
        access!(copy_tuple, write_tuple, (MaybeUninit<Up>, String));
        access!(copy_array, write_array, [MaybeUninit<Up>; 2]);
    "#,
        &[
            ("::overwrite", "BL202"),
            ("::copy_slot", "BL202"),
            ("::write_slot", "BL202"),
            ("::copy_generic", "BL202"),
            ("::write_generic", "BL202"),
            ("::copy_owner", "BL202"),
            ("::write_owner", "BL103"),
            ("::copy_vec", "BL202"),
            ("::write_vec", "BL202"),
            ("::copy_box", "BL202"),
            ("::write_box", "BL202"),
            ("::copy_tuple", "BL202"),
            ("::write_tuple", "BL202"),
            ("::copy_array", "BL202"),
            ("::write_array", "BL202"),
        ],
    );
}

#[test]
fn pointer_arguments_do_not_imply_owned_storage() {
    check_losses(
        &Consumer::new("pointer-arguments"),
        r#"
        use std::{ptr::{self, NonNull}, marker::PhantomData};
        pub struct Token(PhantomData<Up>);
        impl Drop for Token { fn drop(&mut self) {} }
        pub unsafe fn markers(p: &Token) -> Token { unsafe { ptr::read(p) } }
        pub unsafe fn refs<'a>(p: &Vec<&'a Up>) -> Vec<&'a Up> { unsafe { ptr::read(p) } }
        pub unsafe fn pointers(p: &Vec<NonNull<Up>>) -> Vec<NonNull<Up>> { unsafe { ptr::read(p) } }
        pub fn end(u: Up) { u.abort() }
    "#,
        &[],
    );
}

#[test]
fn raw_replacement_and_related_operations_are_unknown() {
    check_losses(
        &Consumer::new("raw-replacement"),
        r#"
        use std::{cell::UnsafeCell, mem::MaybeUninit, ptr::{self, NonNull}};
        type Slot = MaybeUninit<Up>;
        pub unsafe fn unaligned(p: *mut Slot) { unsafe { ptr::write_unaligned(p, Slot::uninit()) } }
        pub unsafe fn volatile(p: *mut Slot) { unsafe { ptr::write_volatile(p, Slot::uninit()) } }
        pub unsafe fn bytes(p: *mut Slot) { unsafe { ptr::write_bytes(p, 0, 1) } }
        pub unsafe fn copy(src: *const Slot, dst: *mut Slot) { unsafe { ptr::copy(src, dst, 1) } }
        pub unsafe fn swap(a: *mut Slot, b: *mut Slot) { unsafe { ptr::swap(a, b) } }
        pub unsafe fn replace(p: *mut Slot, x: Slot) -> Slot { unsafe { ptr::replace(p, x) } }
        pub unsafe fn method(p: *mut Slot, x: Slot) -> Slot { unsafe { p.replace(x) } }
        pub unsafe fn non_null(p: NonNull<Slot>, x: Slot) -> Slot { unsafe { p.replace(x) } }
        pub unsafe fn cell(p: &UnsafeCell<Slot>, x: Slot) -> Slot { unsafe { p.replace(x) } }
        pub unsafe fn direct(p: *mut Up, x: Up) -> Up { unsafe { ptr::replace(p, x) } }
        pub unsafe fn exchange(a: *mut Up, b: *mut Up) { unsafe { ptr::swap(a, b) } }
    "#,
        &[
            ("::unaligned", "BL202"),
            ("::volatile", "BL202"),
            ("::bytes", "BL202"),
            ("::copy", "BL202"),
            ("::swap", "BL202"),
            ("::replace", "BL202"),
            ("::method", "BL202"),
            ("::non_null", "BL202"),
            ("::cell", "BL202"),
            ("::direct", "BL202"),
            ("::exchange", "BL202"),
        ],
    );
}

#[test]
fn unreviewed_unsafe_operations_on_storage_are_unknown() {
    let project = Consumer::new("unsafe-storage");
    project.write(
        "static-matrix/helper/src/lib.rs",
        r#"
        pub unsafe fn exchange<T>(a: *mut T, b: *mut T) {
            unsafe { std::ptr::swap_nonoverlapping(a, b, 1) }
        }
    "#,
    );
    let checked = check_findings(
        &project,
        r#"
        use std::{mem::MaybeUninit, ptr};
        type Slot = MaybeUninit<Up>;
        pub fn lose(u: Up) {
            let mut held = Some(u);
            let mut slot = MaybeUninit::<Option<Up>>::uninit();
            // SAFETY: the zero bit pattern represents None
            unsafe { slot.as_mut_ptr().cast::<u8>().write_bytes(0, size_of::<Option<Up>>()) }
            // SAFETY: these are two disjoint initialized options with the same layout
            unsafe { ptr::swap_nonoverlapping(ptr::from_mut(&mut held).cast(), &mut slot, 1) }
            if let Some(u) = held { u.abort() }
        }
        pub unsafe fn indirect(a: *mut Slot, b: *mut Slot) {
            let f: unsafe fn(*mut Slot, *mut Slot, usize) = ptr::swap_nonoverlapping;
            unsafe { f(a, b, 1) }
        }
        pub unsafe fn dependency(a: *mut Slot, b: *mut Slot) {
            unsafe { matrix_helper::exchange(a, b) }
        }
        pub unsafe fn other(a: &[Slot]) { unsafe { a.align_to::<u8>(); } }
        pub fn slices(a: &mut [Slot], b: &mut [Slot]) { a.swap_with_slice(b) }
        pub unsafe fn plain(a: *mut usize, b: *mut usize) {
            unsafe { ptr::swap_nonoverlapping(a, b, 1) }
        }
    "#,
        &[
            ("::lose", "BL202"),
            ("::indirect", "BL202"),
            ("::dependency", "BL202"),
            ("::other", "BL202"),
        ],
    );
    for finding in checked.result["report"]["obligations"]["findings"]
        .as_array()
        .unwrap()
    {
        let operation = if finding["function"].as_str().unwrap().ends_with("::other") {
            "core::slice::[]::align_to"
        } else {
            "core::ptr::swap_nonoverlapping"
        };
        assert_eq!(finding["operation"], operation, "{finding}");
    }
}

#[test]
fn reviewed_unsafe_operations_reach_the_expected_end() {
    use std::fmt::Write as _;

    enum Review {
        Address,
        Forward,
        Owner,
    }
    macro_rules! reviewed {
        ($($group:ident $path:literal => $($probe:literal),+;)+ @internal { $($internal:literal,)* }) => {
            &[$($( (Review::$group, $probe), )+)+]
        };
    }
    let cases = include!("../../src/driver/duties/reviewed.rs");
    let mut source = String::from(
        r#"
        use std::{cell::{RefCell, UnsafeCell}, mem::{self, ManuallyDrop, MaybeUninit},
                  pin::Pin, ptr::{self, NonNull}, rc::Rc, sync::Arc};
        type Slot = MaybeUninit<Up>;
    "#,
    );
    let mut unknown = Vec::new();
    for (index, (review, expression)) in cases.iter().enumerate() {
        let name = format!("operation_{index}_end");
        writeln!(
            source,
            r#"
            #[allow(unused)]
            pub unsafe fn {name}(
                p: *mut Slot, c: *const Slot, mut n: NonNull<Slot>, v: Slot, s: &mut [Slot],
                mut x: MaybeUninit<Slot>, xs: &mut [MaybeUninit<Slot>], m: &mut ManuallyDrop<Slot>,
                r: &RefCell<Slot>, u: &UnsafeCell<Slot>, pin: Pin<&mut Slot>, bpin: Pin<Box<Slot>>,
                bx: Box<MaybeUninit<Slot>>, bxs: Box<[MaybeUninit<Slot>]>,
                rc: Rc<MaybeUninit<Slot>>, rcs: Rc<[MaybeUninit<Slot>]>,
                arc: Arc<MaybeUninit<Slot>>, arcs: Arc<[MaybeUninit<Slot>]>
            ) {{ unsafe {{ let _ = {expression}; }} }}
        "#
        )
        .unwrap();
        if matches!(review, Review::Forward) {
            unknown.push(name);
        }
    }
    let expected = unknown
        .iter()
        .map(|name| (name.as_str(), "BL202"))
        .collect::<Vec<_>>();
    check_losses(&Consumer::new("reviewed-storage"), &source, &expected);
}

#[test]
fn replacement_through_a_reference_trusts_its_type() {
    check_losses(
        &Consumer::new("reference-replacement"),
        r#"
        use std::{cell::{Cell, RefCell}, mem::{self, MaybeUninit}, ptr};
        pub fn cell(c: &Cell<Up>, x: Up) -> Up { c.replace(x) }
        pub fn ref_cell(c: &RefCell<Up>, x: Up) -> Up { c.replace(x) }
        pub fn option(c: &mut Option<Up>, x: Up) -> Option<Up> { c.replace(x) }
        // the checker cannot tell how the caller made the reference
        pub unsafe fn assign(u: &mut Up, initialized: MaybeUninit<Up>) {
            let r = unsafe { &mut *ptr::from_mut(u).cast::<MaybeUninit<Up>>() };
            *r = initialized;
        }
        pub unsafe fn replace(u: &mut Up, initialized: MaybeUninit<Up>) {
            let r = unsafe { &mut *ptr::from_mut(u).cast::<MaybeUninit<Up>>() };
            let _ = mem::replace(r, initialized);
        }
        pub unsafe fn swap(u: &mut Up, initialized: &mut MaybeUninit<Up>) {
            let r = unsafe { &mut *ptr::from_mut(u).cast::<MaybeUninit<Up>>() };
            mem::swap(r, initialized);
        }
    "#,
        &[],
    );
}

#[test]
fn sorting_reports_the_drop_and_the_raw_access_separately() {
    check_losses(
        &Consumer::new("sort-owners"),
        r#"
        pub fn stable(v: &mut [Up]) { v.sort_by_key(|u| u.look()) }
        pub fn unstable(v: &mut [Up]) { v.sort_unstable_by_key(|u| u.look()) }
    "#,
        &[
            ("::stable", "BL103"),
            ("::stable", "BL202"),
            ("::unstable", "BL202"),
        ],
    );
}

#[test]
fn raw_writes_reach_the_outermost_union() {
    check_losses(
        &Consumer::new("raw-union"),
        r#"
        use std::{arch::asm, mem::ManuallyDrop, ptr};
        #[repr(C)]
        pub union Slot { full: ManuallyDrop<Option<Up>>, empty: usize, inner: Word, pair: Pair }
        #[derive(Clone, Copy)]
        pub union Word { bits: usize, bytes: [u8; 8] }
        #[derive(Clone, Copy)]
        pub struct Pair { bits: usize }
        pub struct Record { slot: Slot, sibling: usize }
        fn zero() -> usize { 0 }
        pub fn lose(u: Up) {
            let mut held = Some(u);
            // SAFETY: Slot has the layout of the option and zero represents None
            unsafe { (*ptr::from_mut(&mut held).cast::<Slot>()).empty = 0 };
            if let Some(u) = held { u.abort() }
        }
        pub unsafe fn nested(p: *mut Slot) { unsafe { (*p).inner.bits = 0 } }
        pub unsafe fn record(p: *mut Record) { unsafe { (*p).slot.empty = 0 } }
        pub unsafe fn array(p: *mut [Slot; 2]) { unsafe { (*p)[1].empty = 0 } }
        pub unsafe fn pair(p: *mut Slot) { unsafe { (*p).pair.bits = 0 } }
        pub unsafe fn result(p: *mut Slot) { unsafe { (*p).empty = zero() } }
        pub unsafe fn output(p: *mut Slot) {
            unsafe { asm!("xor {0}, {0}", out(reg) (*p).empty) }
        }
        pub unsafe fn both(p: *mut Slot) {
            unsafe { asm!("xor {0}, {0}", inout(reg) 0usize => (*p).empty) }
        }
        pub unsafe fn plain(p: *mut Word) { unsafe { (*p).bits = 0 } }
        pub unsafe fn adjacent(p: *mut Record) { unsafe { (*p).sibling = 0 } }
        pub fn borrowed(p: &mut Slot, record: &mut Record, array: &mut [Slot; 2]) {
            p.empty = 0;
            record.slot.empty = 0;
            array[1].empty = 0;
            unsafe {
                p.inner.bits = 0;
                p.pair.bits = 0;
                p.empty = zero();
                asm!("xor {0}, {0}", out(reg) p.empty);
                asm!("xor {0}, {0}", inout(reg) 0usize => p.empty);
            }
        }
        "#,
        &[
            ("::lose", "BL202"),
            ("::nested", "BL202"),
            ("::record", "BL202"),
            ("::array", "BL202"),
            ("::pair", "BL202"),
            ("::result", "BL202"),
            ("::output", "BL202"),
            ("::both", "BL202"),
        ],
    );
}

#[test]
fn a_constant_lends_a_trait_object_without_dropping_its_owner() {
    let project = Consumer::new("constant-object");
    project.write(
        "static-matrix/duties/src/lib.rs",
        "pub const OBJECT: &'static dyn std::any::Any = &bl::linear::Duty::new();",
    );
    let checked = project.check(DUTIES, Profile::Dev);
    assert_eq!(checked.status, Some(1), "{}", checked.stderr);
    let findings = checked.result["report"]["obligations"]["findings"]
        .as_array()
        .unwrap();
    assert_eq!(findings.len(), 1, "{}", checked.stderr);
    assert_eq!(findings[0]["function"], "matrix_duties::OBJECT");
    assert_eq!(fate(&findings[0]), Fate::Escaped);
}

#[test]
fn a_constant_raw_trait_pointer_exposes_its_owner() {
    let project = Consumer::new("constant-raw-object");
    project.write(
        "static-matrix/duties/src/lib.rs",
        "pub const OBJECT: *const dyn std::any::Any = &bl::linear::Duty::new() as *const bl::linear::Duty;",
    );
    for profile in [Profile::Dev, Profile::Release] {
        let checked = project.check(DUTIES, profile);
        assert_eq!(checked.status, Some(1), "{}", checked.stderr);
        let findings = checked.result["report"]["obligations"]["findings"]
            .as_array()
            .unwrap();
        assert!(
            findings.iter().any(|loss| {
                loss["function"] == "matrix_duties::OBJECT" && fate(loss) == Fate::Escaped
            }),
            "{}",
            checked.stderr
        );
    }
}

#[test]
fn constants_check_function_pointers_in_both_branches() {
    const ITEMS: &str = r#"
        pub trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Self = made(); }
        fn lost<T: Make>() { std::mem::forget(T::NEW) }
        fn keep() {}
        pub struct Ops<T>(T);
    "#;
    let project = Consumer::new("constant-select");
    // even without a use, the pointer leaves the crate
    check_losses(
        &project,
        &format!(
            "{ITEMS} pub const F: fn() = if size_of::<Up>() > 0 {{ lost::<Up> }} else {{ keep }};"
        ),
        &[("lost::<matrix_duties::Up>", "BL103")],
    );
    for (ty, body) in [
        ("fn()", "PICK"),
        ("*const ()", "{ let f: fn() = PICK; f as *const () }"),
        ("[fn(); 2]", "[keep, PICK]"),
        ("fn()", "Self::INNER"),
        ("fn()", "const { PICK }"),
    ] {
        let item = if body.starts_with("const ") {
            format!("pub fn get<T: Make>() -> {ty} {{ {body} }}")
        } else {
            let inner = if body == "Self::INNER" {
                "const INNER: fn() = PICK;"
            } else {
                ""
            };
            format!(
                "impl<T: Make> Ops<T> {{ {inner} pub const CODE: {ty} = {body}; }}
                pub fn get<T: Make>() -> {ty} {{ Ops::<T>::CODE }}"
            )
        };
        let selection = "if size_of::<T>() == size_of::<Up>() { lost::<T> } else { keep }";
        let source = format!("{ITEMS} {}", item.replace("PICK", selection));
        let used = format!("{source} pub fn chosen() -> {ty} {{ get::<Up>() }}");
        check_findings(&project, &used, &[("lost::<matrix_duties::Up>", "BL103")]);
        check_findings(
            &project,
            &used.replace(" == ", " != "),
            &[("lost::<matrix_duties::Up>", "BL103")],
        );
        let checked = check_findings(&project, &source, &[]);
        let open = checked.result["report"]["obligations"]["open"]
            .as_array()
            .unwrap();
        assert!(
            open.iter()
                .any(|item| item["function"] == "matrix_duties::get"
                    && item["operations"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|op| op == "call of matrix_duties::lost::<T>")),
            "{body}: {open:?}"
        );
    }
}

#[test]
fn collecting_into_a_vector_keeps_the_selected_review() {
    check_losses(
        &Consumer::new("collect-owners"),
        r#"
        type Pair = (usize, usize);
        fn open<T>(_: T) -> Up { made() }
        pub fn bytes(v: Vec<u8>) -> Vec<Up> { v.into_iter().map(|_| made()).collect() }
        pub fn ids(v: Vec<u32>) -> Vec<Up> { v.into_iter().map(open).collect() }
        pub fn strings(v: Vec<String>) -> Vec<Up> { v.into_iter().map(|_| made()).collect() }
        pub fn pairs(v: Vec<Pair>) -> Vec<Up> { v.into_iter().map(open).collect() }
        pub fn closure(v: Vec<Pair>) -> Vec<Up> { v.into_iter().map(|_| made()).collect() }
        pub fn fold(v: Vec<Pair>) -> Vec<Up> { v.into_iter().filter_map(|_| Some(made())).collect() }
        pub fn owners(v: Vec<Up>) -> Vec<(u8, Up)> { v.into_iter().map(|u| (1, u)).collect() }
    "#,
        &[],
    );
}

#[test]
fn collecting_into_a_vector_checks_the_callers_code() {
    let project = Consumer::new("collect-callbacks");
    project.write(
        "static-matrix/helper/src/lib.rs",
        r#"
        pub fn leaking<T>(v: Vec<(usize, usize)>, new: fn() -> T) -> Vec<T> {
            v.into_iter().map(|_| { std::mem::forget(new()); new() }).collect()
        }
    "#,
    );
    check_findings(
        &project,
        r#"
        type Pair = (usize, usize);
        pub fn discard(v: Vec<Pair>) -> Vec<Up> {
            v.into_iter().map(|_| { std::mem::forget(made()); made() }).collect()
        }
        pub unsafe fn overwrite(v: Vec<Pair>, p: *mut Up) -> Vec<Up> {
            v.into_iter().map(|_| { unsafe { p.write(made()) }; made() }).collect()
        }
        pub fn through_helper(v: Vec<Pair>) -> Vec<Up> { matrix_helper::leaking(v, made) }
        pub struct Adapter<I>(I);
        impl<I: Iterator<Item=Pair>> Iterator for Adapter<I> {
            type Item = Up;
            fn next(&mut self) -> Option<Up> { std::mem::forget(made()); self.0.next().map(|_| made()) }
        }
        pub fn custom(v: Vec<Pair>) -> Vec<Up> { Adapter(v.into_iter()).collect() }
        pub fn into_raw(v: Vec<Box<Up>>) -> Vec<*mut Up> { v.into_iter().map(Box::into_raw).collect() }
    "#,
        &[
            ("::discard::", "BL103"),
            ("::overwrite::", "BL201"),
            ("::through_helper", "BL201"),
            ("Iterator>::next", "BL103"),
            ("::into_raw", "BL103"),
            ("::into_raw", "BL201"),
        ],
    );
}

#[test]
fn generic_raw_writes_wait_for_the_storage_type() {
    let checked = check_findings(
        &Consumer::new("open-raw-writes"),
        r#"
        use std::mem::{ManuallyDrop, MaybeUninit};
        pub union Slot<T> { full: ManuallyDrop<T>, empty: usize }
        pub unsafe fn union<T>(p: *mut Slot<T>) { unsafe { (*p).empty = 0 } }
        pub unsafe fn direct<T>(p: *mut MaybeUninit<T>, v: MaybeUninit<T>) { unsafe { *p = v } }
        pub unsafe fn call<T>(p: *mut MaybeUninit<T>, v: MaybeUninit<T>) { unsafe { p.write(v) } }
        pub unsafe fn plain<T>(p: *mut usize, _: &T) { unsafe { *p = 0 } }
        pub fn end(u: Up) { u.abort() }
    "#,
        &[],
    );
    let open = checked.result["report"]["obligations"]["open"]
        .as_array()
        .unwrap();
    assert_eq!(open.len(), 3, "{open:?}");
    for (name, operation) in [
        (
            "union",
            "write through a raw pointer to matrix_duties::Slot<T>",
        ),
        (
            "direct",
            "write through a raw pointer to core::mem::maybe_uninit::MaybeUninit<T>",
        ),
        ("call", "call of core::ptr::mut_ptr"),
    ] {
        assert!(
            open.iter()
                .any(|item| item["function"] == format!("matrix_duties::{name}")
                    && item["operations"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|op| op.as_str().unwrap().starts_with(operation))),
            "{name}: {open:?}"
        );
    }
}

#[test]
fn assembly_symbols_select_concrete_functions() {
    check_findings(
        &Consumer::new("assembly-symbols"),
        r#"
        use std::{arch::asm, mem};
        pub trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Up = made(); }
        impl Make for u8 { const NEW: u8 = 0; }
        extern "C" fn lost<T: Make>() { mem::forget(T::NEW) }
        pub fn bad_sym() { unsafe { asm!("call {}", sym lost::<Up>, clobber_abi("C")) } }
        pub fn plain() { unsafe { asm!("call {}", sym lost::<u8>, clobber_abi("C")) } }
    "#,
        &[("lost::<matrix_duties::Up>", "BL103")],
    );
}

#[test]
fn concrete_contracts_check_calls_and_generic_contracts_also_check_returned_code() {
    let project = Consumer::new("promoted-clock");
    project.write(
        "static-matrix/duties/src/lib.rs",
        r#"
        use bl::contract;
        fn now() { let _ = std::time::Instant::now(); }
        pub trait Act { fn act(&self); }
        struct Host;
        impl Act for Host { fn act(&self) { now() } }
        #[contract(effects())]
        pub fn table() -> &'static [fn(); 1] { &[now as fn()] }
        #[contract(effects())]
        pub fn table_of<T>(_: &T) -> &'static [fn(); 1] { &[now as fn()] }
        #[contract(effects())]
        pub fn by_number<const N: usize>() -> fn() { now as fn() }
        #[contract(effects())]
        pub fn by_lifetime<'a>(_: &'a u8) -> fn() { now as fn() }
        #[contract(effects())]
        pub fn object() -> &'static &'static dyn Act { &(&Host as &dyn Act) }
        #[contract(effects())]
        pub fn object_of<T>(_: &T) -> &'static &'static dyn Act { &(&Host as &dyn Act) }
        #[contract(effects())]
        pub fn call_table() { table()[0]() }
        #[contract(effects())]
        pub fn call_object() { object().act() }
        #[contract(effects())]
        pub fn local_table() { (&[now as fn()])[0]() }
        #[contract(effects())]
        pub fn local_object() { (&(&Host as &dyn Act)).act() }
        pub fn end(duty: bl::linear::Duty) { duty.fulfil() }
    "#,
    );
    let names = [
        "table",
        "table_of<T>",
        "by_number<const N>",
        "by_lifetime",
        "object",
        "object_of<T>",
        "call_table",
        "call_object",
        "local_table",
        "local_object",
    ];
    let roots = names.map(|name| {
        serde_json::json!({"path": format!("crate::{name}"), "effects": [], "allocation": {"kind": "unlimited"}, "clauses": []})
    });
    project.edit(
        DUTIES.expect,
        "\"roots\": []",
        &format!("\"roots\": {}", serde_json::json!(roots)),
    );
    let checked = project.check(DUTIES, Profile::Dev);
    assert_eq!(checked.status, Some(1), "{}", checked.stderr);
    let results = checked.result["report"]["roots"].as_array().unwrap();
    assert_eq!(results.len(), roots.len(), "{}", checked.stderr);
    for result in results {
        let findings = result["findings"].as_array().unwrap();
        let uses_clock = findings.iter().any(|finding| {
            finding["code"] == "BL101" && finding["violation"]["service"] == "clock"
        });
        match result["path"].as_str().unwrap() {
            "crate::table" | "crate::object" | "crate::by_lifetime" => {
                assert_eq!(result["verdict"], "pass", "{}", checked.stderr)
            }
            "crate::table_of<T>" | "crate::object_of<T>" | "crate::by_number<const N>" => {
                assert!(uses_clock, "{}", checked.stderr)
            }
            "crate::call_table"
            | "crate::call_object"
            | "crate::local_table"
            | "crate::local_object" => {
                assert!(
                    uses_clock || findings.iter().any(|finding| finding["code"] == "BL201"),
                    "{}",
                    checked.stderr
                );
            }
            path => panic!("unexpected contract {path}"),
        }
    }
}

#[test]
fn promoted_callbacks_include_both_choices() {
    const SOURCE: &str = r#"
        pub trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Self = made(); }
        impl Make for u8 { const NEW: Self = 1; }
        macro_rules! lose {
            ($($name:ident)*) => { $(pub fn $name<T: Make>() { std::mem::forget(T::NEW) })* }
        }
        lose!(returned iterated stored one method open_fn used chosen skipped);
        pub fn table() -> &'static [fn(); 1] { &[returned::<Up> as fn()] }
        pub fn run() { for f in &[iterated::<Up> as fn()] { f() } }
        pub static TABLE: &[fn()] = &[stored::<Up>];
        pub fn pointer() -> &'static fn() { &(one::<Up> as fn()) }
        pub trait Act { fn act(&self); }
        pub struct Actor<T>(std::marker::PhantomData<T>);
        impl<T: Make> Act for Actor<T> { fn act(&self) { method::<T>() } }
        pub fn object() -> &'static &'static dyn Act {
            &(&Actor::<Up>(std::marker::PhantomData) as &dyn Act)
        }
        pub fn open<T: Make>() -> &'static [fn(); 1] { &[open_fn::<T> as fn()] }
        pub fn generic<T: Make>() -> &'static [fn(); 1] { &[used::<T> as fn()] }
        pub fn concrete() -> &'static [fn(); 1] { generic::<Up>() }
        const fn pick<T>(a: fn(), b: fn()) -> fn() {
            if size_of::<T>() == size_of::<Up>() { a } else { b }
        }
        pub const SELECTED: &fn() = &pick::<Up>(chosen::<Up>, skipped::<Up>);
    "#;
    let project = Consumer::new("promoted-callbacks");
    let checked = check_findings(
        &project,
        SOURCE,
        &[
            ("::returned::<", "BL103"),
            ("::iterated::<", "BL103"),
            ("::stored::<", "BL103"),
            ("::one::<", "BL103"),
            ("::method::<", "BL103"),
            ("::used::<", "BL103"),
            ("::chosen::<", "BL103"),
            ("::skipped::<", "BL103"),
        ],
    );
    let open = checked.result["report"]["obligations"]["open"]
        .as_array()
        .unwrap();
    assert!(
        open.iter()
            .any(|entry| entry["function"] == "matrix_duties::open"
                && entry["operations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|op| op == "call of matrix_duties::open_fn::<T>")),
        "{open:?}"
    );
    check_findings(&project, &SOURCE.replace("::<Up>", "::<u8>"), &[]);
}

#[test]
fn promoted_table_names_its_function_once() {
    let project = Consumer::new("promoted-drop");
    let checked = check_findings(
        &project,
        r#"
        trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Self = made(); }
        fn lost<T: Make>() { drop(T::NEW) }
        fn table() -> &'static [fn(); 1] { &[lost::<Up> as fn()] }
        pub fn run() { for f in table() { f() } }
    "#,
        &[("::lost::<matrix_duties::Up>", "BL103")],
    );
    let loss = &checked.result["report"]["obligations"]["findings"][0];
    assert_eq!(fate(loss), Fate::Dropped);
    assert_eq!(loss["callers"], serde_json::json!(["matrix_duties::table"]));
    check_losses(
        &project,
        r#"
        pub const EMPTY: &Option<Up> = &None;
        pub fn empty() -> &'static Option<Up> { &None }
        fn finish() { made().abort() }
        pub fn table() -> &'static [fn(); 1] { &[finish as fn()] }
    "#,
        &[],
    );
}

#[test]
fn promoted_initializers_check_calls_even_when_the_result_is_a_number() {
    let project = Consumer::new("promoted-calls");
    project.write(
        "static-matrix/helper/src/lib.rs",
        r#"
        pub trait Make: Sized { const NEW: Self; }
        pub const fn lost<T: Make>() -> usize { std::mem::forget(T::NEW); 1 }
        impl Make for u8 { const NEW: Self = 1; }
    "#,
    );
    const SOURCE: &str = r#"
        use matrix_helper::Make;
        impl Make for Up { const NEW: Self = made(); }
        macro_rules! lose {
            ($($name:ident)*) => { $(pub const fn $name<T: Make>() -> usize { std::mem::forget(T::NEW); 1 })* }
        }
        lose!(borrow let_ref keep_ref in_static assoc inline);
        const fn id(x: &usize) -> usize { *x }
        pub const REF: usize = id(&borrow::<Up>());
        pub const LET: usize = { let r = &let_ref::<Up>(); *r };
        pub const KEEP: &'static usize = &keep_ref::<Up>();
        pub static STATIC: usize = id(&in_static::<Up>());
        impl Up { pub const ASSOC: usize = id(&assoc::<Up>()); }
        pub fn local() -> usize { const { id(&inline::<Up>()) } }
        pub const DEP: usize = id(&matrix_helper::lost::<Up>());
    "#;
    check_losses(
        &project,
        SOURCE,
        &[
            ("::borrow::<", "BL103"),
            ("::let_ref::<", "BL103"),
            ("::keep_ref::<", "BL103"),
            ("::in_static::<", "BL103"),
            ("::assoc::<", "BL103"),
            ("::inline::<", "BL103"),
            ("::DEP", "BL201"),
        ],
    );
    check_findings(&project, &SOURCE.replace("::<Up>", "::<u8>"), &[]);
}

#[test]
fn compile_time_calls_count_in_types_and_nested_items() {
    check_losses(
        &Consumer::new("constant-positions"),
        r#"
        pub trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Self = made(); }
        macro_rules! lose {
            ($($name:ident)*) => { $(pub const fn $name<T: Make>() -> usize { std::mem::forget(T::NEW); 1 })* }
        }
        lose!(length argument discriminant unnamed thread nested_static);
        pub type Array = [u8; length::<Up>()];
        pub struct N<const K: usize>;
        pub type Size = N<{ argument::<Up>() }>;
        #[repr(usize)] pub enum Tag { Value = discriminant::<Up>() }
        const _: usize = unnamed::<Up>();
        thread_local! { static DATA: usize = const { thread::<Up>() }; }
        pub fn read() -> usize { static S: usize = nested_static::<Up>(); S }
    "#,
        &[
            ("::length::<", "BL103"),
            ("::argument::<", "BL103"),
            ("::discriminant::<", "BL103"),
            ("::unnamed::<", "BL103"),
            ("::thread::<", "BL103"),
            ("::nested_static::<", "BL103"),
        ],
    );
}

fn accepts_initializer(name: &str, source: &str) {
    let project = Consumer::new(name);
    check_findings(&project, source, &[]);
    let output = build_library(&project.fixtures(), DUTIES.package, Profile::Dev);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_open_plain_constant_needs_no_evaluation() {
    accepts_initializer(
        "constant-plain",
        r#"
        pub struct G<T>(T);
        impl<T> G<T> {
            pub const FAIL: () = panic!("no layout");
            pub fn check() { Self::FAIL }
        }
        pub fn end(u: Up) { u.abort() }
    "#,
    );
}

#[test]
fn a_discarded_function_pointer_counts_in_a_plain_constant() {
    let project = Consumer::new("discarded-pointer");
    check_losses(
        &project,
        r#"
        pub trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Self = made(); }
        fn lost<T: Make>() { std::mem::forget(T::NEW) }
        impl Up {
            pub const COUNT: (&'static [u32], bool) = {
                let _: fn() = lost::<Up>;
                (&[1], true)
            };
        }
    "#,
        &[("::lost::<matrix_duties::Up>", "BL103")],
    );
    let output = build_library(&project.fixtures(), DUTIES.package, Profile::Dev);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const PANICS: &str = r#"
    const ID: u32 = panic!("id");
    const NAME: &'static str = panic!("name");
    const UNIT: () = panic!("unit");
    const RUN: fn() = panic!("run");
    const ACT: &'static dyn Act = panic!("act");
    const SIZE: usize = match 1usize.checked_sub(2) {
        Some(n) => n,
        None => panic!("no room"),
    };
"#;

#[test]
fn open_trait_defaults_need_no_evaluation() {
    accepts_initializer(
        "constant-defaults",
        &format!(
            "pub trait Act {{}} pub trait Backend {{ {PANICS} fn id(&self) -> u32 {{ Self::ID }} }}"
        ),
    );
}

#[test]
fn unused_impl_constants_need_no_evaluation() {
    let items = PANICS.replace("const ", "pub const ");
    accepts_initializer(
        "constant-unused",
        &format!("pub trait Act {{}} impl Up {{ {items} }}"),
    );
}

#[test]
fn required_constants_still_fail_the_build() {
    for source in [
        r#"pub const BAD: usize = panic!("required");"#,
        r#"pub struct Host;
        impl Host { const BAD: fn() = panic!("required"); }
        pub fn run() -> fn() { Host::BAD }"#,
        r#"pub struct Host;
        impl Host {
            pub const BAD: fn() = panic!("required");
            pub const ALIAS: fn() = Self::BAD;
        }"#,
    ] {
        let project = Consumer::new("constant-required");
        project.write("static-matrix/duties/src/lib.rs", source);
        let build = build_library(&project.fixtures(), DUTIES.package, Profile::Dev);
        assert!(!build.status.success());
        let refused = project.refuse(DUTIES, Profile::Dev);
        assert_eq!(refused.status, Some(2), "{}", refused.stderr);
        for stderr in [String::from_utf8(build.stderr).unwrap(), refused.stderr] {
            assert!(
                stderr.contains("E0080") && stderr.contains("required"),
                "{stderr}"
            );
        }
    }
}

#[test]
fn unused_constants_expose_tables_erased_pointers_and_calls() {
    check_losses(
        &Consumer::new("constant-exposed"),
        r#"
        pub trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Self = made(); }
        fn table<T: Make>() { std::mem::forget(T::NEW) }
        fn erased<T: Make>() { std::mem::forget(T::NEW) }
        impl Up {
            pub const TABLE: [fn(); 1] = [table::<Up>];
            pub const ADDRESS: *const () = erased::<Up> as fn() as *const ();
            pub const COUNT: usize = { std::mem::forget(made()); 1 };
        }
    "#,
        &[
            ("::table::<", "BL103"),
            ("::erased::<", "BL103"),
            ("::COUNT", "BL103"),
        ],
    );
}

#[test]
fn associated_constants_check_both_function_pointers_with_or_without_a_use() {
    const SOURCE: &str = r#"
        pub trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Self = made(); }
        fn chosen<T: Make>() { std::mem::forget(T::NEW) }
        fn other<T: Make>() { std::mem::forget(T::NEW) }
        const fn pick(first: fn(), _: fn()) -> fn() { first }
        impl Up { pub const RUN: fn() = pick(chosen::<Up>, other::<Up>); }
    "#;
    let project = Consumer::new("constant-pick");
    check_losses(
        &project,
        SOURCE,
        &[("::chosen::<", "BL103"), ("::other::<", "BL103")],
    );
    check_losses(
        &project,
        &format!("{SOURCE} pub fn selected() -> fn() {{ Up::RUN }}"),
        &[("::chosen::<", "BL103"), ("::other::<", "BL103")],
    );
}

#[test]
fn raw_writes_continue_through_boxes() {
    check_losses(
        &Consumer::new("raw-boxes"),
        r#"
        use std::{mem::{ManuallyDrop, MaybeUninit}, ptr};
        #[repr(C)]
        pub union Slot<T> { full: ManuallyDrop<Option<T>>, empty: usize }
        pub struct Field<T> { held: Box<T> }
        pub fn lose(u: Up) {
            let mut held = Box::new(Some(u));
            // SAFETY: Slot has the layout of the option and zero represents None
            unsafe { (**ptr::from_mut(&mut held).cast::<Box<Slot<Up>>>()).empty = 0 };
            if let Some(u) = *held { u.abort() }
        }
        pub unsafe fn single(p: *mut Box<Slot<Up>>) { unsafe { (**p).empty = 0 } }
        pub unsafe fn buffer(p: *mut Box<MaybeUninit<Up>>) {
            unsafe { **p = MaybeUninit::uninit() }
        }
        pub unsafe fn field(p: *mut Field<Slot<Up>>) { unsafe { (*p).held.empty = 0 } }
        pub unsafe fn double(p: *mut Box<Box<Slot<Up>>>) { unsafe { (***p).empty = 0 } }
        pub unsafe fn plain(p: *mut Box<Slot<u8>>, q: *mut Box<MaybeUninit<u8>>,
            r: *mut Field<Slot<u8>>, s: *mut Box<Box<Slot<u8>>>) {
            unsafe {
                (**p).empty = 0;
                **q = MaybeUninit::uninit();
                (*r).held.empty = 0;
                (***s).empty = 0;
            }
        }
        type Storage = Option<MaybeUninit<Up>>;
        pub fn normal(mut held: Box<Storage>, mut field: Field<Storage>, borrowed: &mut Box<Storage>) {
            *held = None;
            *field.held = None;
            **borrowed = None;
        }
    "#,
        &[
            ("::lose", "BL202"),
            ("::single", "BL202"),
            ("::buffer", "BL202"),
            ("::field", "BL202"),
            ("::double", "BL202"),
        ],
    );
}

#[test]
fn generic_transmutes_wait_for_the_source_type() {
    let checked = check_findings(
        &Consumer::new("generic-transmutes"),
        r#"
        use std::{mem::{ManuallyDrop, MaybeUninit}, pin::Pin};
        pub fn cast<T>(value: Box<T>) -> *mut T { unsafe { std::mem::transmute(value) } }
        pub unsafe fn duplicate<T, U>(value: &T) -> U { unsafe { std::mem::transmute_copy(value) } }
        pub unsafe fn read<T>(v: &MaybeUninit<T>) -> T { unsafe { v.assume_init_read() } }
        pub unsafe fn take<T>(v: &mut ManuallyDrop<T>) -> T { unsafe { ManuallyDrop::take(v) } }
        pub unsafe fn destroy<T>(v: &mut ManuallyDrop<T>) { unsafe { ManuallyDrop::drop(v) } }
        pub unsafe fn single<T>(v: &mut MaybeUninit<T>) { unsafe { v.assume_init_drop() } }
        pub unsafe fn slice<T>(v: &mut [MaybeUninit<T>]) { unsafe { v.assume_init_drop() } }
        pub unsafe fn look<T>(v: &MaybeUninit<T>) -> &T { unsafe { v.assume_init_ref() } }
        pub unsafe fn borrow<T>(v: &mut MaybeUninit<T>) -> &mut T { unsafe { v.assume_init_mut() } }
        pub unsafe fn project<T, F: FnOnce(&T) -> &T>(v: Pin<&T>, f: F) -> Pin<&T> { unsafe { v.map_unchecked(f) } }
        pub unsafe fn next<T>(v: *const T) -> *const T { unsafe { v.add(1) } }
        pub fn size<T>(value: &T) -> usize { std::mem::size_of_val::<T>(value) }
        pub fn end(u: Up) { u.abort() }
    "#,
        &[],
    );
    assert_eq!(
        checked.result["report"]["obligations"]["open"],
        serde_json::json!([
            {"function": "matrix_duties::cast", "operations": ["transmute of alloc::boxed::Box<T>"]},
            {"function": "matrix_duties::destroy", "operations": ["call of core::mem::manually_drop::ManuallyDrop::<T>::drop"]},
            {"function": "matrix_duties::duplicate", "operations": ["call of core::mem::transmute_copy::<T, U>"]},
            {"function": "matrix_duties::project", "operations": ["call of core::pin::Pin::<&T>::map_unchecked::<T, F>"]},
            {"function": "matrix_duties::read", "operations": ["call of core::mem::maybe_uninit::MaybeUninit::<T>::assume_init_read"]},
            {"function": "matrix_duties::single", "operations": ["call of core::mem::maybe_uninit::MaybeUninit::<T>::assume_init_drop"]},
            {"function": "matrix_duties::slice", "operations": ["call of <[core::mem::maybe_uninit::MaybeUninit<T>]>::assume_init_drop"]},
            {"function": "matrix_duties::take", "operations": ["call of core::mem::manually_drop::ManuallyDrop::<T>::take"]}
        ]),
        "{}",
        checked.stderr
    );
}

#[test]
fn unused_tables_share_their_initializers() {
    const ITEMS: &str = r#"
        fn end(u: Up) { u.abort() }
        pub struct Table { pub run: fn(Up), pub name: &'static str }
        pub const BASE: Table = Table { run: end, name: "base" };
        pub const FREE: fn(Up) = end;
        pub static LIVE: fn(Up) = end;
        impl Table {
            pub const DEFAULT: Table = BASE;
            pub const OTHER: Table = Table { name: "other", ..BASE };
            pub const NAMED: Table = Table { name: "named", ..Self::DEFAULT };
            pub const LIST: &'static [Table] = &[BASE, Self::DEFAULT];
            pub const POINTER: fn(Up) = FREE;
            pub const PLACE: &'static fn(Up) = &LIVE;
            pub const PICK: Option<fn(Up)> = Some(Self::POINTER);
        }
        pub trait Act {
            const RUN: fn(Up) = end;
            const ALL: &'static [fn(Up)] = &[Self::RUN, FREE];
            fn act(&self, u: Up) { (Self::RUN)(u) }
        }
        pub struct Host;
        impl Act for Host { const RUN: fn(Up) = FREE; }
    "#;
    let project = Consumer::new("unused-tables");
    let fine = check_findings(&project, ITEMS, &[]);
    let losing = ITEMS
        .replace("run: end,", "run: base::<Up>,")
        .replace("FREE: fn(Up) = end", "FREE: fn(Up) = free::<Up>")
        .replace("POINTER: fn(Up) = FREE", "POINTER: fn(Up) = pointer::<Up>");
    let losses = check_findings(
        &project,
        &format!(
            "{losing}
            fn base<T>(_: T) {{}}
            fn free<T>(_: T) {{}}
            fn pointer<T>(_: T) {{}}"
        ),
        &[
            ("::base::<", "BL103"),
            ("::free::<", "BL103"),
            ("::pointer::<", "BL103"),
        ],
    );
    for checked in [fine, losses] {
        let open = &checked.result["report"]["obligations"]["open"];
        assert_eq!(open.as_array().unwrap().len(), 2, "{open:?}");
        for name in ["ALL", "act"] {
            assert!(
                open.as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["function"] == format!("matrix_duties::Act::{name}")),
                "{open:?}"
            );
        }
    }
}

#[test]
fn a_dependency_checks_its_own_constant_without_type_arguments() {
    let project = Consumer::new("dependency-constant");
    project.write(
        "static-matrix/helper/src/lib.rs",
        r#"
        pub trait Make: Sized { const NEW: Self; }
        pub fn lost<T: Make>() { std::mem::forget(T::NEW) }
        pub struct Own(bl::linear::Duty);
        impl Make for Own { const NEW: Self = Own(bl::linear::Duty::new()); }
        pub const OWN_RUN: fn() = lost::<Own>;
        "#,
    );
    check_losses(&project, "pub const F: fn() = matrix_helper::OWN_RUN;", &[]);
    let checked = check_findings(
        &project,
        "pub const F: fn() = matrix_helper::lost::<matrix_helper::Own>;",
        &[("matrix_duties::F", "BL201")],
    );
    assert_eq!(
        checked.result["report"]["obligations"]["findings"][0]["steps"],
        serde_json::json!(["matrix_helper::lost::<matrix_helper::Own>"])
    );
}

#[test]
fn unused_tables_follow_the_dependency_instance() {
    let project = Consumer::new("unused-dependency");
    project.write(
        "static-matrix/helper/src/lib.rs",
        r#"
        pub struct External<T>(T);
        fn lost<T>(_: T) {}
        impl<T> External<T> {
            pub const TABLE: [fn(T); 1] = [lost::<T>];
        }
        "#,
    );
    let checked = check_findings(
        &project,
        r#"
        impl Up {
            pub const TABLE: [fn(Up); 1] = matrix_helper::External::<Up>::TABLE;
            pub const PLAIN: [fn(u8); 1] = matrix_helper::External::<u8>::TABLE;
        }
        "#,
        &[("::TABLE", "BL103")],
    );
    let obligations = &checked.result["report"]["obligations"];
    assert_eq!(obligations["open"], serde_json::json!([]));
    assert_eq!(
        obligations["findings"][0]["steps"],
        serde_json::json!([
            "matrix_helper::External::<matrix_duties::Up>::TABLE",
            "matrix_helper::lost::<matrix_duties::Up>",
            "drop of matrix_duties::Up"
        ])
    );
}

#[test]
fn an_opaque_reference_can_carry_a_function_address() {
    let project = Consumer::new("opaque-reference");
    check_losses(
        &project,
        r#"
        pub trait Make: Sized { const NEW: Self; }
        impl Make for Up { const NEW: Self = made(); }
        fn lost<T: Make>() { std::mem::forget(T::NEW) }
        #[repr(C)]
        pub struct Opaque { private: [u8; 0] }
        pub struct Callback(&'static Opaque);
        impl Callback {
            pub const LOSE: Self = Self(unsafe { &*(lost::<Up> as fn() as *const Opaque) });
            pub fn run(&self) {
                let f: fn() = unsafe { std::mem::transmute(self.0) };
                f()
            }
        }
        pub fn run() { Callback::LOSE.run() }
        "#,
        &[("::lost::<matrix_duties::Up>", "BL103")],
    );
    let output = build_library(&project.fixtures(), DUTIES.package, Profile::Dev);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn unused_trait_constants_can_name_a_dependency_callback() {
    let project = Consumer::new("dependency-callback");
    project.write(
        "static-matrix/helper/src/lib.rs",
        r#"
        pub trait Act { const RUN: fn(); }
        pub struct Host;
        fn quiet() {}
        impl Act for Host { const RUN: fn() = quiet; }
    "#,
    );
    check_losses(
        &project,
        r#"
        pub struct Holder;
        impl Holder { pub const RUN: fn() = <matrix_helper::Host as matrix_helper::Act>::RUN; }
        pub fn end(u: Up) { u.abort() }
    "#,
        &[],
    );
    let output = build_library(&project.fixtures(), DUTIES.package, Profile::Dev);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const UNSUPPORTED_HOST: &str = r#"
    pub trait Tr { const TABLE: [fn(); 1]; }
    pub struct Host;
    impl Tr for Host { const TABLE: [fn(); 1] = panic!("unsupported host"); }
    pub fn end(u: Up) { u.abort() }
"#;

#[test]
fn an_unused_callback_does_not_evaluate_its_promotion() {
    accepts_initializer(
        "unused-callback",
        &format!(
            "{UNSUPPORTED_HOST}
            fn get<T: Tr>() -> &'static [fn(); 1] {{ &T::TABLE }}
            impl Host {{ pub const GET: fn() -> &'static [fn(); 1] = get::<Host>; }}"
        ),
    );
}

#[test]
fn an_uncalled_function_does_not_evaluate_the_trait_constant() {
    accepts_initializer(
        "uncalled-constant",
        &format!(
            "{UNSUPPORTED_HOST}
            fn get<T: Tr>() -> [fn(); 1] {{ T::TABLE }}
            fn never() -> [fn(); 1] {{ get::<Host>() }}"
        ),
    );
}
