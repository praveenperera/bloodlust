//! Compile the same client with the workspace outside and inside the block

use std::{fs, path::Path, process::Command};

#[test]
fn a_word_cannot_outlive_its_workspace() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    // both profiles can run at the same time
    let profile = if cfg!(debug_assertions) {
        "dev"
    } else {
        "release"
    };
    let client = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("scratch-client-{profile}"));
    fs::create_dir_all(client.join("src")).unwrap();
    fs::write(
        client.join("Cargo.toml"),
        format!(
            "[package]\nname = \"scratch-client\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\
             [features]\nbroken = []\n\
             [dependencies]\nscratch-memory = {{ path = {package:?} }}\n[workspace]\n"
        ),
    )
    .unwrap();
    fs::copy(package.join("../Cargo.lock"), client.join("Cargo.lock")).unwrap();
    let source = include_str!("ui/escape.rs");
    fs::write(client.join("src/main.rs"), source).unwrap();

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

    let broken = check.arg("--features=broken").output().unwrap();
    assert_eq!(broken.status.code(), Some(101), "{broken:?}");
    let stderr = String::from_utf8(broken.stderr).unwrap();
    let (index, expected) = source
        .lines()
        .enumerate()
        .find_map(|(index, line)| Some((index, line.split_once("//~ ")?.1)))
        .unwrap();
    let errors: Vec<_> = stderr
        .lines()
        .filter(|line| line.contains(": error"))
        .collect();
    assert_eq!(errors.len(), 1, "{stderr}");
    assert!(
        errors[0].contains(&format!("src/main.rs:{}:", index + 1)),
        "{stderr}"
    );
    assert!(
        errors[0].contains(&format!("error[E0597]: {expected}")),
        "{stderr}"
    );
}
