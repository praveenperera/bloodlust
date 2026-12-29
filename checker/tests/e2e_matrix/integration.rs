//! Sequences of builds, runs and checks around the consumers

use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    process::{Command, Output},
};

use serde_json::json;

use crate::{
    Control,
    controls::{
        Area, DEMO_WITH_CLOCK, DEPENDENCY_MIX, RENDERER, RENDERER_WITH_CLOCK, UNGUARDED, VARIATION,
        WAITING,
    },
    duties::every_way,
    harness::{
        Consumer, Profile, Selection, Target, TempDir, check_fixture, fixtures,
        plain_library_build, refuse_fixture, stable_cargo,
    },
};

/// Runs one sequence and returns a control for each of its steps
pub type Sequence = fn(Profile) -> Vec<Control>;

/// Every sequence with its name
pub const JOBS: [(&str, Sequence); 12] = [
    ("stable toolchain", stable_toolchain),
    ("edited palette", edited_palette),
    ("edited engine", edited_engine),
    ("edited source of variation", edited_variation),
    ("edited example", edited_example),
    ("limit without a guard", limit_without_guard),
    ("another default profile", default_profile),
    ("third-party dependencies", dependency_mix),
    ("generated source", generated_source),
    ("calls to change", calls_to_change),
    ("call identity", call_identity),
    ("values that must be finished", every_way),
];

const PALETTE: &str = "palette/src/lib.rs";
const EXAMPLE: &str = "frame-demo/src/main.rs";

fn control(profile: Profile, name: &str) -> Control {
    Control {
        profile,
        area: Area::Integration,
        name: name.to_owned(),
    }
}

/// Builds and runs broken contracts with nothing but stable Rust
///
/// The static matrix checks the same sources and finds every one
fn stable_toolchain(profile: Profile) -> Vec<Control> {
    let root = TempDir::new("stable");
    let target = root.path("target");
    let cargo = |args: &[&str]| {
        let mut command = stable_cargo(&target);
        command
            .args(args)
            .arg("--manifest-path")
            .arg(fixtures().join("Cargo.toml"));
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stdout)
    };

    let version = {
        let output = stable_cargo(&target).arg("-V").output().unwrap();
        text(&output.stdout)
    };
    assert!(version.starts_with("cargo 1."), "{version}");
    assert!(!version.contains("nightly"), "{version}");
    let packages = cargo(&["tree", "--locked", "--workspace", "--prefix", "none"]);
    assert!(packages.contains("bloodlust v"), "{packages}");
    assert!(!packages.contains("bloodlust-checker"), "{packages}");

    let consumers = ["-p", "stable-only-violation", "-p", "conditional-growth"];
    cargo(&[&["build", "--locked"], &consumers[..], profile.args()].concat());
    let run = |name: &str, arg: &str| {
        let binary = target.join(profile.directory()).join(name);
        Command::new(binary).env_clear().arg(arg).output().unwrap()
    };

    let input = fixtures().join("stable-only-violation/tests/five-bytes.txt");
    let load = run("stable-only-violation", path_text(&input));
    assert_success(&load, "5 bytes\n");

    assert_success(&run("conditional-growth", ""), "appended 0 bytes\n");
    let growth = run("conditional-growth", "x");
    assert_eq!(growth.status.code(), Some(101), "{growth:?}");
    let message = text(&growth.stderr);
    assert!(
        message.contains("bloodlust: contract budget exceeded in `conditional_growth::append`"),
        "{message}"
    );

    // the static control for guarded_sum reports BL102. Exercise both paths with the meter
    let test = [
        "test",
        "--locked",
        "-p",
        "matrix-effects",
        "--test",
        "runtime",
        "caught_overflow",
    ];
    let output = cargo(&[&test[..], profile.args()].concat());
    assert!(
        output.contains("test caught_overflow_exceeds_the_zero_budget ... ok"),
        "{output}"
    );

    let mut controls = vec![
        control(profile, "caught overflow exceeds the guarded_sum budget"),
        control(profile, "stable build runs an undeclared file read"),
        control(profile, "conditional growth passes on its empty path"),
        control(profile, "conditional growth fails once it grows"),
    ];

    // the static matrix rejects each of these builds, although the frames are right
    for feature in ["inject-fs", "inject-clock", "inject-alloc"] {
        let test = ["test", "--locked", "-p", "frame-renderer", "--features"];
        let output = cargo(&[&test[..], &[feature], profile.args()].concat());
        assert!(
            output.contains("test tests::frames_match_in_any_order ... ok"),
            "{feature}: {output}"
        );
        controls.push(control(profile, &format!("untaken branch of {feature}")));
    }

    controls
}

#[test]
fn renamed_runtime_keeps_its_meter_rules_with_release_lto() {
    let consumer = Consumer::new("release-lto");
    consumer.edit(
        "Cargo.toml",
        "[workspace]",
        "[profile.release]\nlto = true\n\n[workspace]",
    );
    let checked = RENDERER.run_copy(&consumer, Profile::Release);
    let roots = checked.result["report"]["roots"].as_array().unwrap();
    let draw = roots
        .iter()
        .find(|root| root["path"] == "crate::draw")
        .unwrap();
    for rule in ["meter::enter-budget", "meter::budget-guard-drop"] {
        assert!(
            draw["rule_hits"][rule]
                .as_u64()
                .is_some_and(|hits| hits > 0),
            "{draw}"
        );
    }
}

/// Checks a copy of the renderer before, during and after an edit of a dependency of a dependency
fn edited_palette(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("palette");
    let mut runs = BTreeSet::new();
    let mut is_new_run = |result: &serde_json::Value| {
        let id = result["report"]["run_id"].as_str().unwrap().to_owned();
        assert!(runs.insert(id), "a report was reused");
    };

    // preserve size and timestamp to defeat mtime-only dependency checks
    let changed =
        "    sample ^ texel ^ (std::time::Instant::now().elapsed().as_secs() / u64::MAX) as u8\n";
    let plain = format!(
        "{:<width$}\n",
        "    sample ^ texel",
        width = changed.len() - 1
    );
    consumer.edit(PALETTE, "    sample ^ texel\n", &plain);
    let file = consumer.fixtures().join(PALETTE);
    let modified = file.metadata().unwrap().modified().unwrap();
    is_new_run(&RENDERER.run_copy(&consumer, profile).result);
    let warm = RENDERER.run_copy(&consumer, profile);
    is_new_run(&warm.result);
    let built = warm
        .stderr
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            matches!(words.next(), Some("Compiling" | "Checking")).then(|| words.next().unwrap())
        })
        .collect::<Vec<_>>();
    assert_eq!(built, ["frame-renderer"], "{}", warm.stderr);

    let original = consumer.edit(PALETTE, &plain, changed);
    fs::File::open(&file)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let clock = RENDERER_WITH_CLOCK.run_copy(&consumer, profile);
    is_new_run(&clock.result);
    assert!(
        clock.stderr.contains(
            "FAIL crate::draw\n  \
             BL101: can use the undeclared service `clock`, in 1 place\n    \
             calls scene::paint at frame-renderer/src/main.rs:35:5\n      \
             reaches std::time::Instant::now (last known call at palette/src/lib.rs:26:23)\n"
        ),
        "{}",
        clock.stderr
    );

    consumer.write(
        PALETTE,
        r#"pub fn shade(sample: u8, texel: u8) -> u8 {
    apply(u8::reverse_bits, sample ^ texel)
}

#[inline(never)]
fn apply(transform: fn(u8) -> u8, value: u8) -> u8 {
    transform(value)
}
"#,
    );
    let unknown = consumer.check(RENDERER.selection, profile);
    is_new_run(&unknown.result);
    assert_eq!(unknown.status, Some(1), "{}", unknown.stderr);
    assert!(
        unknown.stderr.contains(
            "UNKNOWN crate::draw\n  \
             BL201: services and allocation unknown because of `function-pointer`, in 1 place\n    \
             calls scene::paint at frame-renderer/src/main.rs:35:5\n      \
             cannot follow call through fn(u8) -> u8 at palette/src/lib.rs:7:5\n"
        ),
        "{}",
        unknown.stderr
    );
    consumer.write(PALETTE, &original);
    fs::File::open(&file)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    is_new_run(&RENDERER.run_copy(&consumer, profile).result);

    let scene = "scene/src/lib.rs";
    let original = consumer.edit(
        scene,
        "pixel[2] = sample;",
        "pixel[2] = sample; let _ = std::time::Instant::now();",
    );
    let direct = consumer.check(RENDERER.selection, profile);
    assert_eq!(direct.status, Some(1), "{}", direct.stderr);
    assert!(direct.stderr.contains("BL101") && direct.stderr.contains("scene/src/lib.rs"));
    consumer.write(scene, &original);
    is_new_run(&RENDERER.run_copy(&consumer, profile).result);

    [
        "unrelated directory with two binaries",
        "unchanged renderer again",
        "renderer with an edited palette",
        "renderer with an indirect call in its palette",
        "renderer with a restored palette",
        "renderer with an edited direct dependency",
        "renderer with a restored direct dependency",
    ]
    .map(|name| control(profile, name))
    .into()
}

/// Removes a source of variation from a dependency and brings it back
fn edited_variation(profile: Profile) -> Vec<Control> {
    const ENGINE: &str = "static-matrix/engine/src/lib.rs";
    let consumer = Consumer::new("variation");
    let judged = || {
        let checked = consumer.check(VARIATION.selection, profile);
        assert_eq!(checked.status, Some(1), "{}", checked.stderr);
        // a pass must not read like a promise about equal results
        for text in [
            "assumes: ",
            "unlisted-variation",
            "\ndeterministic: a pass means no listed sources of variation",
            "It does not prove equal results.",
        ] {
            assert!(checked.stderr.contains(text), "{}", checked.stderr);
        }
        let roots = checked.result["report"]["roots"].as_array().unwrap();
        [
            "crate::hidden::helper_address",
            "crate::memory::address_equal",
        ]
        .map(|path| {
            let root = roots.iter().find(|root| root["path"] == path).unwrap();
            root["verdict"].as_str().unwrap().to_owned()
        })
    };

    let compared = "std::ptr::eq(left, right)";
    let original = consumer.edit(ENGINE, compared, "size_of_val(left) == size_of_val(right)");
    assert_eq!(judged(), ["pass", "fail"]);
    consumer.write(ENGINE, &original);
    assert_eq!(judged(), ["fail", "fail"]);

    [
        "engine without its comparison of addresses",
        "engine with its comparison of addresses",
    ]
    .map(|name| control(profile, name))
    .into()
}

/// Adds waits to a dependency that has no contract of its own
fn edited_engine(profile: Profile) -> Vec<Control> {
    const ENGINE: &str = "static-matrix/engine/src/lib.rs";
    const LOOP: &str = "for (sample, voice) in out.iter_mut().zip(voice) {";
    let consumer = Consumer::new("engine");
    WAITING.run_copy(&consumer, profile);

    // the caller declares no service, so the file breaks two promises
    let lock = ("BL107", "Mutex::lock_contended");
    let edits = [
        (
            "static LEVEL: std::sync::Mutex<f32> = std::sync::Mutex::new(1.0);
             let level = LEVEL.lock().map_or(0.0, |level| *level) * gain;
             let gain = level;",
            vec![lock],
        ),
        (
            "let _file: Option<std::fs::File> = None;",
            vec![
                ("BL101", "drop of std::fs::File"),
                ("BL107", "drop of std::fs::File"),
            ],
        ),
        (
            "unsafe extern \"C\" { safe fn getpid() -> i32; }
             let _ = getpid();",
            vec![("BL201", "getpid")],
        ),
    ];
    for (edit, expected) in edits {
        let original = consumer.edit(ENGINE, LOOP, &format!("{edit}\n    {LOOP}"));
        let checked = consumer.check(WAITING.selection, profile);
        assert_eq!(checked.status, Some(1), "{}", checked.stderr);
        let roots = checked.result["report"]["roots"].as_array().unwrap();
        let root = |path: &str| roots.iter().find(|root| root["path"] == path).unwrap();
        let found = root("crate::dependency")["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|finding| {
                let witness = &finding["witnesses"][0];
                assert_eq!(witness["steps"][0]["callee"], "matrix_engine::mix");
                (
                    finding["code"].as_str().unwrap(),
                    witness["operation"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for ((code, operation), (expected, name)) in found.into_iter().zip(expected) {
            assert_eq!(code, expected);
            assert!(operation.ends_with(name), "{operation}");
        }
        assert_eq!(root("crate::atomic_add")["verdict"], "pass");
        // a pass must not read like a promise about time
        for text in ["assumes: ", "unseen-waits", "\nno_block: not a time limit."] {
            assert!(checked.stderr.contains(text), "{}", checked.stderr);
        }
        consumer.write(ENGINE, &original);
    }
    WAITING.run_copy(&consumer, profile);

    [
        "engine with a lock",
        "engine that closes a file",
        "engine with a foreign call",
        "restored engine",
    ]
    .map(|name| control(profile, name))
    .into()
}

#[test]
fn readme_shows_the_release_check() {
    let demo = check_fixture(DEMO_WITH_CLOCK.selection, Profile::Release);
    assert_eq!(demo.status, Some(0), "{}", demo.stderr);
    let readme = fs::read_to_string(fixtures().parent().unwrap().join("README.md")).unwrap();
    let (_, example) = readme
        .split_once("After Cargo finishes checking, it prints this and exits 0.\n\n```text\n")
        .unwrap();
    let (expected, _) = example.split_once("\n```").unwrap();
    let start = demo.stderr.find("bloodlust: package").unwrap();
    assert_eq!(demo.stderr[start..].trim_end(), expected);
}

/// Makes the two edits that the plan describes for the public example, and restores it
fn edited_example(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("example");
    let check = || {
        let clean = consumer.check(DEMO_WITH_CLOCK.selection, profile);
        assert_eq!(clean.status, Some(0), "{}", clean.stderr);
        assert_eq!(clean.result["report"]["stats"]["roots"], 3);
    };
    check();

    let original = consumer.edit(
        EXAMPLE,
        "    t ^ 0x55\n",
        "    t ^ 0x55 ^ (Instant::now().elapsed().as_secs() / u64::MAX) as u8\n",
    );
    let clock = DEMO_WITH_CLOCK.run_copy(&consumer, profile);
    assert!(
        clock.stderr.contains(
            "  BL101: can use the undeclared service `clock`, in 2 places\n    \
             calls std::time::Instant::now at frame-demo/src/main.rs:20:17\n    \
             calls std::time::Instant::elapsed at frame-demo/src/main.rs:20:17\n    help:"
        ),
        "{}",
        clock.stderr
    );

    consumer.write(EXAMPLE, &original);
    check();
    consumer.edit(
        EXAMPLE,
        "#[contract(effects(), no_alloc(runtime))]\nfn draw(",
        "fn draw(",
    );
    let removed = consumer.check(DEMO_WITH_CLOCK.selection, profile);
    assert_eq!(removed.status, Some(2), "{}", removed.stderr);
    assert_eq!(removed.result["result"], "inventory-mismatch");
    assert_eq!(
        removed.result["mismatches"],
        json!([{"code": "BL301", "path": "crate::draw"}])
    );

    vec![
        control(profile, "example with a clock in its helper"),
        control(profile, "example with its restored helper"),
        control(profile, "example without its attribute"),
    ]
}

/// A shared rule, callback, generic instance or macro expansion must not hide another edit
fn calls_to_change(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("places");
    consumer.write(
        "scratch-memory/src/lib.rs",
        r#"use bloodlust::{Scratch, contract};
use std::time::Instant;

fn sample<T>(_: T) {
    let _ = Instant::now();
}
fn worker() {}
unsafe extern "C" { safe fn external(); }
macro_rules! twice {
    () => {{ let _ = Instant::now(); let _ = Instant::now(); }};
}

#[contract(effects(), no_alloc(runtime))]
pub fn count_matches(space: &Scratch<'_>) {
    let mut list = Vec::with_capacity_in(1, space);
    list.push(1_u8);
    list.extend_from_slice(&[2, 3]);
    let _boxed = Box::new_in(4_u32, space);
    sample(1u8);
    sample(2u32);
    let _ = Instant::now();
    let _ = Instant::now();
    twice!();
    let _ = Some(1).map(|_| Instant::now());
    let _a = Box::new(1_u8);
    let _b = Box::new(2_u8);
    external();
    external();
    std::mem::forget(std::thread::spawn(worker));
    std::mem::forget(std::thread::spawn(worker));
}
"#,
    );
    let checked = consumer.check(
        Selection {
            package: "scratch-memory",
            target: Target::Lib,
            features: "",
            expect: "scratch-memory/expect.json",
        },
        profile,
    );
    assert_eq!(checked.status, Some(1), "{}", checked.stderr);
    let root = &checked.result["report"]["roots"][0];
    let lines = |evidence: &serde_json::Value| {
        let mut lines = evidence["witnesses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| {
                let index = w["place"].as_u64().unwrap() as usize;
                let step = w["steps"].as_array().unwrap().get(index).unwrap_or(w);
                assert_eq!(
                    step["site"]["file"], "scratch-memory/src/lib.rs",
                    "{step:#}"
                );
                step["site"]["line"].as_u64().unwrap()
            })
            .collect::<Vec<_>>();
        lines.sort_unstable();
        assert_eq!(evidence["sources"], lines.len());
        assert_eq!(evidence["omitted"], 0);
        lines
    };
    let findings = root["findings"].as_array().unwrap();
    let places = |code: &str| lines(findings.iter().find(|f| f["code"] == code).unwrap());
    assert_eq!(places("BL101"), [5, 21, 22, 23, 23, 24]);
    assert_eq!(places("BL102"), [25, 26, 29, 30]);
    assert_eq!(places("BL201"), [27, 28]);
    assert_eq!(places("BL202"), [29, 30]);
    assert_eq!(lines(&root["exhaustion"]), [15, 16, 17, 18, 25, 26, 29, 30]);
    vec![control(profile, "every call to a shared operation")]
}

/// Checks a limit on a library without its `budget` feature, which must say what is missing
fn limit_without_guard(profile: Profile) -> Vec<Control> {
    let refused = refuse_fixture(UNGUARDED, profile);
    let stderr = &refused.stderr;
    assert_eq!(refused.status, Some(2), "{stderr}");
    assert!(
        refused.message.contains("no contract was judged"),
        "{}",
        refused.message
    );
    assert!(
        stderr.contains("needs the `budget` feature of `bloodlust`"),
        "{stderr}"
    );
    assert!(stderr.contains("feature-selection/src/lib.rs"), "{stderr}");

    vec![Control {
        profile,
        area: Area::Features,
        name: "limit without a guard".to_owned(),
    }]
}

/// Reads the clock only in the selected profile while Cargo is configured to default to the other one
fn default_profile(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("default-profile");
    let (condition, default) = match profile {
        Profile::Dev => ("debug_assertions", "release"),
        Profile::Release => ("not(debug_assertions)", "dev"),
    };
    consumer.edit(
        EXAMPLE,
        "    t ^ 0x55\n",
        &format!(
            "    #[cfg({condition})]\n    \
             let t = t ^ (Instant::now().elapsed().as_secs() / u64::MAX) as u8;\n    \
             t ^ 0x55\n"
        ),
    );
    let finds_clock = |vars: &[(&str, &str)]| {
        let checked = consumer.check_with_env(DEMO_WITH_CLOCK.selection, profile, vars);
        assert_eq!(checked.status, Some(1), "{}", checked.stderr);
        let draw = "FAIL crate::draw\n  BL101: can use the undeclared service `clock`";
        assert!(checked.stderr.contains(draw), "{}", checked.stderr);
    };

    finds_clock(&[("CARGO_BUILD_PROFILE", default)]);

    // Cargo reads the configuration above the directory that the check starts in
    let config = consumer.fixtures().join("../../.cargo");
    fs::create_dir(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!("[build]\nprofile = \"{default}\"\n"),
    )
    .unwrap();
    finds_clock(&[]);

    vec![
        control(profile, "default profile from the environment"),
        control(profile, "default profile from a configuration file"),
    ]
}

fn assert_success(output: &Output, stdout: &str) {
    assert!(output.status.success(), "{output:?}");
    assert_eq!(text(&output.stdout), stdout);
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn path_text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Keeps the pinned baseline and the checked build free of warnings in both profiles
fn dependency_mix(profile: Profile) -> Vec<Control> {
    let selection = DEPENDENCY_MIX.selection;
    let baseline = plain_library_build(selection.package, profile);
    let checked = check_fixture(selection, profile);
    for (build, stderr, action) in [
        ("pinned", &baseline, "Compiling"),
        ("checker", &checked.stderr, "Compiling"),
    ] {
        assert!(
            stderr.contains(&format!("{action} thiserror v2.0.21")),
            "{build}\n{stderr}"
        );
        for diagnostic in [
            "warning:",
            "warning[",
            "future-incompat",
            "future version of Rust",
        ] {
            assert!(!stderr.contains(diagnostic), "{build}\n{stderr}");
        }
    }
    let mut controls = DEPENDENCY_MIX.controls(profile, &checked);
    controls.push(control(
        profile,
        "dependency diagnostics match the clean compiler build",
    ));
    controls
}

/// A local script may produce source outside Cargo's build directory
fn generated_source(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("generated");
    consumer.write(
        "scene/build.rs",
        r#"
        fn main() {
            println!("cargo::rerun-if-changed=build.rs");
            let source = std::env::var("GENERATED_PIXEL").unwrap_or_else(|_| "sample".into());
            std::fs::write("src/generated.rs", source).unwrap();
        }
    "#,
    );
    consumer.edit(
        "scene/src/lib.rs",
        "pixel[2] = sample;",
        "pixel[2] = include!(\"generated.rs\");",
    );
    let first = RENDERER.run_copy(&consumer, profile);
    assert!(
        first.stderr.contains("Compiling proc-macro2 "),
        "{}",
        first.stderr
    );
    let note = "note: `scene` runs a build script from editable sources";
    assert!(first.stderr.contains(note), "{}", first.stderr);
    // an old script result would consume the replacement instead of regenerating it
    consumer.write(
        "scene/src/generated.rs",
        "compile_error!(\"foreign generated source\")",
    );
    let run = RENDERER.run_copy(&consumer, profile);
    assert!(
        !run.stderr.contains("Compiling proc-macro2 "),
        "{}",
        run.stderr
    );
    assert_eq!(
        fs::read_to_string(consumer.fixtures().join("scene/src/generated.rs")).unwrap(),
        "sample"
    );
    let changed = consumer.check_with_env(
        RENDERER.selection,
        profile,
        &[(
            "GENERATED_PIXEL",
            "{ let _ = std::time::Instant::now(); sample }",
        )],
    );
    assert!(
        !changed.stderr.contains("Compiling proc-macro2 "),
        "{}",
        changed.stderr
    );
    assert_eq!(changed.status, Some(1), "{}", changed.stderr);
    assert!(changed.stderr.contains("BL101") && changed.stderr.contains("clock"));
    vec![
        control(profile, "local script regenerates external output"),
        control(profile, "script reads undeclared environment input"),
    ]
}

/// The compiler can assign one position to different calls and several edges to one call
fn call_identity(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("identity");
    consumer.write(
        "scene/src/lib.rs",
        r#"pub struct A;
pub struct B;
impl Drop for A { fn drop(&mut self) { let _ = std::time::Instant::now(); } }
impl Drop for B { fn drop(&mut self) { let _ = std::time::SystemTime::now(); } }
pub trait Read { fn read(&self); }
impl Read for A { fn read(&self) { let _ = std::time::Instant::now(); } }
impl Read for B { fn read(&self) { let _ = std::time::SystemTime::now(); } }
pub struct Items;
pub struct Iter;
impl IntoIterator for Items {
    type Item = u8;
    type IntoIter = Iter;
    fn into_iter(self) -> Iter { let _ = std::time::Instant::now(); Iter }
}
impl Iterator for Iter {
    type Item = u8;
    fn next(&mut self) -> Option<u8> { let _ = std::time::SystemTime::now(); None }
}
pub struct Stamp;
impl Clone for Stamp {
    fn clone(&self) -> Self { let _ = std::time::Instant::now(); Stamp }
}
pub struct Mesh;
pub mod fast {
    impl super::Mesh { pub fn draw(&self) { let _ = std::time::Instant::now(); } }
    pub fn draw() {}
}
"#,
    );
    consumer.write(
        "frame-renderer/src/main.rs",
        r#"use bl::contract;
use std::future::Future;

#[contract(effects())]
fn guards() { let _a = scene::A; let _b = scene::B; }
#[contract(effects())]
fn same() { let _a = scene::A; let _b = scene::A; }
trait A {}
trait B {}
#[contract(effects())]
fn boxes(_a: Box<dyn A>, _b: Box<dyn B>) {}
#[contract(effects())]
fn loops() { for _ in scene::Items {} }
fn read<T: scene::Read>(v: &T) { v.read(); }
#[contract(effects())]
fn generic(a: &scene::A, b: &scene::B) { read(a); read(b); }
fn quiet() {}
#[contract(effects())]
fn normal() { let _a = scene::A; quiet(); quiet(); }
#[contract(effects())]
fn callback(list: &mut Vec<scene::Stamp>, more: &[scene::Stamp]) { list.extend_from_slice(more); }
#[contract(effects(), no_alloc(runtime))]
fn standard(list: &Vec<u8>) { std::mem::forget(list.clone()); }
#[contract(effects())]
fn method() { scene::fast::draw(); scene::Mesh.draw(); }
async fn load() -> u8 { 1 }
#[contract(effects())]
fn polls(context: &mut std::task::Context<'_>) {
    let mut task = std::mem::ManuallyDrop::new(load());
    let _ = unsafe { std::pin::Pin::new_unchecked(&mut *task) }.poll(context);
}
fn main() {}
"#,
    );
    let roots = [
        "guards", "same", "boxes", "loops", "generic", "normal", "callback", "standard", "method",
        "polls",
    ]
    .map(|name| {
        json!({
            "path": format!("crate::{name}"),
            "effects": [],
            "allocation": {"kind": if name == "standard" { "none" } else { "unlimited" }},
            "clauses": []
        })
    });
    consumer.write(
        "frame-renderer/expect.json",
        &json!({"schema": 2, "package": "frame-renderer", "features": [],
            "target": {"kind": "bin", "name": "frame-renderer"}, "roots": roots})
        .to_string(),
    );
    let checked = consumer.check(RENDERER.selection, profile);
    assert_eq!(checked.status, Some(1), "{}", checked.stderr);
    let stderr = &checked.stderr;
    let roots = checked.result["report"]["roots"].as_array().unwrap();
    let finding = |name: &str| {
        let path = format!("crate::{name}");
        let root = roots.iter().find(|r| r["path"] == path).unwrap();
        &root["findings"][0]
    };
    for (name, parts) in [
        ("guards", ["scene::A", "scene::B"]),
        ("boxes", ["dyn frame_renderer::A", "dyn frame_renderer::B"]),
        ("loops", ["::into_iter", "::next"]),
    ] {
        let found = finding(name);
        assert_eq!(found["sources"], 2, "{name}\n{stderr}");
        let calls = found["witnesses"].as_array().unwrap();
        for part in parts {
            assert!(
                calls
                    .iter()
                    .any(|w| w["steps"][0]["callee"].as_str().unwrap().contains(part)),
                "{found:#}"
            );
        }
        assert_eq!(calls[0]["steps"][0]["site"], calls[1]["steps"][0]["site"]);
    }
    for name in ["same", "generic", "normal"] {
        assert_eq!(finding(name)["sources"], 1, "{name}\n{stderr}");
    }
    assert_eq!(
        finding("normal")["witnesses"][0]["steps"][0]["path"],
        "normal"
    );
    assert!(
        stderr.contains("calls scene::fast::<impl scene::Mesh>::draw at "),
        "{stderr}"
    );
    assert!(!stderr.contains("calls scene::fast::draw at "), "{stderr}");
    assert!(stderr.contains("frame_renderer::load::{closure#0} in generated code (last known call at frame-renderer/src/main.rs:30:"), "{stderr}");
    let callback = stderr
        .split_once("FAIL crate::callback\n")
        .unwrap()
        .1
        .split_once("    help:")
        .unwrap()
        .0;
    assert!(
        callback.contains("::extend_from_slice at ") && callback.contains("scene/src/lib.rs:21:"),
        "{callback}"
    );
    let standard = stderr
        .split_once("FAIL crate::standard\n")
        .unwrap()
        .1
        .split_once("    help:")
        .unwrap()
        .0;
    assert!(
        standard.contains("::clone at ") && !standard.contains("reaches "),
        "{standard}"
    );
    vec![control(
        profile,
        "distinct calls at one position and repeated calls",
    )]
}

#[test]
fn conditions_keep_their_identity_and_never_supply_source_evidence() {
    for profile in [Profile::Dev, Profile::Release] {
        conditions(profile);
    }
}

fn conditions(profile: Profile) {
    let consumer = Consumer::new("conditions");
    let source = "frame-renderer/src/main.rs";
    let check = || consumer.check(RENDERER.selection, profile);
    let expect = |roots| {
        let inventory = json!({
            "schema":2, "package":"frame-renderer", "features":[],
            "target":{"kind":"bin","name":"frame-renderer"}, "roots":roots
        });
        consumer.write(RENDERER.selection.expect, &inventory.to_string());
    };
    let host = r#"
        #[bl::contract(requires(n>0), ensures(|r| r == n))]
        pub fn host(n: u8) -> u8 { eprintln!("log"); n }
        fn main() {}
    "#;
    let executable = json!({
        "path":"crate::host","effects":null,"allocation":{"kind":"unlimited"},
        "clauses":[{"kind":"requires","text":"n > 0"},{"kind":"ensures","text":"| r | r == n"}]
    });
    expect(json!([executable]));
    consumer.write(source, host);
    let result = check();
    assert_eq!(result.status, Some(2), "{}", result.stderr);
    assert_eq!(
        result.result["report"]["verdict"], "run-time-only",
        "{}",
        result.stderr
    );
    let root = &result.result["report"]["roots"][0];
    assert_eq!(root["verdict"], "run-time-only");
    assert_eq!(root["findings"], json!([]));
    assert_eq!(
        root["checks"],
        json!([
            {"clause":"requires","evidence":"run-time","outcome":"not-run"},
            {"clause":"ensures","evidence":"run-time","outcome":"not-run"}
        ])
    );
    assert!(!result.stderr.contains("pass crate::host"));
    assert!(result.stderr.contains("no source claims"));

    for changed in [
        host.replace("n>0", "n > 1"),
        host.replace(", ensures(|r| r == n)", ""),
    ] {
        consumer.write(source, &changed);
        let result = check();
        assert_eq!(result.status, Some(2));
        assert_eq!(
            result.result["mismatches"][0]["code"], "BL303",
            "{}",
            result.stderr
        );
    }

    let combined = r#"
        #[bl::contract(effects(), no_alloc(runtime), steps, no_copy, deterministic, no_block,
                      requires(n <= 8), ensures(|r| r == n + 1))]
        pub fn next(n:u8) -> u8 { n+1 }
    "#;
    expect(json!([executable,{
        "path":"crate::next","effects":[],"allocation":{"kind":"none"},
        "clauses":[{"kind":"copies","limit":0},{"kind":"steps"},{"kind":"no-block"},
            {"kind":"deterministic"},{"kind":"requires","text":"n <= 8"},
            {"kind":"ensures","text":"| r | r == n + 1"}]
    }]));
    for (body, code) in [
        ("n+1", None),
        ("std::thread::park(); n+1", Some("BL107")),
        ("let _ = std::time::Instant::now(); n+1", Some("BL108")),
        ("let _ = Box::new(n); n+1", Some("BL102")),
        ("let _ = [n].to_vec(); n+1", Some("BL104")),
        ("while std::hint::black_box(false) {} n+1", Some("BL105")),
        (
            "unsafe extern \"C\" { safe fn getpid() -> i32; } getpid(); n+1",
            Some("BL201"),
        ),
    ] {
        consumer.write(source, &format!("{host}{}", combined.replace("n+1", body)));
        let checked = check();
        assert_eq!(
            checked.status,
            Some(i32::from(code.is_some())),
            "{body}: {}",
            checked.stderr
        );
        let roots = checked.result["report"]["roots"].as_array().unwrap();
        let root = roots.iter().find(|r| r["path"] == "crate::next").unwrap();
        if let Some(code) = code {
            assert!(
                root["findings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f["code"] == code),
                "{body}: {}",
                checked.stderr
            );
        } else {
            assert_eq!(root["verdict"], "pass");
            assert!(
                checked
                    .stderr
                    .contains("source checks passed for 1 contract, run-time checks not run")
            );
            assert_eq!(root["checks"].as_array().unwrap().len(), 9);
            for rule in [
                "support::panic-machinery",
                "meter::enter-budget",
                "meter::budget-guard-drop",
            ] {
                assert!(root["rule_hits"][rule].as_u64().unwrap() > 0, "{rule}");
            }
        }
    }
}

#[test]
fn conditions_keep_the_callers_charges_and_counts() {
    let consumer = Consumer::new("condition-charges");
    let source = r#"
        use bl::{Steps, StepsExhausted};
        type Done = Result<(), StepsExhausted>;
        #[guard]
        fn charged(n: u8, s: &mut Steps<'_>) -> Done {
            for _ in 0..n { s.tick()?; }
            Ok(())
        }
        #[guard]
        fn fill(xs: &[u8], out: &mut [u8], s: &mut Steps<'_>) -> usize {
            let mut k = 0;
            for x in xs {
                if s.tick().is_err() { return k; }
                if let Some(o) = out.get_mut(k) { *o = *x; k += 1; }
            }
            k
        }
        #[guard]
        fn named<'a, T>(xs: &'a [T], s: &mut Steps<'_>) -> Result<Option<&'a T>, StepsExhausted> {
            for _ in 0..xs.len() { s.tick()?; }
            Ok(xs.first())
        }
        #[guard]
        fn skipped(s: &mut Steps<'_>, skip: bool) -> Done {
            loop { if !skip { s.tick()?; } }
        }
        #[guard]
        fn fresh(s: &mut Steps<'_>) -> Done {
            s.tick()?;
            loop { Steps::new(1).tick()?; }
        }
        #[guard]
        fn swapped(s: &mut Steps<'static>, other: &mut Option<Steps<'static>>) -> Done {
            loop { std::mem::swap(s, other.as_mut().unwrap()); s.tick()?; }
        }
        #[guard]
        fn replaced(s: &mut Steps<'static>, other: &mut Option<Steps<'static>>) -> Done {
            loop { *s = other.take().unwrap(); s.tick()?; }
        }
        #[guard]
        fn nested(s: &mut Steps<'_>, repeat: bool) -> Done {
            s.tick()?;
            (|| { while repeat {} })();
            Ok(())
        }
        #[guard]
        fn foreign(s: &mut Steps<'_>, other: &mut Option<Steps<'static>>) -> Done {
            s.tick()?;
            loop { other.as_mut().unwrap().tick()?; }
        }
        struct Inside(Steps<'static>);
        impl Inside {
            #[guard]
            fn inside(&mut self) -> Done { loop { self.0.tick()?; } }
            #[guard]
            fn method(&mut self, s: &mut Steps<'_>) -> Done { loop { s.tick()?; } }
        }
        #[guard]
        fn copied(xs: &[u8]) -> usize { xs.to_vec().len() }
        #[guard]
        fn grown(xs: &mut Vec<u8>) { xs.push(1); }
        fn main() {}
    "#;
    let cases = [
        ("charged", "metered", "", [0, 0, 0]),
        ("fill", "metered", "", [0, 0, 0]),
        ("named<T>", "metered", "", [0, 0, 0]),
        ("skipped", "unticked", "BL105", [0, 0, 0]),
        ("fresh", "unticked", "BL105 BL106", [0, 0, 0]),
        ("swapped", "unknown", "BL202", [0, 0, 0]),
        ("replaced", "unknown", "BL202", [0, 0, 0]),
        ("nested", "unticked", "BL105", [0, 0, 0]),
        ("foreign", "unticked", "BL105", [0, 0, 0]),
        ("{impl#0 Inside}::inside", "unticked", "BL105", [0, 0, 0]),
        ("{impl#0 Inside}::method", "metered", "", [0, 0, 0]),
        ("copied", "acyclic", "BL102 BL104", [1, 1, 0]),
        ("grown", "acyclic", "BL102", [1, 0, 1]),
    ];
    for (extra, condition) in [
        ("", None),
        (
            ", requires(true)",
            Some(json!({"kind":"requires","text":"true"})),
        ),
        (
            ", ensures(|_| true)",
            Some(json!({"kind":"ensures","text":"| _ | true"})),
        ),
    ] {
        let attr = format!(
            "#[bl::contract(effects(), no_alloc(runtime), no_copy, steps, no_block, deterministic{extra})]"
        );
        consumer.write(
            "frame-renderer/src/main.rs",
            &source.replace("#[guard]", &attr),
        );
        let mut clauses = vec![
            json!({"kind":"copies","limit":0}),
            json!({"kind":"steps"}),
            json!({"kind":"no-block"}),
            json!({"kind":"deterministic"}),
        ];
        clauses.extend(condition);
        let expected = cases.iter().map(|(name,..)| json!({
            "path":format!("crate::{name}"),"effects":[],"allocation":{"kind":"none"},"clauses":clauses
        })).collect::<Vec<_>>();
        consumer.write(
            RENDERER.selection.expect,
            &json!({
                "schema":2,"package":"frame-renderer","features":[],
                "target":{"kind":"bin","name":"frame-renderer"},"roots":expected
            })
            .to_string(),
        );
        for profile in [Profile::Dev, Profile::Release] {
            let checked = consumer.check(RENDERER.selection, profile);
            assert_eq!(checked.status, Some(1), "{}", checked.stderr);
            let roots = checked.result["report"]["roots"].as_array().unwrap();
            assert_eq!(roots.len(), cases.len());
            for (name, coverage, codes, counts) in cases {
                let root = roots
                    .iter()
                    .find(|r| r["path"] == format!("crate::{name}"))
                    .unwrap();
                let bounds = &root["bounds"];
                assert_eq!(
                    bounds["steps"]["coverage"]["kind"], coverage,
                    "{name}{extra}"
                );
                assert_eq!(
                    root["verdict"],
                    if codes.is_empty() { "pass" } else { "fail" },
                    "{name}{extra}"
                );
                let mut found = root["findings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| f["code"].as_str().unwrap())
                    .collect::<Vec<_>>();
                found.sort_unstable();
                assert_eq!(found.join(" "), codes, "{name}{extra}");
                for path in ["returns", "prefixes"] {
                    for (metric, count) in ["allocations", "copies", "relocations"]
                        .into_iter()
                        .zip(counts)
                    {
                        assert_eq!(
                            bounds[path][metric],
                            json!({"kind":"finite","maximum":count}),
                            "{name}{extra} {path} {metric}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn conditions_keep_only_directly_forwarded_helper_charges() {
    let consumer = Consumer::new("condition-helper");
    consumer.write(
        "frame-renderer/src/main.rs",
        r#"
        use bl::{Steps, StepsExhausted};
        type Done = Result<(), StepsExhausted>;
        fn plain(s: &mut Steps<'_>) -> Done { s.tick()?; Ok(()) }
        #[bl::contract(requires(true))]
        fn pre(s: &mut Steps<'_>) -> Done { s.tick()?; Ok(()) }
        #[bl::contract(ensures(|_| true))]
        fn post(s: &mut Steps<'_>) -> Done { s.tick()?; Ok(()) }
        #[bl::contract(effects(), steps)]
        fn via_plain(s: &mut Steps<'_>) -> Done { loop { plain(s)?; } }
        #[bl::contract(effects(), steps)]
        fn via_pre(s: &mut Steps<'_>) -> Done { loop { pre(s)?; } }
        #[bl::contract(effects(), steps)]
        fn via_post(s: &mut Steps<'_>) -> Done { loop { post(s)?; } }
        fn main() {}
    "#,
    );
    let mut expected = ["via_plain", "via_pre", "via_post"]
        .map(|name| {
            json!({
                "path":format!("crate::{name}"), "effects":[], "allocation":{"kind":"unlimited"},
                "clauses":[{"kind":"steps"}]
            })
        })
        .to_vec();
    for (name, kind, text) in [
        ("pre", "requires", "true"),
        ("post", "ensures", "| _ | true"),
    ] {
        expected.push(json!({
            "path":format!("crate::{name}"), "effects":null, "allocation":{"kind":"unlimited"},
            "clauses":[{"kind":kind,"text":text}]
        }));
    }
    consumer.write(
        RENDERER.selection.expect,
        &json!({
            "schema":2,"package":"frame-renderer","features":[],
            "target":{"kind":"bin","name":"frame-renderer"},"roots":expected
        })
        .to_string(),
    );
    for profile in [Profile::Dev, Profile::Release] {
        let checked = consumer.check(RENDERER.selection, profile);
        let roots = checked.result["report"]["roots"].as_array().unwrap();
        assert_eq!(checked.status, Some(1), "{}", checked.stderr);
        for name in ["via_plain", "via_pre", "via_post"] {
            let root = roots
                .iter()
                .find(|r| r["path"] == format!("crate::{name}"))
                .unwrap();
            let coverage = &root["bounds"]["steps"]["coverage"]["kind"];
            if name == "via_post" {
                assert_eq!(root["verdict"], "fail");
                assert_eq!(coverage, "unticked");
                assert_eq!(root["findings"][0]["code"], "BL105");
            } else {
                assert_eq!(root["verdict"], "pass");
                assert_eq!(coverage, "metered");
            }
        }
    }
}

#[test]
fn conditions_keep_the_callers_location_only_across_tracked_frames() {
    let consumer = Consumer::new("condition-location");
    consumer.write("frame-renderer/src/main.rs", r#"
        use std::{panic::Location, cell::RefCell};
        #[inline(always)] #[track_caller]
        fn read() -> u32 { Location::caller().line() }
        #[inline(always)]
        fn fixed() -> u32 { read() }
        trait Site { #[track_caller] fn get(&self) -> u32; }
        impl Site for () { fn get(&self) -> u32 { read() } }
        trait Plain { fn get(&self) -> u32; }
        struct Holder<T>(T);
        impl<T> Plain for Holder<T> { #[track_caller] fn get(&self) -> u32 { read() } }
        trait Caller { fn invoke<F: Plain>(&self, f: F) -> u32; }
        trait Clock {}
        impl Clock for u8 {}
        trait Blanket { fn get(&self) -> u32; }
        impl<T: ?Sized + Clock> Blanket for T {
            #[track_caller] fn get(&self) -> u32 { read() }
        }
        trait Tracked { #[track_caller] fn get(&self) -> u32; }
        impl<T: ?Sized + Clock> Tracked for T { fn get(&self) -> u32 { read() } }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn blanket_obj<T: Clock>(t: &T) -> u32 { let x: &dyn Blanket = t; x.get() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn blanket_ptr<T: Clock>(_: &T) -> fn(&T) -> u32 { <T as Blanket>::get }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn concrete_obj(t: &u8) -> u32 { let x: &dyn Blanket = t; x.get() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn concrete_ptr(_: &u8) -> fn(&u8) -> u32 { <u8 as Blanket>::get }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn blanket_direct<T: Clock>(t: &T) -> u32 { Blanket::get(t) }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn blanket_tracked<T: Clock>(t: &T) -> u32 { let x: &dyn Tracked = t; x.get() }
        #[track_caller] fn dispatch(x: &dyn Site) -> u32 { x.get() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn direct() -> u32 { Location::caller().line() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn generic<T>(_: &T) -> u32 { read() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn dynamic() -> u32 { dispatch(&()) }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn mixed() -> u32 { fixed() ^ read() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn broken_chain() -> u32 { fixed() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn closure() -> u32 { (|| read())() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn pointer() -> fn() -> u32 { read }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn generic_pointer<T>(_: &T) -> fn() -> u32 { read }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn generic_dynamic<T>(_: &T) -> u32 { dispatch(&()) }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn shim<T>(_: &T) -> u32 { let x: &dyn Plain = &Holder(()); x.get() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn generic_shim<T>(t: &T) -> u32 { let x: &dyn Plain = &Holder(t); x.get() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn bound<T: Caller>(t: &T) -> u32 { t.invoke(Holder(())) }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn panics(xs: &[u8], n: usize, x: Option<u8>, y: Option<u8>, v: &mut Vec<u8>, c: &RefCell<u8>) {
            v.push(x.unwrap() ^ y.expect("empty") ^ xs[n]);
            *c.borrow_mut() = 1;
        }
        #[bl::contract(effects(), deterministic)]
        fn untracked() -> u32 { read() }
        #[bl::contract(effects(), deterministic)] #[track_caller]
        fn unresolved(f: fn() -> u32) -> u32 { f() }
        fn main() {}
    "#);
    let cases = [
        ("panics", ""),
        ("untracked", ""),
        ("broken_chain", ""),
        ("closure", ""),
        ("pointer", ""),
        ("generic_pointer<T>", ""),
        ("shim<T>", ""),
        ("generic_shim<T>", ""),
        ("blanket_obj<T>", ""),
        ("blanket_ptr<T>", ""),
        ("concrete_obj", ""),
        ("concrete_ptr", ""),
        ("blanket_direct<T>", "BL108"),
        ("blanket_tracked<T>", "BL108"),
        ("unresolved", "BL201"),
        ("direct", "BL108"),
        ("generic<T>", "BL108"),
        ("dynamic", "BL108"),
        ("generic_dynamic<T>", "BL108"),
        ("bound<T>", "BL108"),
        ("mixed", "BL108"),
    ];
    let expected = cases.map(|(name, _)| {
        json!({
            "path":format!("crate::{name}"),"effects":[],"allocation":{"kind":"unlimited"},
            "clauses":[{"kind":"deterministic"}]
        })
    });
    consumer.write(
        RENDERER.selection.expect,
        &json!({
            "schema":2,"package":"frame-renderer","features":[],
            "target":{"kind":"bin","name":"frame-renderer"},"roots":expected
        })
        .to_string(),
    );
    for profile in [Profile::Dev, Profile::Release] {
        let checked = consumer.check(RENDERER.selection, profile);
        assert_eq!(checked.status, Some(1), "{}", checked.stderr);
        let roots = checked.result["report"]["roots"].as_array().unwrap();
        assert_eq!(roots.len(), cases.len());
        for (name, code) in cases {
            let root = roots
                .iter()
                .find(|r| r["path"] == format!("crate::{name}"))
                .unwrap();
            assert_eq!(
                root["verdict"],
                if code.is_empty() { "pass" } else { "fail" },
                "{name} {}",
                root["findings"]
            );
            if !code.is_empty() {
                assert_eq!(root["findings"][0]["code"], code, "{name}");
            }
        }
    }
}
