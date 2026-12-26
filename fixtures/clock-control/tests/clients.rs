//! Uses the crate from outside, where the host clock can be borrowed but never constructed

use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

use clock_control::{ambient, fixed, forbidden, permitted, with_host_clock};
use serde_json::Value;

/// Shared by every client, so that only the last expression differs
const PRELUDE: &str = "\
#![allow(unused_imports)]
use std::time::Instant;
use clock_control::{HostClock, sample, with_host_clock};
fn main() {
    let _ticks: u64 = ";

/// Line of [`PRELUDE`] that ends with the varying expression
const EXPRESSION_LINE: u64 = 5;

#[test]
fn stable_rust_runs_every_root() {
    assert_eq!(fixed(), 42);
    // these break their contracts, which only the separate check can tell
    assert_eq!(with_host_clock(forbidden), 0);
    assert!(ambient().elapsed().as_secs() < 60);
    assert_eq!(with_host_clock(permitted), 0);
}

#[test]
fn a_client_can_borrow_the_host_clock() {
    let output = check("borrow", "with_host_clock(|clock| sample(clock));");
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn a_client_cannot_construct_the_host_clock() {
    for (name, expression, code) in [
        ("field", "sample(&HostClock(Instant::now()));", "E0423"),
        ("function", "sample(&HostClock::start());", "E0624"),
    ] {
        let output = check(name, expression);
        assert_eq!(output.status.code(), Some(101), "{name}: {output:?}");
        assert_eq!(
            errors(&output),
            [(code.to_owned(), EXPRESSION_LINE)],
            "{name}"
        );
    }
}

/// Checks an independent package that depends on this one
fn check(name: &str, expression: &str) -> Output {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    // both profiles can run at the same time
    let profile = if cfg!(debug_assertions) {
        "dev"
    } else {
        "release"
    };
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("clock-client-{profile}-{name}"));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname = \"clock-client-{name}\"\nedition = \"2024\"\n\
            [dependencies]\nclock-control = {{ path = {package:?} }}\n[workspace]\n"
        ),
    )
    .unwrap();
    fs::copy(package.join("../Cargo.lock"), root.join("Cargo.lock")).unwrap();
    fs::write(
        root.join("src/main.rs"),
        format!("{PRELUDE}{expression}\n}}\n"),
    )
    .unwrap();

    Command::new(env!("CARGO"))
        .args(["check", "--offline", "--message-format=json"])
        .current_dir(&root)
        .env("CARGO_TARGET_DIR", root.join("target"))
        .output()
        .unwrap()
}

/// Returns the code and line of every compiler error that has one
fn errors(output: &Output) -> Vec<(String, u64)> {
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["message"]["level"] == "error")
        .filter_map(|line| {
            let message = &line["message"];
            let code = message["code"]["code"].as_str()?.to_owned();
            Some((code, message["spans"][0]["line_start"].as_u64()?))
        })
        .collect()
}
