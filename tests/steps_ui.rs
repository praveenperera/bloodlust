//! Require each invalid operation to fail on its marked line after its sibling compiles

#![cfg(feature = "steps")]

use std::{fs, path::Path, process::Command};

#[test]
fn loans_cannot_be_duplicated_refilled_or_retained() {
    const SOURCE: &str = include_str!("ui/steps.rs");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let client = Path::new(env!("CARGO_TARGET_TMPDIR")).join(if cfg!(debug_assertions) {
        "steps-ui-dev"
    } else {
        "steps-ui-release"
    });
    fs::create_dir_all(client.join("src")).unwrap();
    fs::write(client.join("src/main.rs"), SOURCE).unwrap();
    fs::write(
        client.join("Cargo.toml"),
        format!(
            "[package]\nname = \"steps-ui\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\
             [features]\nbroken = []\n\
             [dependencies]\nbloodlust = {{ path = {root:?}, default-features = false, features = [\"steps\"] }}\n[workspace]\n"
        ),
    ).unwrap();
    fs::copy(root.join("Cargo.lock"), client.join("Cargo.lock")).unwrap();
    let mut check = Command::new(env!("CARGO"));
    check
        .current_dir(&client)
        .env("CARGO_TARGET_DIR", client.join("target"))
        .env("CARGO_BUILD_BUILD_DIR", client.join("target"))
        .args([
            "check",
            "--offline",
            "--color=never",
            "--message-format=short",
        ]);
    let valid = check.output().unwrap();
    assert!(valid.status.success(), "{valid:?}");

    let invalid = check.arg("--features=broken").output().unwrap();
    assert_eq!(invalid.status.code(), Some(101), "{invalid:?}");
    let stderr = String::from_utf8(invalid.stderr).unwrap();
    let mut errors: Vec<_> = stderr
        .lines()
        .filter(|line| line.contains(": error"))
        .collect();
    let mut count = 0;
    for (index, line) in SOURCE.lines().enumerate() {
        if let Some((_, code)) = line.split_once("//~ ") {
            let location = format!("src/main.rs:{}:", index + 1);
            let error = format!("error[{code}]");
            // a conflict between two borrows can report both on the same line
            let before = errors.len();
            errors.retain(|line| !(line.starts_with(&location) && line.contains(&error)));
            assert!(
                errors.len() < before,
                "expected {code} at {location}\n{stderr}"
            );
            count += 1;
        }
    }
    assert_eq!(count, 12);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}
