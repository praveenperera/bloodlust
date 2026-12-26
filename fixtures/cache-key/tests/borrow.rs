//! Compiles clients that keep a key too long, next to clients that do not

use std::{fs, path::Path, process::Command};

const CLIENTS: [(&str, &str, &str); 2] = [
    ("escape", "E0597", include_str!("ui/escape.rs")),
    ("reset", "E0502", include_str!("ui/reset.rs")),
];

#[test]
fn a_key_cannot_outlive_its_space_or_a_reset() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    // both profiles can run at the same time
    let profile = if cfg!(debug_assertions) {
        "dev"
    } else {
        "release"
    };
    let client = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cache-key-client-{profile}"));
    fs::create_dir_all(client.join("src/bin")).unwrap();
    let library = package.join("../..");
    fs::write(
        client.join("Cargo.toml"),
        format!(
            "[package]\nname = \"cache-key-client\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\
             [features]\nbroken = []\n\
             [dependencies]\nbloodlust = {{ path = {library:?} }}\ncache-key = {{ path = {package:?} }}\n[workspace]\n"
        ),
    )
    .unwrap();
    fs::copy(package.join("../Cargo.lock"), client.join("Cargo.lock")).unwrap();
    for (name, _, source) in CLIENTS {
        fs::write(client.join(format!("src/bin/{name}.rs")), source).unwrap();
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
    let errors = stderr
        .lines()
        .filter(|line| line.contains(": error"))
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), CLIENTS.len(), "{stderr}");
    for (name, code, source) in CLIENTS {
        let (number, message) = source
            .lines()
            .enumerate()
            .find_map(|(index, line)| Some((index + 1, line.split_once("//~ ")?.1)))
            .unwrap();
        let place = format!("src/bin/{name}.rs:{number}:");
        let expected = format!("error[{code}]: {message}");
        assert!(
            errors
                .iter()
                .any(|error| error.contains(&place) && error.contains(&expected)),
            "{name}: expected {expected} at {place}\n{stderr}"
        );
    }
}
