//! Checks that the compiler rejects every way to leave a scope without its receipt, and misuse of an
//! obligation that it can see
//!
//! Each file in `tests/ui/linear/` is one program with two versions. The plain version must
//! compile. The `broken` feature switches on its counterexamples, and then the compiler must
//! report exactly the errors listed in [`CONTROLS`], each on a line that ends in `//~` and part of
//! the message or its label. Both versions share their imports and setup, so an unrelated mistake
//! cannot pass for a rejection

// its consumers use the default features, whatever this package is tested with
#![cfg(feature = "default")]

use std::{collections::BTreeSet, fmt::Write, fs, path::Path, process::Command};

use json::Json;

#[path = "linear_ui/json.rs"]
mod json;

const SOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ui/linear");

/// Shared adapter that is a module of every control, not a control itself
const SUPPORT: &str = "support";

/// Borrow checker errors about scope brands have no code, only a message
const LIFETIME: &str = "no code";

/// Every control with the codes of its errors in source order
///
/// Adding, removing or weakening a control must show up here
const CONTROLS: &[(&str, &[&str])] = &[
    ("brand_variance", &[LIFETIME, LIFETIME, LIFETIME, LIFETIME]),
    ("discard_drop", &["E0382", "E0308"]),
    ("discard_forget", &["E0382", "E0308"]),
    ("discard_manually_drop", &["E0382", "E0308"]),
    ("discard_wildcard", &["E0308", "E0382"]),
    ("diverging_scope", &["E0308"]),
    ("duty_misuse", &["E0382", "E0599", "E0616"]),
    ("early_err", &["E0308"]),
    ("early_ok", &["E0308"]),
    ("escaped_open", &["E0521"]),
    ("escaped_receipt", &["E0521"]),
    ("forged_handles", &["E0451", "E0451"]),
    (
        "handle_traits",
        &[
            "E0277", "E0277", "E0277", "E0277", "E0277", "E0277", "E0277", "E0277",
        ],
    ),
    ("missing_match_arm", &["E0308"]),
    ("outer_receipt", &[LIFETIME]),
    ("private_access", &["E0616", "E0616", "E0599"]),
    ("private_brand", &["E0603"]),
    ("question_mark", &["E0277"]),
    ("queue_ends", &["E0505", "E0499", "E0597"]),
    ("raw_owner", &["E0451"]),
    ("return_unit", &["E0308"]),
    ("second_terminal", &["E0382", "E0382", "E0382", "E0382"]),
    ("sibling_receipt", &["E0521", LIFETIME]),
    ("stored_without_recovery", &["E0382", "E0308", "E0308"]),
    ("swapped_handles", &["E0521"]),
    ("terminal_while_borrowed", &["E0505", "E0505"]),
    (
        "thread_transfer",
        &["E0277", "E0277", "E0277", "E0277", "E0277"],
    ),
    ("unfinished_question_mark", &["E0277", "E0277"]),
    ("unused_duty", &["unused_must_use", "unused_must_use"]),
    ("unused_outcome", &["unused_must_use", "unused_must_use"]),
];

/// An error the compiler reported at its primary location
#[derive(Debug)]
struct Rejection {
    line: usize,
    code: String,
    /// Main message followed by the label of the primary location
    text: String,
}

/// What one Cargo run reported about one control
#[derive(Debug, Default)]
struct Report {
    compiled: bool,
    rejections: Vec<Rejection>,
}

#[test]
fn inventory_lists_every_control_once() {
    let on_disk: BTreeSet<String> = fs::read_dir(SOURCES)
        .expect("the control directory exists")
        .map(|entry| entry.expect("the control directory is readable").path())
        .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
        .filter(|name| name != SUPPORT)
        .collect();
    let listed: BTreeSet<String> = CONTROLS
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();

    assert_eq!(on_disk, listed);
    assert_eq!(listed.len(), CONTROLS.len(), "a control is listed twice");
}

#[test]
fn siblings_compile_and_counterexamples_fail_as_intended() {
    let package = write_package();
    let mut problems = String::new();

    for (name, report) in check(&package, &[]) {
        if !report.compiled || !report.rejections.is_empty() {
            writeln!(problems, "{name}: the positive sibling failed: {report:#?}").unwrap();
        }
    }

    let mut rejected = 0;
    for ((name, report), (_, codes)) in check(&package, &["--features=broken"])
        .into_iter()
        .zip(CONTROLS)
    {
        match compare(name, codes, &report) {
            Ok(count) => rejected += count,
            Err(problem) => writeln!(problems, "{name}: {problem}\n{report:#?}").unwrap(),
        }
    }

    assert!(problems.is_empty(), "{problems}");

    let expected: usize = CONTROLS.iter().map(|(_, codes)| codes.len()).sum();
    assert_eq!(rejected, expected);
    println!("{} positive siblings compiled", CONTROLS.len());
    println!("{rejected} of {expected} counterexamples were rejected");
}

/// Counts the counterexamples of a broken control once every error is accounted for
fn compare(name: &str, codes: &[&str], report: &Report) -> Result<usize, String> {
    let source = fs::read_to_string(format!("{SOURCES}/{name}.rs")).map_err(|e| e.to_string())?;
    let expected: Vec<(usize, &str)> = source
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let (_, text) = line.split_once("//~ ")?;
            Some((index + 1, text))
        })
        .collect();

    if report.compiled {
        return Err("the broken version compiled".to_owned());
    }
    if codes.is_empty() || expected.len() != codes.len() {
        return Err(format!(
            "{} codes listed but {} lines annotated",
            codes.len(),
            expected.len()
        ));
    }

    // the compiler can report both directions of one lifetime mismatch, so a line can match twice
    let mut unmatched: Vec<&Rejection> = report.rejections.iter().collect();
    for ((line, text), code) in expected.iter().zip(codes) {
        let before = unmatched.len();
        unmatched.retain(|rejection| {
            rejection.line != *line || rejection.code != *code || !rejection.text.contains(text)
        });
        if unmatched.len() == before {
            return Err(format!("expected {code} on line {line} with `{text}`"));
        }
    }

    if unmatched.is_empty() {
        Ok(codes.len())
    } else {
        Err(format!("unexpected errors: {unmatched:#?}"))
    }
}

/// Writes an independent package with one binary for each control
fn write_package() -> String {
    let root = env!("CARGO_MANIFEST_DIR");
    // both profiles can run at the same time
    let package = if cfg!(debug_assertions) {
        concat!(env!("CARGO_TARGET_TMPDIR"), "/linear-ui-dev")
    } else {
        concat!(env!("CARGO_TARGET_TMPDIR"), "/linear-ui-release")
    };
    let mut manifest = format!(
        "[package]\n\
         name = \"linear-ui\"\n\
         version = \"0.0.0\"\n\
         edition = \"2024\"\n\
         publish = false\n\n\
         [features]\n\
         broken = []\n\n\
         [dependencies]\n\
         bloodlust = {{ path = {root:?} }}\n\n\
         [workspace]\n"
    );
    for (name, _) in CONTROLS {
        let path = Path::new(SOURCES).join(name).with_extension("rs");
        write!(manifest, "\n[[bin]]\nname = \"{name}\"\npath = {path:?}\n").unwrap();
    }

    fs::create_dir_all(package).expect("the package directory can be created");
    fs::write(format!("{package}/Cargo.toml"), manifest).expect("the manifest can be written");
    // the locked versions are already on disk, so the check needs no network
    fs::copy(
        format!("{root}/Cargo.lock"),
        format!("{package}/Cargo.lock"),
    )
    .expect("the lockfile can be copied");

    package.to_owned()
}

/// Checks every control and returns one report for each, in inventory order
fn check(package: &str, options: &[&str]) -> Vec<(&'static str, Report)> {
    let output = Command::new(env!("CARGO"))
        .args(["check", "--bins", "--keep-going", "--offline"])
        .arg("--message-format=json")
        .args(options)
        .current_dir(package)
        .env("CARGO_TARGET_DIR", format!("{package}/target"))
        .env("CARGO_BUILD_BUILD_DIR", format!("{package}/target"))
        // pass --verbose to rustc so long trait bounds stay expanded and deterministic
        .env("RUSTFLAGS", "--verbose")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .expect("cargo can be started");

    let stdout = String::from_utf8(output.stdout).expect("cargo messages are UTF-8");
    let mut reports: Vec<_> = CONTROLS
        .iter()
        .map(|(name, _)| (*name, Report::default()))
        .collect();
    for line in stdout.lines() {
        record(line, &mut reports)
            .unwrap_or_else(|problem| panic!("unusable cargo message: {problem}\n{line}"));
    }

    // a control without any message means that cargo stopped before it reached the compiler
    let silent: Vec<_> = reports
        .iter()
        .filter(|(_, report)| !report.compiled && report.rejections.is_empty())
        .map(|(name, _)| *name)
        .collect();
    assert!(
        silent.is_empty(),
        "cargo never checked {silent:?}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    for (_, report) in &mut reports {
        report.rejections.sort_by_key(|rejection| rejection.line);
    }

    reports
}

/// Adds one Cargo message to the control it belongs to
fn record(line: &str, reports: &mut [(&'static str, Report)]) -> Result<(), String> {
    let message = Json::parse(line)?;
    let reason = message.field("reason")?.text()?;
    if !matches!(reason, "compiler-artifact" | "compiler-message") {
        return Ok(());
    }

    let target = message.field("target")?.field("name")?.text()?;
    let Some((name, report)) = reports.iter_mut().find(|(name, _)| *name == target) else {
        return Ok(());
    };
    if reason == "compiler-artifact" {
        report.compiled = true;
        return Ok(());
    }

    let diagnostic = message.field("message")?;
    if !diagnostic.field("level")?.text()?.starts_with("error") {
        return Ok(());
    }

    let text = diagnostic.field("message")?.text()?;
    let spans = diagnostic.field("spans")?.items()?;
    if spans.is_empty() && text.starts_with("aborting due to") {
        return Ok(());
    }

    let mut primary = None;
    for span in spans {
        if span.field("is_primary")?.bool()? {
            primary = Some(span);
        }
    }
    let primary = primary.ok_or_else(|| format!("no location for `{text}`"))?;
    let file = primary.field("file_name")?.text()?;
    if !file.ends_with(&format!("/{name}.rs")) {
        return Err(format!("`{text}` is located in {file}"));
    }

    let code = match diagnostic.field("code")?.non_null() {
        Some(code) => code.field("code")?.text()?,
        None => LIFETIME,
    };
    let label = match primary.field("label")?.non_null() {
        Some(label) => label.text()?,
        None => "",
    };
    report.rejections.push(Rejection {
        line: primary.field("line_start")?.index()?,
        code: code.to_owned(),
        text: format!("{text}: {label}"),
    });

    Ok(())
}
