//! Sequences of builds, runs and checks around the consumers

use std::{
    collections::BTreeSet,
    path::Path,
    process::{Command, Output},
};

use serde_json::json;

use crate::{
    Control,
    controls::{Area, DEMO_WITH_CLOCK, RENDERER, RENDERER_WITH_CLOCK, UNGUARDED},
    harness::{Consumer, Profile, TempDir, fixtures, refuse_fixture, stable_cargo},
};

/// Runs one sequence and returns a control for each of its steps
type Sequence = fn(Profile) -> Vec<Control>;

/// Every sequence with its name
pub const JOBS: [(&str, Sequence); 4] = [
    ("stable toolchain", stable_toolchain),
    ("edited palette", edited_palette),
    ("edited example", edited_example),
    ("limit without a guard", limit_without_guard),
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

/// Checks a copy of the renderer before, during and after an edit of a dependency of a dependency
fn edited_palette(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("palette");
    let mut runs = BTreeSet::new();
    let mut is_new_run = |result: &serde_json::Value| {
        let id = result["report"]["run_id"].as_str().unwrap().to_owned();
        assert!(runs.insert(id), "a report was reused");
    };

    is_new_run(&RENDERER.run_copy(&consumer, profile).result);
    is_new_run(&RENDERER.run_copy(&consumer, profile).result);

    let original = consumer.edit(
        PALETTE,
        "    sample ^ texel\n",
        "    sample ^ texel ^ (std::time::Instant::now().elapsed().as_secs() / u64::MAX) as u8\n",
    );
    is_new_run(&RENDERER_WITH_CLOCK.run_copy(&consumer, profile).result);

    consumer.write(PALETTE, &original);
    is_new_run(&RENDERER.run_copy(&consumer, profile).result);

    [
        "unrelated directory with two binaries",
        "unchanged renderer again",
        "renderer with an edited palette",
        "renderer with a restored palette",
    ]
    .map(|name| control(profile, name))
    .into()
}

/// Makes the two edits that the plan describes for the public example, and restores it
fn edited_example(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("example");

    let original = consumer.edit(
        EXAMPLE,
        "    t ^ 0x55\n",
        "    t ^ 0x55 ^ (Instant::now().elapsed().as_secs() / u64::MAX) as u8\n",
    );
    DEMO_WITH_CLOCK.run_copy(&consumer, profile);

    consumer.write(EXAMPLE, &original);
    consumer.edit(
        EXAMPLE,
        "#[contract(effects(), no_alloc)]\nfn draw(",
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
        control(profile, "example without its attribute"),
    ]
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
        stderr.contains("need the `budget` feature of `bloodlust`"),
        "{stderr}"
    );
    assert!(stderr.contains("feature-selection/src/lib.rs"), "{stderr}");

    vec![Control {
        profile,
        area: Area::Features,
        name: "limit without a guard".to_owned(),
    }]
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
