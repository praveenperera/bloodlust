//! Compare the result after a change with the result of an empty build

use std::{fs, path::Path};

use super::{COMMAND, Consumer, clean_command, pinned_cargo};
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

fn check(root: &Path, cache: &str, level: &str, status: i32, reason: &str) -> Value {
    let output = clean_command(Path::new(COMMAND))
        .current_dir(root)
        .env("BLOODLUST_CACHE_DIR", root.join(cache))
        .env("CARGO_PROFILE_DEV_OPT_LEVEL", level)
        .args([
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
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(status), "{stderr}");
    assert!(stderr.contains(reason), "{stderr}");
    if reason == "Checking middle " && status == 1 {
        assert!(!stderr.contains("Checking bloodlust "), "{stderr}");
        assert!(!stderr.contains("Checking other "), "{stderr}");
    }
    if reason == "Checking app " {
        let builds = stderr
            .lines()
            .filter(|line| {
                matches!(
                    line.split_whitespace().next(),
                    Some("Checking" | "Compiling")
                )
            })
            .count();
        assert_eq!(builds, 1, "{stderr}");
    }
    let mut result: Value =
        serde_json::from_slice(&fs::read(root.join("result.json")).unwrap()).unwrap();
    if let Some(report) = result.get_mut("report") {
        report.as_object_mut().unwrap().remove("run_id").unwrap();
    }
    result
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
    project.write("review.json", r#"{"schema":1,"package":"app","target":{"kind":"lib","name":"app"},"features":[],"roots":[{"path":"crate::read","effects":[],"allocation":{"kind":"unlimited"}}]}"#);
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
    cargo(&root, &["generate-lockfile"]);
    cargo(&root, &["vendor", "--locked"]);
    fs::create_dir_all(root.join(".cargo")).unwrap();
    project.write(
        ".cargo/config.toml",
        "[source.crates-io]\nreplace-with='vendored'\n[source.vendored]\ndirectory='vendor'\n",
    );
    add_middle(&project, "vendor/middle");
    project.edit("Cargo.toml", "[dependencies]", "[dependencies]\nmiddle='1'");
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
        project.write("vendor/middle/src/lib.rs", CLOCK);
        let cold = check(&root, &format!("cold-{index}"), "0", status, reason);
        assert_eq!(check(&root, &cache, "0", status, reason), cold);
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
    project.write("middle/code.txt", CLOCK);
    let cold = check(&root, "cold", "0", 1, "BL101");
    assert_eq!(check(&root, "kept", "0", 1, "Checking middle "), cold);
}

#[test]
fn cache_keeps_inputs_for_earlier_profile_overrides() {
    let project = local("profile-change");
    let root = project.fixtures();
    check(&root, "kept", "0", 0, "result: pass");
    check(&root, "kept", "1", 0, "result: pass");
    let source = fs::File::open(root.join("middle/src/lib.rs")).unwrap();
    let modified = source.metadata().unwrap().modified().unwrap();
    project.write("middle/src/lib.rs", CLOCK);
    source.set_modified(modified).unwrap();
    let cold = check(&root, "cold", "0", 1, "BL101");
    assert_eq!(check(&root, "kept", "0", 1, "BL101"), cold);
}

#[test]
fn cache_recovers_from_a_target_compile_error() {
    let project = local("typo");
    let root = project.fixtures();
    let expected = check(&root, "kept", "0", 0, "Checking middle ");
    let good = project.edit("src/lib.rs", "middle::value()", "missing()");
    let cold = check(&root, "cold", "0", 2, "error[E0425]");
    assert_eq!(check(&root, "kept", "0", 2, "error[E0425]"), cold);
    project.write("src/lib.rs", &good);
    assert_eq!(check(&root, "kept", "0", 0, "Checking app "), expected);
}
