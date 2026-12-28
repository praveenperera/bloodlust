//! Cargo decides which binaries have their required features

use std::{fs, path::Path};

use serde_json::{Value, json};

use super::{COMMAND, Consumer, batch_command, binary, clean_command, reuse};

fn workspace(root: &Path) {
    for name in ["app", "helper", "other"] {
        let dir = root.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), "").unwrap();
        manifest(root, name, "");
    }
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver='3'\nmembers=['app','helper','other']\n",
    )
    .unwrap();
    fs::write(
        root.join("app/src/lib.rs"),
        "#[bloodlust::contract(effects())] pub fn fine() {}",
    )
    .unwrap();
    fs::write(
        root.join("app/src/tool.rs"),
        "#[bloodlust::contract(effects())] fn main() { let _ = std::time::Instant::now().elapsed(); }",
    )
    .unwrap();
}

fn manifest(root: &Path, name: &str, extra: &str) {
    fs::write(
        root.join(name).join("Cargo.toml"),
        format!("[package]\nname='{name}'\nversion='1.0.0'\nedition='2024'\n{extra}\n"),
    )
    .unwrap();
}

fn app(root: &Path, dependency: &str, gate: &str) {
    manifest(
        root,
        "app",
        &format!(
            "[features]\ncli=[]\n[dependencies]\nbloodlust={{path='../..'}}\n{dependency}\n[[bin]]\nname='tool'\npath='src/tool.rs'\nrequired-features=['{gate}']"
        ),
    );
    reuse::cargo(root, &["generate-lockfile"]);
}

fn save(root: &Path, review: &Value) {
    fs::write(
        root.join("review.json"),
        serde_json::to_vec(review).unwrap(),
    )
    .unwrap();
}

#[test]
fn dependency_features_select_the_same_contract_as_an_explicit_binary() {
    let project = Consumer::new("dependency-feature");
    let root = project.root.path("consumer/gates");
    workspace(&root);
    manifest(&root, "helper", "[features]\nx=[]");
    for name in ["helper", "renamed"] {
        app(
            &root,
            &format!("{name}={{package='helper',path='../helper',features=['x']}}"),
            &format!("{name}/x"),
        );
        let mut reference = None;
        for args in [
            &["-p", "app", "--lib", "--bin", "tool"][..],
            &["--workspace"],
        ] {
            let (mut review, _) = batch_command(&root, "inventory", args, 0);
            for _ in 0..2 {
                let (checked, text) = batch_command(&root, "check", args, 1);
                let tool = checked["targets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["target"]["name"] == "tool")
                    .unwrap();
                let finding = &tool["outcome"]["report"]["roots"][0]["findings"][0];
                assert_eq!(finding["code"], "BL101", "{text}");
                assert_eq!(finding["sources"], 2, "{finding}");
                assert_eq!(finding["omitted"], 0, "{finding}");
                assert_eq!(finding["witnesses"].as_array().unwrap().len(), 2);
                for method in ["now", "elapsed"] {
                    assert!(
                        text.contains(&format!("calls std::time::Instant::{method} at")),
                        "{text}"
                    );
                }
                assert_eq!(reference.get_or_insert_with(|| finding.clone()), finding);
            }
            review["targets"]
                .as_array_mut()
                .unwrap()
                .retain(|entry| entry["target"]["name"] != "tool");
            save(&root, &review);
            for _ in 0..2 {
                let (_, text) = batch_command(&root, "check", args, 2);
                assert!(text.contains("missing package `app`, bin `tool`"), "{text}");
            }
        }
    }
}

#[test]
fn only_cargo_can_activate_a_default_binary() {
    let project = Consumer::new("workspace-features");
    let root = project.root.path("consumer/gates");
    workspace(&root);
    for (section, args) in [
        ("dev-dependencies", &["--workspace"][..]),
        ("dependencies", &["-p", "app", "-p", "helper"]),
    ] {
        manifest(
            &root,
            "other",
            &format!("[{section}]\napp={{path='../app',features=['cli']}}"),
        );
        app(&root, "", "cli");
        let (mut review, text) = batch_command(&root, "inventory", args, 0);
        assert!(
            text.contains("bin `tool` because required features are disabled"),
            "{text}"
        );
        assert!(
            review["targets"]
                .as_array()
                .unwrap()
                .iter()
                .all(|entry| entry["target"]["name"] != "tool")
        );
        let binary = json!({"kind":"bin","name":"tool"});
        for _ in 0..2 {
            let (result, text) = batch_command(&root, "check", args, 0);
            assert!(
                text.contains("cargo skipped package `app`, bin `tool`"),
                "{text}"
            );
            assert_eq!(
                result["skipped"],
                json!([{"package":"app","target":binary,"reason":"required-features-disabled"}])
            );
        }
        review["targets"]
            .as_array_mut()
            .unwrap()
            .push(json!({"package":"app","target":binary,"features":[],"roots":[]}));
        save(&root, &review);
        for _ in 0..2 {
            let (result, _) = batch_command(&root, "check", args, 2);
            assert!(
                result["message"]
                    .as_str()
                    .unwrap()
                    .contains("skipped package `app`, bin `tool`"),
                "{result}"
            );
        }
    }
}

/// The version of its library matters only when Cargo builds the binary
#[test]
fn a_skipped_binary_can_use_another_release() {
    let project = Consumer::new("gated-release");
    let root = project.root.path("consumer/gates");
    workspace(&root);
    app(&root, "", "cli");
    let old = project.root.path("consumer/old");
    fs::create_dir_all(old.join("src")).unwrap();
    fs::write(old.join("src/lib.rs"), "").unwrap();
    fs::write(
        old.join("Cargo.toml"),
        "[package]\nname='bloodlust'\nversion='0.0.1'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    fs::remove_file(root.join("helper/src/lib.rs")).unwrap();
    fs::write(root.join("helper/src/main.rs"), "fn main() {}").unwrap();
    let helper = |default: &str| {
        manifest(
            &root,
            "helper",
            &format!(
                "[features]\ndefault=[{default}]\nx=[]\n[dependencies]\nbloodlust={{path='../../old'}}\n[[bin]]\nname='helper'\npath='src/main.rs'\nrequired-features=['x']"
            ),
        );
        reuse::cargo(&root, &["generate-lockfile"]);
    };

    helper("");
    batch_command(&root, "inventory", &["--workspace"], 0);
    let (result, text) = batch_command(&root, "check", &["--workspace"], 0);
    assert!(
        text.contains("cargo skipped package `helper`, bin `helper`"),
        "{text}"
    );
    let skipped = result["skipped"].as_array().unwrap();
    assert!(
        skipped.iter().any(|entry| entry["package"] == "helper"),
        "{result}"
    );

    helper("'x'");
    let (result, text) = batch_command(&root, "check", &["--workspace"], 2);
    let reason = "`helper` uses bloodlust 0.0.1, but bloodlust-checker is ";
    assert!(text.contains(reason), "{text}");
    let outcomes = result["targets"].as_array().unwrap();
    let failures = outcomes.iter().map(|target| &target["outcome"]);
    assert!(!outcomes.is_empty(), "{result}");
    for outcome in failures {
        assert_eq!(outcome["result"], "tool-failure", "{result}");
        let message = outcome["message"].as_str().unwrap();
        assert!(message.contains(reason), "{message}");
    }

    // without another target nobody asks Cargo, so an empty list would hide this binary
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers=['helper']\nresolver='3'\n",
    )
    .unwrap();
    reuse::cargo(&root, &["generate-lockfile"]);
    let output = clean_command(&binary(COMMAND))
        .current_dir(&root)
        .env("BLOODLUST_CACHE_DIR", project.root.path("consumer/cache"))
        .args(["inventory", "--manifest-path", "Cargo.toml", "--workspace"])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains(reason), "{text}");
    assert!(output.stdout.is_empty(), "a refused run printed contracts");
}
