//! Compare the result after a change with the result of an empty build

use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};

use super::{COMMAND, Consumer, binary, clean_command, pinned_cargo};
use serde_json::Value;

pub(super) fn cargo(root: &Path, args: &[&str]) {
    let binary = pinned_cargo();
    let result = clean_command(&binary)
        .env("RUSTC", binary.with_file_name("rustc"))
        .current_dir(root)
        .args(args)
        .arg("--offline")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

/// Finished check of the library `app`
struct Run {
    /// Result file without the ID of the run
    result: Value,
    /// Sorted names of the packages that Cargo compiled
    built: Vec<String>,
    /// Everything for people, as it was shown
    text: String,
}

const CHECK: [&str; 11] = [
    "check",
    "--manifest-path",
    "Cargo.toml",
    "-p",
    "app",
    "--lib",
    "--expect",
    "review.json",
    "--json",
    "result.json",
    "--timeout=600",
];

fn check(root: &Path, cache: &str, level: &str, status: i32, reason: &str) -> Run {
    let mut command = clean_command(&binary(COMMAND));
    command
        .env("BLOODLUST_CACHE_DIR", root.join(cache))
        .env("CARGO_PROFILE_DEV_OPT_LEVEL", level)
        .args(CHECK);
    finish(root, command, status, reason)
}

/// Runs the same check as [`check`] on a terminal, whose text includes control sequences
fn check_on_terminal(root: &Path, cache: &str, status: i32, reason: &str) -> Run {
    let mut command = clean_command(Path::new("/usr/bin/script"));
    command
        .env("BLOODLUST_CACHE_DIR", root.join(cache))
        .env("CARGO_PROFILE_DEV_OPT_LEVEL", "0")
        .env("TERM", "xterm")
        .env_remove("CARGO_TERM_COLOR")
        .args(["--quiet", "--return", "--command"])
        .arg(format!(
            "'{}' {}",
            binary(COMMAND).display(),
            CHECK.join(" ")
        ))
        .arg("/dev/null");
    finish(root, command, status, reason)
}

fn finish(root: &Path, mut command: Command, status: i32, reason: &str) -> Run {
    let Output {
        status: found,
        mut stdout,
        stderr,
    } = command
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    // a terminal has only one stream
    stdout.extend(stderr);
    let text = String::from_utf8(stdout).unwrap();
    assert_eq!(found.code(), Some(status), "{text}");
    assert!(text.contains(reason), "{text}");

    let mut result: Value =
        serde_json::from_slice(&fs::read(root.join("result.json")).unwrap()).unwrap();
    if let Some(report) = result.get_mut("report") {
        report.as_object_mut().unwrap().remove("run_id").unwrap();
    }
    let mut built = plain(&text)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            matches!(words.next(), Some("Checking" | "Compiling"))
                .then(|| words.next().unwrap().to_owned())
        })
        .collect::<Vec<_>>();
    built.sort();

    Run {
        result,
        built,
        text,
    }
}

/// Removes colors and other control sequences of a terminal
fn plain(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let mut plain = parts.next().unwrap().to_owned();
    for part in parts {
        let end = part.find(|c: char| c.is_ascii_alphabetic()).unwrap();
        plain.push_str(&part[end + 1..]);
    }
    // each redrawn progress bar starts at the left edge again
    plain.replace('\r', "\n")
}

fn project(name: &str) -> Consumer {
    let project = Consumer::new(name);
    let root = project.fixtures();
    fs::create_dir_all(root.join("src")).unwrap();
    project.write("Cargo.toml", "[workspace]\n[package]\nname='app'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nbloodlust={path='..'}\n");
    project.write(
        "src/lib.rs",
        "#[bloodlust::contract(effects())] pub fn read() -> u8 { middle::value() }",
    );
    project.write("review.json", r#"{"schema":2,"package":"app","target":{"kind":"lib","name":"app"},"features":[],"roots":[{"path":"crate::read","effects":[],"allocation":{"kind":"unlimited"},"clauses":[]}]}"#);
    project
}

const CLOCK: &str = "pub fn value() -> u8 { let _ = std::time::Instant::now(); 0 }";
const PLAIN: &str = "pub fn value() -> u8 { 0 }\n";

fn add_middle(project: &Consumer, dir: &str) {
    fs::create_dir_all(project.fixtures().join(dir).join("src")).unwrap();
    project.write(
        &format!("{dir}/Cargo.toml"),
        "[package]\nname='middle'\nversion='1.0.0'\nedition='2024'\n",
    );
    project.write(&format!("{dir}/src/lib.rs"), PLAIN);
}

fn local(name: &str) -> Consumer {
    let project = project(name);
    add_middle(&project, "middle");
    project.edit(
        "Cargo.toml",
        "[dependencies]",
        "[dependencies]\nmiddle={path='middle'}",
    );
    cargo(&project.fixtures(), &["generate-lockfile"]);
    project
}

#[test]
fn cache_checks_vendored_sources_and_cargo_checksums() {
    let project = project("vendor");
    let root = project.fixtures();
    // the crates with build scripts stay outside the vendor directory, or nothing would be kept
    fs::create_dir_all(root.join(".cargo")).unwrap();
    project.write(
        ".cargo/config.toml",
        "[registries.private]\nindex='https://example.invalid/index'\n[source.private]\nregistry='https://example.invalid/index'\nreplace-with='vendored'\n[source.vendored]\ndirectory='vendor'\n",
    );
    add_middle(&project, "vendor/middle");
    project.edit(
        "Cargo.toml",
        "[dependencies]",
        "[dependencies]\nmiddle={version='1',registry='private'}",
    );
    for (index, files, status, reason) in [
        (0, "{}", 1, "BL101"),
        (
            1,
            r#"{"src/lib.rs":"ec54d2cb8f3f65fa49a1bbbfcbc95570265e65e81a776ef377e1aa69ce3cea7d"}"#,
            2,
            "checksum",
        ),
    ] {
        let cache = format!("kept-{index}");
        project.write("vendor/middle/src/lib.rs", PLAIN);
        project.write(
            "vendor/middle/.cargo-checksum.json",
            &format!(r#"{{"files":{files},"package":"{:064}"}}"#, 7),
        );
        cargo(&root, &["generate-lockfile"]);
        check(&root, &cache, "0", 0, "result: pass");
        assert_eq!(
            check(&root, &cache, "0", 0, "result: pass").built,
            ["app"],
            "the edit below needs a build that is reused"
        );
        project.write("vendor/middle/src/lib.rs", CLOCK);
        let cold = check(&root, &format!("cold-{index}"), "0", status, reason);
        let warm = check(&root, &cache, "0", status, reason);
        assert_eq!(warm.result, cold.result);
    }
}

#[test]
fn cache_rebuilds_users_of_a_reexported_local_macro() {
    let project = local("macro-reader");
    let root = project.fixtures();
    for name in ["mac", "export", "other"] {
        fs::create_dir_all(root.join(name).join("src")).unwrap();
    }
    project.write(
        "mac/Cargo.toml",
        "[package]\nname='mac'\nversion='0.0.0'\nedition='2024'\n[lib]\nproc-macro=true\n",
    );
    project.write(
        "mac/src/lib.rs",
        r#"
        #[proc_macro]
        pub fn generate(_: proc_macro::TokenStream) -> proc_macro::TokenStream {
            let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
            std::fs::read_to_string(format!("{dir}/code.txt")).unwrap().parse().unwrap()
        }
    "#,
    );
    project.write("export/Cargo.toml","[package]\nname='export'\nversion='0.0.0'\nedition='2024'\n[dependencies]\nmac={path='../mac'}\n");
    project.write("export/src/lib.rs", "pub use mac::generate;");
    project.write("other/Cargo.toml","[package]\nname='other'\nversion='0.0.0'\nedition='2024'\n[dependencies]\nbloodlust={path='../..'}\n");
    project.write(
        "other/src/lib.rs",
        "#[bloodlust::contract(effects())] pub fn id(x:u8)->u8 {x}",
    );
    project.edit(
        "Cargo.toml",
        "[dependencies]",
        "[dependencies]\nother={path='other'}",
    );
    project.edit(
        "src/lib.rs",
        "middle::value()",
        "other::id(middle::value())",
    );
    project.edit(
        "middle/Cargo.toml",
        "edition='2024'",
        "edition='2024'\n[dependencies]\nexport={path='../export'}",
    );
    project.write("middle/src/lib.rs", "export::generate!();");
    project.write("middle/code.txt", PLAIN);
    cargo(&root, &["generate-lockfile"]);
    check(&root, "kept", "0", 0, "result: pass");
    assert_eq!(
        check(&root, "kept", "0", 0, "result: pass").built,
        ["app", "export", "middle"]
    );
    project.write("middle/code.txt", CLOCK);
    let cold = check(&root, "cold", "0", 1, "BL101");
    let warm = check(&root, "kept", "0", 1, "BL101");
    assert_eq!(warm.result, cold.result);
    assert_eq!(warm.built, ["app", "export", "middle"]);
}

#[test]
fn cache_keeps_inputs_for_earlier_profile_overrides() {
    let project = local("profile-change");
    let root = project.fixtures();
    check(&root, "kept", "0", 0, "result: pass");
    check(&root, "kept", "1", 0, "result: pass");
    assert_eq!(
        check(&root, "kept", "0", 0, "result: pass").built,
        ["app"],
        "the second profile replaced the first"
    );
    check(&root, "kept", "1", 0, "result: pass");
    let source = fs::File::open(root.join("middle/src/lib.rs")).unwrap();
    let modified = source.metadata().unwrap().modified().unwrap();
    project.write("middle/src/lib.rs", CLOCK);
    source.set_modified(modified).unwrap();
    let cold = check(&root, "cold", "0", 1, "BL101");
    let warm = check(&root, "kept", "0", 1, "BL101");
    assert_eq!(warm.result, cold.result);
}

#[test]
fn selected_queries_do_not_hide_a_changed_step_charge() {
    fn has_queries(dir: &Path) -> bool {
        fs::read_dir(dir).unwrap().any(|entry| {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                has_queries(&entry.path())
            } else {
                entry.file_name() == "dep-graph.bin" && entry.metadata().unwrap().len() > 0
            }
        })
    }

    let project = project("step-charge");
    let root = project.fixtures();
    project.edit(
        "review.json",
        r#""clauses":[]"#,
        r#""clauses":[{"kind":"steps"}]"#,
    );
    project.write(
        "src/lib.rs",
        r#"#[bloodlust::contract(effects(), steps)]
pub fn read(mut n: u32, steps: &mut bloodlust::Steps<'_>) -> Result<(), bloodlust::StepsExhausted> {
    while n > 0 {
        steps.tick_n(1)?;
        n -= 1;
    }
    Ok(())
}"#,
    );
    cargo(&root, &["generate-lockfile"]);
    let good = check(&root, "kept", "0", 0, "result: pass");
    assert!(has_queries(&root.join("kept")));
    let source = fs::File::open(root.join("src/lib.rs")).unwrap();
    let modified = source.metadata().unwrap().modified().unwrap();
    // neither the file size nor its modification time reveals the change
    let original = project.edit("src/lib.rs", "tick_n(1)", "tick_n(0)");
    source.set_modified(modified).unwrap();
    let warm = check(&root, "kept", "0", 1, "BL105");
    assert_eq!(warm.built, ["app"]);
    assert_eq!(warm.result, check(&root, "cold", "0", 1, "BL105").result);
    project.write("src/lib.rs", &original);
    source.set_modified(modified).unwrap();
    let restored = check(&root, "kept", "0", 0, "result: pass");
    assert_eq!(restored.built, ["app"]);
    assert_eq!(restored.result, good.result);
}

#[test]
fn cache_recovers_from_a_target_compile_error() {
    let project = local("typo");
    let root = project.fixtures();
    let expected = check(&root, "kept", "0", 0, "Checking middle ");
    let good = project.edit("src/lib.rs", "middle::value()", "missing()");
    let cold = check(&root, "cold", "0", 2, "error[E0425]");
    let warm = check(&root, "kept", "0", 2, "error[E0425]");
    assert_eq!(warm.result, cold.result);
    assert_eq!(warm.built, ["app"]);
    project.write("src/lib.rs", &good);
    let fixed = check(&root, "kept", "0", 0, "result: pass");
    assert_eq!(fixed.result, expected.result);
    assert_eq!(fixed.built, ["app"]);
}

#[test]
fn cache_rebuilds_only_users_of_a_missing_or_shadowed_source() {
    let project = local("moved");
    let root = project.fixtures();
    project.write(
        "middle/src/lib.rs",
        "mod inner; pub fn value() -> u8 { inner::value() }",
    );
    let source = root.join("middle/src");
    let (file, directory) = (source.join("inner.rs"), source.join("inner/mod.rs"));
    fs::create_dir(source.join("inner")).unwrap();
    fs::write(&file, PLAIN).unwrap();
    // `..` in the setting must not change what is kept
    let kept = "src/../kept";
    let run = |status, reason| check(&root, kept, "0", status, reason);
    let users = ["app", "middle"];

    let first = run(0, "result: pass");
    assert_eq!(run(0, "result: pass").built, ["app"]);

    // a rename keeps the time stamp
    fs::rename(&file, &directory).unwrap();
    let moved = run(0, "result: pass");
    assert_eq!(moved.result, first.result);
    assert_eq!(moved.built, users);
    assert_eq!(run(0, "result: pass").built, ["app"]);

    // a failing crate ends its build early, so only the next good one shows what was kept.
    // a build reads only one of the two files, so the other one is in no list of inputs
    fs::write(&file, PLAIN).unwrap();
    run(2, "E0761");
    fs::remove_file(&file).unwrap();
    assert!(!run(0, "result: pass").built.contains(&"syn".to_owned()));

    let aside = root.join("aside.rs");
    fs::rename(&directory, &aside).unwrap();
    run(2, "E0583");
    fs::rename(&aside, &file).unwrap();
    let back = run(0, "result: pass");
    assert_eq!(back.result, first.result);
    assert!(!back.built.contains(&"syn".to_owned()));
    assert_eq!(run(0, "result: pass").built, ["app"]);

    fs::write(&directory, PLAIN).unwrap();
    run(2, "E0761");
    fs::remove_file(&directory).unwrap();
    assert!(!run(0, "result: pass").built.contains(&"syn".to_owned()));

    // anything but a missing file is not understood, so nothing is reused
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    let failed = run(2, "is a directory");
    fs::remove_dir(&file).unwrap();
    fs::write(&file, PLAIN).unwrap();
    let recovered = run(0, "result: pass");
    // `syn` can finish before the bad crate stops the build, and the next run may keep that new copy
    let mut rebuilt = failed.built.iter().chain(&recovered.built);
    assert!(rebuilt.any(|name| name == "syn"));
}

#[test]
fn a_terminal_and_a_pipe_share_dependencies_and_show_messages_in_order() {
    let project = local("terminal-messages");
    let root = project.fixtures();
    project.write("middle/src/lib.rs", &format!("fn idle() {{}}\n{PLAIN}"));
    let warning = "function `idle` is never used";
    let color = "\x1b[1m\x1b[33mwarning";

    let shown = check_on_terminal(&root, "kept", 0, warning);
    assert!(shown.text.contains(color), "{}", shown.text);
    let piped = check(&root, "kept", "0", 0, warning);
    assert!(!piped.text.contains('\x1b'), "{}", piped.text);
    assert_eq!(piped.built, ["app"]);
    let again = check_on_terminal(&root, "kept", 0, warning);
    assert!(again.text.contains(color), "{}", again.text);
    // Cargo writes a line in pieces, so on a terminal a message can split the line about `app`
    assert!(!plain(&again.text).contains("syn v"), "{}", again.text);

    project.edit("src/lib.rs", "middle::value()", "missing()");
    let piped = check(&root, "kept", "0", 2, "E0425");
    assert!(
        piped.text.find("cannot find function `missing`")
            < piped.text.find("could not compile `app`"),
        "{}",
        piped.text
    );
    let shown = check_on_terminal(&root, "kept", 2, "E0425");
    for text in [piped.text, plain(&shown.text)] {
        assert_eq!(text.matches("cannot find function `missing`").count(), 1);
        assert_eq!(text.matches(warning).count(), 1, "{text}");
    }
}
