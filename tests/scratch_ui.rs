//! Compile each sibling, then require the marked lifetime error on the marked line

// its consumers use the default features, whatever this package is tested with
#![cfg(feature = "default")]

use std::{fs, path::Path, process::Command};

const CASES: &[(&str, &str)] = &[
    ("escape", include_str!("ui/scratch/escape.rs")),
    ("reset", include_str!("ui/scratch/reset.rs")),
    ("outer", include_str!("ui/scratch/outer.rs")),
    ("leak", include_str!("ui/scratch/leak.rs")),
];

#[test]
fn scratch_borrows_end_before_reset_or_drop() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let profile = if cfg!(debug_assertions) {
        "dev"
    } else {
        "release"
    };
    let client = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("scratch-ui-{profile}"));
    let bins = client.join("src/bin");
    fs::create_dir_all(&bins).unwrap();
    fs::write(
        client.join("Cargo.toml"),
        format!(
            "[package]\nname = \"scratch-ui\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\
             [features]\nbroken = []\n\
             [dependencies]\nbloodlust = {{ path = {root:?} }}\n[workspace]\n"
        ),
    ).unwrap();
    fs::copy(root.join("Cargo.lock"), client.join("Cargo.lock")).unwrap();
    for (name, source) in CASES {
        fs::write(bins.join(format!("{name}.rs")), source).unwrap();
    }
    let mut check = Command::new(env!("CARGO"));
    check
        .current_dir(&client)
        .env("CARGO_TARGET_DIR", client.join("target"))
        .env("CARGO_BUILD_BUILD_DIR", client.join("target"))
        .args([
            "check",
            "--bins",
            "--offline",
            "--keep-going",
            "--color=never",
            "--message-format=short",
        ]);
    let valid = check.output().unwrap();
    assert!(valid.status.success(), "{valid:?}");

    let broken = check.arg("--features=broken").output().unwrap();
    assert_eq!(broken.status.code(), Some(101), "{broken:?}");
    let stderr = String::from_utf8(broken.stderr).unwrap();
    let errors: Vec<_> = stderr
        .lines()
        .filter(|line| line.contains(": error"))
        .collect();
    assert_eq!(errors.len(), CASES.len(), "{stderr}");
    for (name, source) in CASES {
        let (line, message) = source
            .lines()
            .enumerate()
            .find_map(|(index, line)| Some((index + 1, line.split_once("//~ ")?.1)))
            .unwrap();
        let location = format!("src/bin/{name}.rs:{line}:");
        assert!(
            errors
                .iter()
                .any(|error| error.contains(&location) && error.contains(message)),
            "{name}: expected {message} at {location}\n{stderr}"
        );
    }
}
