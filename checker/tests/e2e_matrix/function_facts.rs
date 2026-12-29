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

#[test]
fn facts_compare_both_sides_and_protect_the_baseline() {
    use super::harness::Consumer;
    use std::os::unix::fs::symlink;
    let consumer = Consumer::new("against");
    let run = |args: &[&str]| {
        consumer
            .command()
            .current_dir(consumer.fixtures())
            .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
            .args(["facts", "-p", "matrix-engine", "--lib"])
            .args(args)
            .output()
            .unwrap()
    };
    let file = "static-matrix/engine/src/lib.rs";
    consumer.write(
        file,
        "fn leaf() { std::time::Instant::now(); }\npub fn top() { leaf() }",
    );
    assert!(run(&["--json", "old"]).status.success());
    let old = consumer.fixtures().join("old");
    let saved = fs::read(&old).unwrap();
    symlink("old", consumer.fixtures().join("link")).unwrap();
    fs::hard_link(&old, consumer.fixtures().join("hard")).unwrap();
    for alias in ["./old", "static-matrix/../old", "link", "hard"] {
        for extra in [&[][..], &["--against", "other"], &["--bad"]] {
            let mut args = vec!["--against=old", "--json", alias];
            args.extend(extra);
            let out = run(&args);
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert_eq!(fs::read(consumer.fixtures().join(alias)).unwrap(), saved);
        }
    }
    assert!(consumer.fixtures().join("link").is_symlink());
    consumer.write(
        file,
        "\n\nfn leaf() { std::thread::sleep(std::time::Duration::ZERO); }\npub fn top() { leaf() }",
    );
    let out = run(&["--against", "old", "--json", "new"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let changes = text.split_once("Changes since").unwrap().1;
    for (what, site) in [
        ("removed clock from", "lib.rs:1:"),
        ("added wait from", "lib.rs:3:"),
    ] {
        assert_eq!(changes.matches(what).count(), 1, "{changes}");
        let part = changes.split_once(what).unwrap().1;
        assert!(part.lines().next().unwrap().contains(site), "{part}");
        assert!(
            part.lines().nth(1).unwrap().contains("crate::leaf"),
            "{part}"
        );
        assert!(
            part.lines().nth(2).unwrap().contains("crate::top"),
            "{part}"
        );
    }
    let mut baseline: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    baseline["build"]["rules_version"] = 999.into();
    baseline["build"]["package"] = "other".into();
    consumer.write("old", &baseline.to_string());
    let mismatch = run(&["--against", "old", "--json", "current"]);
    assert_eq!(mismatch.status.code(), Some(2));
    let error = String::from_utf8(mismatch.stderr).unwrap();
    assert!(
        error.contains("judge again") && error.contains("Package") && error.contains("Rules"),
        "{error}"
    );
    let report: FactsReport =
        serde_json::from_slice(&fs::read(consumer.fixtures().join("current")).unwrap()).unwrap();
    assert!(report.bodies().iter().all(|b| b.inferred.may_wait));
    consumer.write(file, "compile_error!(\"broken\");");
    consumer.write("old", &format!("{} false", baseline));
    let bad = run(&["--against", "old"]);
    assert_eq!(bad.status.code(), Some(2));
    let error = String::from_utf8(bad.stderr).unwrap();
    assert!(
        error.contains("invalid baseline") && !error.contains("broken"),
        "{error}"
    );
    let failed = run(&["--against", "new", "--json", "current"]);
    assert_eq!(failed.status.code(), Some(2));
    assert!(!consumer.fixtures().join("current").exists());
}

#[test]
fn facts_require_keeps_the_selected_promises_across_edits() {
    use super::harness::Consumer;
    use std::os::unix::fs::symlink;
    let consumer = Consumer::new("require");
    let run = |args: &[&str]| {
        consumer
            .command()
            .current_dir(consumer.fixtures())
            .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
            .args(["facts", "-p", "matrix-engine", "--lib"])
            .args(args)
            .output()
            .unwrap()
    };
    let file = "static-matrix/engine/src/lib.rs";
    let code = "fn leaf() {}\nfn mid() { leaf() }\npub fn top() { mid() }\n\
        pub fn buffer() { drop(Box::new(7)); }\n\
        pub fn work(_f: fn()) {}\npub fn other() {}";
    consumer.write(file, code);
    let saved = run(&["--json", "old"]);
    assert!(saved.status.success(), "{saved:?}");
    let keep = r#"{"schema":1,"keep":[
        {"function":"crate::top","facts":["allocation","services","waiting","variation"]},
        {"function":"crate::buffer","facts":["allocation-bound"]},
        {"function":"crate::work","facts":["copies","services"]}
    ]}"#;
    let args = [
        "--against",
        "old",
        "--require",
        "keep",
        "--json",
        "new",
        "--function",
        "crate::top",
    ];
    consumer.write(file, "compile_error!(\"broken\");");
    for bad in [format!("{keep} true"), keep.replace("top", "missing")] {
        consumer.write("keep", &bad);
        let out = run(&args);
        let error = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(
            error.contains("invalid fact selection") && !error.contains("broken"),
            "{error}"
        );
    }
    consumer.write("keep", keep);
    symlink("keep", consumer.fixtures().join("alias")).unwrap();
    let missing = run(&["--require=keep"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--against"));
    for path in ["keep", "alias"] {
        let out = run(&["--against", "old", "--require=keep", "--json", path]);
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            fs::read_to_string(consumer.fixtures().join(path)).unwrap(),
            keep
        );
    }
    let check = |edited: &str, status| {
        consumer.write(file, edited);
        let out = run(&args);
        assert_eq!(out.status.code(), Some(status), "{edited} {out:?}");
        let report: FactsReport =
            serde_json::from_slice(&fs::read(consumer.fixtures().join("new")).unwrap()).unwrap();
        assert!(report.bodies().len() >= 5);
        String::from_utf8(out.stdout)
            .unwrap()
            .split_once("Changes since")
            .unwrap()
            .1
            .to_owned()
    };
    for (from, to, loss, cause) in [
        (
            "leaf() {}",
            "leaf() { drop(Box::new(7)); }",
            "top: added allocation",
            "added allocation from",
        ),
        (
            "_f: fn()) {}",
            "_f: fn()) { let mut x = [0u8]; x.copy_from_slice(&[1]); }",
            "work: copy bound 0 to 1",
            "added copy from",
        ),
        (
            "leaf() {}",
            "leaf() { let _ = std::time::Instant::now(); }",
            "top: added clock",
            "added clock from",
        ),
        (
            "Box::new(7)",
            "(Box::new(7), Box::new(8))",
            "buffer: allocation bound 1 to 2",
            "added allocation from",
        ),
        (
            "leaf() {}",
            "leaf() { std::thread::sleep(std::time::Duration::ZERO); }",
            "top: added wait",
            "added wait from",
        ),
        (
            "_f: fn()) {}",
            "_f: fn()) { _f() }",
            "work: added unknown",
            "function-pointer",
        ),
        (
            "pub fn top() { mid() }",
            "",
            "top: gone",
            "Rename candidates: none",
        ),
        (
            "fn top",
            "fn renamed",
            "top: gone",
            "Rename candidates: crate::renamed",
        ),
        (
            "pub fn top",
            "pub async fn top",
            "top: now a gap (async)",
            "lib.rs:3:",
        ),
    ] {
        assert_eq!(code.matches(from).count(), 1);
        let text = check(&code.replace(from, to), 1);
        assert!(
            text.contains(&format!("lost crate::{loss}")) && text.contains(cause),
            "{text}"
        );
        if loss.starts_with("top: added") {
            assert_eq!(text.matches(cause).count(), 1, "{text}");
            assert!(
                text.contains("crate::leaf") && text.contains("crate::mid"),
                "{text}"
            );
        }
    }
    for edited in [
        format!("\n\n{code}"),
        format!("{code}\npub fn added() {{}}"),
        code.replace("other() {}", "other() { std::process::abort() }"),
    ] {
        let text = check(&edited, 0);
        assert!(text.contains("All selected facts kept"), "{text}");
        if edited.contains("abort") {
            assert!(
                text.contains("added assumption: process-termination"),
                "{text}"
            );
        }
    }
}

#[test]
fn facts_suggestions_pass_when_pasted_on_the_fixture() {
    use super::harness::Consumer;
    use bloodlust_checker::{facts::suggest::suggest, report::Verdict};
    use std::collections::BTreeMap;

    let consumer = Consumer::new("suggest");
    let file = "clock-control/src/lib.rs";
    let clock = fs::read_to_string(consumer.fixtures().join(file)).unwrap();
    let mut code = clock
        .lines()
        .filter(|line| !line.starts_with("#[bl::contract") && !line.starts_with("pub mod "))
        .collect::<Vec<_>>()
        .join("\n");
    code.push_str(
        r#"
        extern crate bl as bloodlust;
        #[bloodlust::contract(effects())]
        pub fn annotated() {}
        pub fn boxed(n: usize) -> Box<usize> { Box::new(n) }
        pub fn sleep() { std::thread::sleep(std::time::Duration::from_millis(1)); }
        pub fn exists(path: &std::path::Path) -> bool { path.exists() }
        pub fn leaf() { let _ = b"abc".to_vec(); }
        pub fn generic<T: FnOnce()>(f: T) { f() }
        pub fn hidden(f: fn()) { f() }
        #[bloodlust::contract(requires(n < 10))]
        #[requires_fn(small)]
        pub fn guarded(n: u32) -> u32 { n + 1 }
        #[derive(Clone, PartialEq)]
        pub struct Point { pub x: u32 }
        macro_rules! make { ($n:ident) => { pub fn $n() -> u8 { 3 } } }
        make!(made);
    "#,
    );
    consumer.write(file, &code);
    let run = |command: &str, args: &[&str]| {
        let out = consumer
            .command()
            .current_dir(consumer.fixtures())
            .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
            .args([
                command,
                "--manifest-path",
                "Cargo.toml",
                "-p",
                "clock-control",
                "--lib",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let text = run("facts", &["--json", "facts", "--suggest"]);
    let facts: FactsReport =
        serde_json::from_slice(&fs::read(consumer.fixtures().join("facts")).unwrap()).unwrap();
    assert_eq!(
        fs::read_to_string(consumer.fixtures().join(file)).unwrap(),
        code
    );
    assert!(
        text.contains(
            "Confirmed: 13. Skipped with a contract: 2. Skipped in generated code: 4.\nassumes: "
        ) && text.contains("unseen-waits, unlisted-variation"),
        "{text}"
    );
    assert!(
        text.contains("No suggestion for crate::hidden: unknown services"),
        "{text}"
    );
    assert!(
        !text.contains("Suggestion defect") && !text.contains("Confirmed for crate::annotated")
    );
    for part in [
        "budget(allocations = 1, copies = 1)",
        "Omitted no_block: can wait",
        "Omitted deterministic: can vary",
        "Depend on the caller: effects",
        "Omitted copies: unknown count",
    ] {
        assert!(text.contains(part), "{text}");
    }
    let filtered = run(
        "facts",
        &[
            "--suggest",
            "--function",
            "crate::sample",
            "--function",
            "crate::annotated",
        ],
    );
    assert!(
        filtered.contains("Confirmed for crate::sample<C> at clock-control/src/lib.rs:")
            && filtered.contains("Confirmed: 1. Skipped with a contract: 1."),
        "{filtered}"
    );
    assert_eq!(filtered.matches("#[bloodlust::contract(").count(), 1);
    let lines = text.lines().collect::<Vec<_>>();
    let attrs: BTreeMap<_, _> = lines
        .windows(2)
        .filter_map(|pair| {
            pair[0]
                .strip_prefix("Confirmed for ")
                .and_then(|line| line.rsplit_once(" at "))
                .map(|(path, _)| (path, pair[1]))
        })
        .collect();
    assert_eq!(attrs.len(), 13);
    assert!(
        attrs["crate::exists"].contains("effects(fs)")
            && !attrs["crate::exists"].contains("no_block")
    );
    assert!(text.contains("No suggestion for crate::sleep: unknown services (opaque-dependency)"));
    let mut insert = BTreeMap::new();
    for body in facts.bodies().iter().filter(|b| b.key.is_definition()) {
        if let Some(attribute) = attrs.get(body.key.path.as_str()) {
            let line = body.source.as_ref().unwrap().line.get() as usize;
            assert!(insert.insert(line, *attribute).is_none());
        }
    }
    let mut pasted = String::new();
    for (i, line) in code.lines().enumerate() {
        if let Some(attr) = insert.get(&(i + 1)) {
            pasted.push_str(attr);
            pasted.push('\n');
        }
        pasted.push_str(line);
        pasted.push('\n');
    }
    consumer.write(file, &pasted);
    run("inventory", &["--out", "expected"]);
    run("check", &["--expect", "expected", "--json", "result"]);
    let CheckReport::Complete { report, .. } =
        serde_json::from_slice(&fs::read(consumer.fixtures().join("result")).unwrap()).unwrap()
    else {
        panic!("no judgment")
    };
    assert_eq!(report.roots().len(), 15);
    assert_eq!(report.verdict(), Verdict::Pass);
    let mut passed = 0;
    for proposal in suggest(&facts).flatten() {
        if let Some(attr) = attrs.get(proposal.path().as_str()) {
            assert_eq!(proposal.attribute(), *attr);
            proposal.confirm(&report).unwrap();
            passed += 1;
        }
    }
    assert_eq!(passed, 13);
}
