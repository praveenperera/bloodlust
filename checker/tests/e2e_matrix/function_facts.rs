//! Check both walks of every reviewed fixture, including each member of a program

use std::{fs, path::Path};

use bloodlust_checker::{
    facts::{FactsReport, GapReason},
    graph::UnknownReason,
    policy::{ExpectationFile, TargetKind},
    quantities::Quantities,
    report::CheckReport,
};
use serde::Deserialize;

use super::harness::{Profile, TempDir, fixtures, source_command};

#[derive(Deserialize)]
#[serde(untagged)]
enum Inventory {
    One(ExpectationFile),
    Program { targets: Vec<ExpectationFile> },
}

fn inventories(directory: &Path, cases: &mut Vec<ExpectationFile>) {
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_str().unwrap();
        if entry.file_type().unwrap().is_dir() && name != "target" {
            inventories(&path, cases);
        } else if name.starts_with("expect") && name.ends_with(".json") {
            match serde_json::from_slice(&fs::read(&path).unwrap()).unwrap() {
                Inventory::One(case) => cases.push(case),
                Inventory::Program { targets } => cases.extend(targets),
            }
        }
    }
}

fn compare(temp: &TempDir, case: &ExpectationFile, profile: Profile) -> usize {
    let reviewed = temp.path("expect.json");
    fs::write(&reviewed, serde_json::to_vec(case).unwrap()).unwrap();
    let json = temp.path("result.json");
    let run = |command: &str| {
        let mut cmd = source_command();
        cmd.env("BLOODLUST_CACHE_DIR", temp.path("cache"))
            .arg(command)
            .args(["--package", case.package().as_str()])
            .arg("--manifest-path")
            .arg(fixtures().join("Cargo.toml"))
            .arg("--json")
            .arg(&json)
            .args(profile.args());
        match case.target().kind {
            TargetKind::Lib => cmd.arg("--lib"),
            TargetKind::Bin => cmd.args(["--bin", case.target().name.as_str()]),
        };
        let features = case
            .features()
            .iter()
            .map(|f| f.as_str())
            .collect::<Vec<_>>();
        if !features.is_empty() {
            cmd.arg("--features").arg(features.join(","));
        }
        if command == "check" {
            cmd.arg("--expect").arg(&reviewed);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success() || command == "check" && out.status.code() == Some(1),
            "{cmd:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::read(&json).unwrap()
    };
    let report: FactsReport = serde_json::from_slice(&run("facts")).unwrap();
    let CheckReport::Complete {
        report: checked, ..
    } = serde_json::from_slice(&run("check")).unwrap()
    else {
        panic!("missing verdict")
    };
    assert_eq!(checked.roots().len(), case.roots().len());
    assert_eq!(&report.build().target, case.target());
    assert_eq!(&report.build().features, case.features());
    assert_eq!(report.build().profile, checked.build().profile);
    let mut gaps = 0;
    for root in checked.roots() {
        let path = root.path();
        if root
            .inferred()
            .unknowns
            .iter()
            .any(|u| u.reason == UnknownReason::UnsupportedRoot)
        {
            let gap = report
                .gaps()
                .iter()
                .find(|g| {
                    g.key
                        .as_ref()
                        .is_some_and(|k| &k.path == path && k.is_definition())
                })
                .unwrap_or_else(|| panic!("no gap for {path}"));
            assert!(matches!(
                gap.reason,
                GapReason::UnsupportedForm | GapReason::Async
            ));
            gaps += 1;
            continue;
        }
        let body = report
            .bodies()
            .iter()
            .find(|b| &b.key.path == path && b.key.is_definition())
            .unwrap_or_else(|| panic!("missing {path}"));
        assert_eq!(root.inferred(), &body.inferred, "{path}");
        assert_eq!(root.scope(), &body.scope, "{path}");
        let Quantities::Checked { prefixes, .. } = root.bounds() else {
            panic!("{path}")
        };
        assert_eq!(prefixes.allocations, body.counts.allocations, "{path}");
        assert_eq!(prefixes.copies, body.counts.copies, "{path}");
    }
    gaps
}

#[test]
fn facts_match_every_reviewed_fixture_root() {
    let mut cases = Vec::new();
    inventories(&fixtures(), &mut cases);
    cases.sort_by_key(|case| case.roots().len());
    assert_eq!(
        cases.iter().map(|case| case.roots().len()).sum::<usize>(),
        712
    );
    let temp = TempDir::new("function-facts");
    for profile in [Profile::Dev, Profile::Release] {
        let mut gaps = 0;
        for case in &cases {
            if case.roots().is_empty() {
                continue;
            }
            eprintln!(
                "{profile:?} {} {} roots",
                case.package(),
                case.roots().len()
            );
            gaps += compare(&temp, case, profile);
        }
        assert_eq!(gaps, 1);
    }
}

#[test]
fn moving_anonymous_arguments_keeps_the_same_keys() {
    use super::harness::Consumer;
    use bloodlust_checker::facts::compare::{Cause, compare};
    let consumer = Consumer::new("moved");
    let code = r#"
        fn item() {}
        fn take<T>(_: T) {}
        fn run(f: impl FnOnce()) { f() }
        pub fn call() {
            run(|| item());
            take((Some(|| 42), [item], async { 1 }));
        }
    "#;
    let read = |source: &str| -> FactsReport {
        consumer.write("static-matrix/engine/src/lib.rs", source);
        let json = consumer.path("report.json");
        let out = consumer
            .command()
            .current_dir(consumer.fixtures())
            .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
            .args(["facts", "-p", "matrix-engine", "--lib", "--json"])
            .arg(&json)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&fs::read(json).unwrap()).unwrap()
    };
    let before = read(code);
    let added = read(&format!("// a comment\nfn unrelated() {{}}\n{code}"));
    let moved = read(&format!("{code}\nfn unrelated() {{}}"));
    let diff = compare(&before, &added).unwrap();
    assert_eq!(diff.changes.len(), 1, "{:?}", diff.changes);
    assert!(
        matches!(diff.changes.keys().next(),Some(Cause::Body(key)) if key.path.as_str()=="crate::unrelated")
    );
    assert_eq!(
        added.bodies().iter().map(|b| &b.key).collect::<Vec<_>>(),
        moved.bodies().iter().map(|b| &b.key).collect::<Vec<_>>()
    );
    let changes = compare(&added, &moved).unwrap();
    assert!(changes.changes.is_empty() && changes.assumptions.is_empty());
    let nested = before
        .bodies()
        .iter()
        .find(|b| b.key.path.as_str() == "crate::take<T>" && !b.key.arguments.is_empty())
        .unwrap();
    let ty = &nested.key.arguments[0];
    assert!(
        ty.contains("::item") && ty.contains("::call") && !ty.contains(".rs:"),
        "{ty}"
    );
}

#[test]
fn function_filters_show_the_work_and_keep_all_json() {
    use super::harness::Consumer;
    let consumer = Consumer::new("filters");
    consumer.write(
        "static-matrix/engine/src/lib.rs",
        r#"
        pub mod clock {
            pub fn run(f: impl FnOnce()) { f() }
            pub fn now() { run(|| { std::time::Instant::now(); }); }
            pub async fn future() {}
        }
        pub fn clockwise() {}
        unsafe fn raw() { std::thread::sleep(std::time::Duration::ZERO); }
        pub fn wait() { unsafe { raw() } }
        pub fn unknown(f: fn()) { f(); }
    "#,
    );
    let json = consumer.path("all.json");
    let run = |args: &[&str]| {
        consumer
            .command()
            .current_dir(consumer.fixtures())
            .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
            .args(["facts", "-p", "matrix-engine", "--lib"])
            .args(args)
            .arg("--json")
            .arg(&json)
            .output()
            .unwrap()
    };
    let output = |args: &[&str]| {
        let out = run(args);
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success(),
            "{text} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: FactsReport = serde_json::from_slice(&fs::read(&json).unwrap()).unwrap();
        (text, report)
    };
    let (summary, all) = output(&[]);
    assert_eq!(
        summary
            .lines()
            .filter(|line| line.starts_with("crate::"))
            .count(),
        5,
        "{summary}"
    );
    assert!(
        !summary.contains("closure#") && !summary.contains(" from "),
        "{summary}"
    );
    for (name, mark) in [
        ("clock::now", "variation"),
        ("wait", "wait"),
        ("unknown", "unknown"),
    ] {
        let line = summary
            .lines()
            .find(|l| l.starts_with(&format!("crate::{name} ")))
            .unwrap();
        assert!(line.split_once(' ').unwrap().1.contains(mark), "{line}");
        assert!(
            line.contains("allocations:") && line.contains("copies:") && line.contains("services:"),
            "{line}"
        );
    }
    let (details, filtered) = output(&["--function", "crate::clock", "--function=crate::wait"]);
    assert!(
        details.contains("crate::clock::now::{closure#0}")
            && details.contains("crate::clock::run<impl#0> ["),
        "{details}"
    );
    assert!(
        details.contains("gap: crate::clock::future")
            && details.contains(" through matrix_engine::raw"),
        "{details}"
    );
    assert!(!details.contains("crate::clockwise") && !details.contains("crate::unknown"));
    assert_eq!(all.bodies(), filtered.bodies());
    assert_eq!(all.gaps(), filtered.gaps());
    let (gap, _) = output(&["--function", "crate::clock::future"]);
    assert!(gap.contains("gap: crate::clock::future") && !gap.contains("crate::clock::run"));
    let missing = run(&["--function", "crate::wait", "--function", "crate::cloc"]);
    assert_eq!(missing.status.code(), Some(2));
    let CheckReport::ToolFailure { message, .. } =
        serde_json::from_slice(&fs::read(json).unwrap()).unwrap()
    else {
        panic!()
    };
    assert!(message.contains("crate::cloc"), "{message}");
}
