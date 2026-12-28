//! The crate-wide check for values that must be finished, from the manifest to the exit status

use bloodlust_checker::report::ObligationOutcome;

use super::{
    CHECKER_VERSION, EXPECT, Edit, INVENTORY, PACKAGE_ID, Setup, Value, Verdict, from_str, fs,
    json, review,
};

const DUTY: &str = "bloodlust::linear::Duty";
const HANDLE: &str = "std::thread::JoinHandle";
const WRITER: &str = "std::io::BufWriter";

fn obligations(watch: &[&str], findings: &[Value]) -> Value {
    json!({
        "must_finish": watch,
        "functions": 7,
        "owners": 2,
        "findings": findings,
        "open": [],
        "outcome": if findings.is_empty() { "pass" } else { "fail" },
    })
}

fn lost(code: &str, reason: Value) -> Value {
    json!({
        "subject": DUTY,
        "code": code,
        "reason": reason,
        "function": "crate::send",
        "site": {"file": "src/main.rs", "line": 13, "column": 17},
        "operation": "drop of bloodlust::linear::Duty",
        "origin": {"file": "src/main.rs", "line": 9, "column": 5},
        "callers": ["crate::main"],
        "steps": ["core::ptr::drop_in_place::<crate::Upload>"],
    })
}

/// Setup whose reviewed file and report agree about the crate-wide check
fn watching(name: &str, findings: &[Value]) -> Setup {
    let mut setup = Setup::new(name);
    setup.expect["must_finish"] = json!([DUTY]);
    setup.report["obligations"] = obligations(&[DUTY], findings);
    if !findings.is_empty() {
        setup.report["verdict"] = json!("fail");
    }

    setup
}

/// Asks for library types in the manifest
fn request(setup: &mut Setup, types: &[&str]) {
    setup.metadata["packages"][0]["metadata"] = json!({"bloodlust": {"must-finish": types}});
}

#[track_caller]
fn assert_lines(text: &str, lines: &[&str]) {
    for line in lines {
        assert!(text.contains(line), "`{line}` not in:\n{text}");
    }
}

#[test]
fn a_crate_that_finishes_everything_passes() {
    let outcome = watching("duty-pass", &[]).check();
    let report = outcome.complete(0);
    let result = report.obligations().unwrap();
    assert_eq!(result.outcome(), ObligationOutcome::Pass);
    assert_eq!((result.functions(), result.owners()), (7, 2));
    assert_lines(
        &outcome.stderr,
        &[
            "pass whole crate, must finish: bloodlust::linear::Duty",
            "in 2 of 7 functions that hold one",
            "result: pass, all 3 contracts hold, every value is finished",
        ],
    );

    // nothing about the check appears for a crate that has no use for it
    let quiet = Setup::new("duty-absent").check();
    assert!(quiet.complete(0).obligations().is_none());
    assert!(!quiet.stderr.contains("whole crate"), "{}", quiet.stderr);
    assert!(!quiet.result.contains("obligations"), "{}", quiet.result);
}

#[test]
fn a_lost_value_and_a_gap_fail_although_every_contract_holds() {
    let cases = [
        ("BL103", json!("dropped"), "can drop an unfinished value"),
        (
            "BL103",
            json!({"escaped": "shared-ownership"}),
            "gives an unfinished value away",
        ),
        (
            "BL201",
            json!({"unknown": "raw-ffi"}),
            "cannot be followed, because of `raw-ffi`",
        ),
        (
            "BL202",
            json!({"unknown": "coroutine"}),
            "cannot be followed, because of `coroutine`",
        ),
    ];
    for (index, (code, reason, words)) in cases.into_iter().enumerate() {
        let setup = watching(&format!("duty-lost-{index}"), &[lost(code, reason)]);
        let outcome = setup.check();
        let report = outcome.complete(1);
        assert_eq!(report.verdict(), Verdict::Fail);
        let result = report.obligations().unwrap();
        assert_eq!(result.outcome(), ObligationOutcome::Fail);
        assert_eq!(result.findings()[0].reason.code().as_str(), code);
        assert_lines(
            &outcome.stderr,
            &[
                "FAIL whole crate",
                &format!("  {code}: crate::send "),
                words,
                "at src/main.rs:13:17",
                "created or received at src/main.rs:9:5",
                "crate::main",
                "help: ",
                "result: fail, all 3 contracts hold, 1 place can lose a value",
            ],
        );
    }
}

#[test]
fn a_changed_request_is_an_inventory_mismatch() {
    let mut gone = watching("duty-request-gone", &[]);
    gone.report.as_object_mut().unwrap().remove("obligations");

    let mut new = watching("duty-request-new", &[]);
    new.expect.as_object_mut().unwrap().remove("must_finish");

    let mut other = watching("duty-request-other", &[]);
    request(&mut other, &[HANDLE]);
    other.report["obligations"] = obligations(&[DUTY, HANDLE], &[]);

    // a loss must not hide that the request changed
    let mut lossy = watching("duty-request-lossy", &[lost("BL103", json!("dropped"))]);
    lossy.expect["must_finish"] = json!([HANDLE]);

    for (setup, reviewed, found) in [
        (gone, DUTY, "nothing"),
        (new, "nothing", DUTY),
        (
            other,
            DUTY,
            "bloodlust::linear::Duty, std::thread::JoinHandle",
        ),
        (lossy, HANDLE, DUTY),
    ] {
        let outcome = setup.check();
        let mismatches = outcome.mismatches();
        assert_eq!(mismatches.len(), 1, "{mismatches:?}");
        assert_eq!(mismatches[0].code().as_str(), "BL304");
        assert_lines(
            &outcome.stderr,
            &[
                &format!("  reviewed: {reviewed}\n"),
                &format!("  found:    {found}\n"),
                "result: not judged",
            ],
        );
    }
}

#[test]
fn a_request_without_any_owner_is_never_a_pass() {
    let nothing = |setup: &mut Setup| {
        request(setup, &[HANDLE]);
        setup.report["obligations"] = json!({
            "must_finish": [HANDLE], "functions": 7, "owners": 0, "findings": [], "open": [],
            "outcome": "no-owner",
        });
        setup.expect["must_finish"] = json!([HANDLE]);
    };
    // the contracts still say something
    let mut contracts = Setup::new("duty-no-owner");
    nothing(&mut contracts);
    let outcome = contracts.check();
    outcome.complete(0);
    assert_lines(
        &outcome.stderr,
        &[
            "NOT JUDGED whole crate, must finish: std::thread::JoinHandle",
            "result: pass, all 3 contracts hold, no value to finish",
        ],
    );

    let mut alone = Setup::new("duty-no-owner-alone");
    nothing(&mut alone);
    alone.report["roots"] = json!([]);
    alone.report["stats"]["roots"] = json!(0);
    alone.expect["roots"] = json!([]);
    let outcome = alone.check();
    outcome.complete(2);
    assert_lines(
        &outcome.stderr,
        &["result: nothing was judged, no contracts, no value to finish"],
    );
}

/// Leaves only conditions, which nothing but the running program checks
fn keep_conditions_only(setup: &mut Setup) {
    let conditions = json!({
        "effects": null, "allocation": {"kind": "unlimited"},
        "clauses": [{"kind": "requires", "text": "n > 0"}],
    });
    for root in setup.expect["roots"].as_array_mut().unwrap() {
        root.as_object_mut()
            .unwrap()
            .extend(conditions.as_object().unwrap().clone());
    }
    for root in setup.report["roots"].as_array_mut().unwrap() {
        root["declared"] = conditions.clone();
        root["checks"] = json!([
            {"clause": "requires", "evidence": "run-time", "outcome": "not-run"},
        ]);
        root["verdict"] = json!("run-time-only");
    }
}

#[test]
fn run_time_conditions_leave_the_verdict_to_the_crate_wide_check() {
    let mut kept = watching("duty-conditions-pass", &[]);
    keep_conditions_only(&mut kept);
    let outcome = kept.check();
    assert_eq!(outcome.complete(0).verdict(), Verdict::Pass);
    assert_lines(
        &outcome.stderr,
        &[
            "result: pass in the source, no source checks requested, run-time checks not run, every value is finished",
        ],
    );

    let mut lossy = watching("duty-conditions-lost", &[lost("BL103", json!("dropped"))]);
    keep_conditions_only(&mut lossy);
    let outcome = lossy.check();
    assert_eq!(outcome.complete(1).verdict(), Verdict::Fail);
    assert_lines(
        &outcome.stderr,
        &[
            "result: fail, no source checks requested, run-time checks not run, 1 place can lose a value",
        ],
    );

    // nobody holds such a value, so neither part judged anything
    let unjudged = |name, verdict| {
        let mut setup = watching(name, &[]);
        keep_conditions_only(&mut setup);
        setup.report["obligations"]["owners"] = json!(0);
        setup.report["obligations"]["outcome"] = json!("no-owner");
        setup.report["verdict"] = json!(verdict);
        setup
    };
    let outcome = unjudged("duty-conditions-nothing", "run-time-only").check();
    assert_eq!(outcome.complete(2).verdict(), Verdict::RunTimeOnly);
    assert_lines(&outcome.stderr, &["result: nothing was judged"]);

    // a stored pass cannot claim more than that
    unjudged("duty-conditions-forged", "pass")
        .check()
        .tool_failure("invalid");
}

#[test]
fn contradictions_in_a_report_are_refused() {
    let cases: [Edit<Value>; 6] = [
        (
            "duty-subject",
            |v| v["obligations"]["findings"][0]["subject"] = json!(HANDLE),
            "invalid",
        ),
        (
            "duty-outcome",
            |v| v["obligations"]["outcome"] = json!("pass"),
            "invalid",
        ),
        (
            "duty-code",
            |v| v["obligations"]["findings"][0]["code"] = json!("BL201"),
            "invalid",
        ),
        ("duty-verdict", |v| v["verdict"] = json!("pass"), "invalid"),
        ("duty-null", |v| v["obligations"] = json!(null), "invalid"),
        (
            "duty-watch",
            |v| v["obligations"]["must_finish"] = json!([]),
            "invalid",
        ),
    ];
    for (name, edit, reason) in cases {
        let mut setup = watching(name, &[lost("BL103", json!("dropped"))]);
        edit(&mut setup.report);
        setup.check().tool_failure(reason);
    }
}

#[test]
fn expectation_files_name_known_types_once() {
    let cases: [Edit<Value>; 5] = [
        (
            "duty-expect-empty",
            |v| v["must_finish"] = json!([]),
            "must-finish",
        ),
        (
            "duty-expect-null",
            |v| v["must_finish"] = json!(null),
            "null",
        ),
        (
            "duty-expect-other",
            |v| v["must_finish"] = json!(["std::fs::File"]),
            "std::fs::File",
        ),
        (
            "duty-expect-twice",
            |v| v["must_finish"] = json!([HANDLE, HANDLE]),
            "different",
        ),
        (
            "duty-expect-short",
            |v| v["must_finish"] = json!(["Duty"]),
            "Duty",
        ),
    ];
    for (name, edit, reason) in cases {
        let mut setup = Setup::new(name);
        edit(&mut setup.expect);
        setup.check().tool_failure(reason);
        assert_eq!(setup.calls(), "", "{name}");
    }
}

#[test]
fn a_manifest_sends_its_request_to_the_driver() {
    let mut setup = Setup::new("must-finish");
    setup.metadata["packages"][0]["metadata"] =
        json!({"bloodlust": {"must-finish": [HANDLE, WRITER]}, "other-tool": {"a": 1}});
    setup.on_compile = format!(
        "cp \"$BLOODLUST_DRIVER_REQUEST\" \"$ROOT/request\"\n{}",
        setup.on_compile
    );
    setup.report["obligations"] = obligations(&[HANDLE, WRITER], &[]);
    setup.expect["must_finish"] = json!([HANDLE, WRITER]);
    setup.check().complete(0);
    let request = fs::read_to_string(setup.path("request")).unwrap();
    let request: Value = from_str(&request).unwrap();
    assert_eq!(request["must_finish"], json!([HANDLE, WRITER]));

    // the driver must judge what it was asked for
    setup.report.as_object_mut().unwrap().remove("obligations");
    setup.expect.as_object_mut().unwrap().remove("must_finish");
    setup.check().tool_failure("must-finish");
}

#[test]
fn a_manifest_with_a_mistake_stops_before_the_build() {
    let cases: [Edit<Value>; 8] = [
        (
            "manifest-name",
            |v| v["must-finish"] = json!(["std::thread::JoinHandel"]),
            "JoinHandel",
        ),
        (
            "manifest-short",
            |v| v["must-finish"] = json!(["JoinHandle"]),
            "JoinHandle",
        ),
        (
            "manifest-other",
            |v| v["must-finish"] = json!(["std::fs::File"]),
            "std::fs::File",
        ),
        ("manifest-duty", |v| v["must-finish"] = json!([DUTY]), DUTY),
        (
            "manifest-twice",
            |v| v["must-finish"] = json!([HANDLE, HANDLE]),
            "different",
        ),
        (
            "manifest-empty",
            |v| v["must-finish"] = json!([]),
            "at least one type",
        ),
        (
            "manifest-key",
            |v| v["must_finish"] = json!([HANDLE]),
            "must_finish",
        ),
        ("manifest-table", |v| *v = json!({}), "must-finish"),
    ];
    for (name, edit, reason) in cases {
        let mut setup = Setup::new(name);
        let mut table = json!({"must-finish": [HANDLE]});
        edit(&mut table);
        setup.metadata["packages"][0]["metadata"] = json!({"bloodlust": table});
        let outcome = setup.check();
        outcome.tool_failure(reason);
        assert!(!setup.calls().contains("cargo check"), "{name}");
    }

    let mut workspace = Setup::new("manifest-workspace");
    workspace.metadata["metadata"] = json!({"bloodlust": {"must-finish": [HANDLE]}});
    workspace
        .check()
        .tool_failure("`[workspace.metadata.bloodlust]` is not supported");
}

#[test]
fn inventory_and_review_keep_the_request() {
    let mut setup = watching("duty-inventory", &[]);
    setup.report["roots"] = json!([]);
    setup.report["stats"]["roots"] = json!(0);
    let printed = setup.run(&INVENTORY);
    assert_eq!(printed.code, Some(0), "{}", printed.stderr);
    let printed: Value = from_str(&printed.stdout).unwrap();
    assert_eq!(printed["roots"], json!([]));
    assert_eq!(printed["must_finish"], json!([DUTY]));

    // a file that lists the request needs no contract
    setup.expect = printed;
    setup.check().complete(0);

    let mut setup = watching("duty-review", &[]);
    setup.expect = from_str(EXPECT).unwrap();
    let (shown, _) = review(&setup, false);
    assert_eq!(shown.code, Some(2), "{}", shown.stderr);
    assert_lines(&shown.stdout, &[DUTY]);
    let (accepted, file) = review(&setup, true);
    assert_eq!(accepted.code, Some(0), "{}", accepted.stderr);
    let file: Value = from_str(&file).unwrap();
    assert_eq!(file["must_finish"], json!([DUTY]));
    setup.expect = file;
    setup.check().complete(0);
}

#[test]
fn the_driver_learns_which_crates_can_receive_a_value() {
    let request = |name: &str, dependencies: &[(&str, &str)], has_library: bool| {
        let mut setup = Setup::new(name);
        if has_library {
            setup.metadata["packages"][0]["targets"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "name": "frame_demo", "kind": ["lib"], "crate_types": ["lib"],
                    "src_path": "/work/frame-demo/src/lib.rs", "edition": "2024",
                }));
        }
        let mut consumer = PACKAGE_ID.to_owned();
        for (package, kind) in dependencies {
            let kind = (*kind != "normal").then_some(*kind);
            consumer = setup.dependency(&consumer, package, CHECKER_VERSION, package, kind);
        }
        setup.on_compile = format!(
            "cp \"$BLOODLUST_DRIVER_REQUEST\" \"$ROOT/request\"\n{}",
            setup.on_compile
        );
        setup.check().complete(0);
        let request = fs::read_to_string(setup.path("request")).unwrap();
        from_str::<Value>(&request).unwrap()["can_receive_duty"].clone()
    };
    let received = |name: &str, dependencies: &[(&str, &str)]| request(name, dependencies, false);

    // each package depends on the one before it
    let no = Value::Null;
    assert_eq!(received("receive-nothing", &[]), no);
    assert_eq!(received("receive-direct", &[("bloodlust", "normal")]), no);
    assert_eq!(received("receive-other", &[("serde", "normal")]), no);
    let user = [("jobs", "normal"), ("bloodlust", "normal")];
    assert_eq!(received("receive-user", &user), true);
    let hidden = [
        ("app", "normal"),
        ("jobs", "normal"),
        ("bloodlust", "normal"),
    ];
    assert_eq!(received("receive-hidden", &hidden), true);
    // a build script never shares a value with the crate
    let build = [("jobs", "build"), ("bloodlust", "normal")];
    assert_eq!(received("receive-build", &build), no);

    // Cargo also links the library of the same package, which the dependencies do not list
    let beside_library =
        |name: &str, dependencies: &[(&str, &str)]| request(name, dependencies, true);
    let direct = [("bloodlust", "normal")];
    assert_eq!(beside_library("receive-own-library", &direct), true);
    assert_eq!(beside_library("receive-own-hidden", &hidden), true);
    let other = [("serde", "normal")];
    assert_eq!(beside_library("receive-own-other", &other), no);
    assert_eq!(beside_library("receive-own-build", &build), no);
}

#[test]
fn a_report_sorts_the_findings_and_keeps_all_of_them() {
    let at = |line: u32, function: &str| {
        let mut finding = lost("BL103", json!("dropped"));
        finding["site"]["line"] = json!(line);
        finding["function"] = json!(function);
        finding
    };
    // the second and the last one are equal in everything
    let findings = [
        at(30, "crate::c"),
        at(10, "crate::b"),
        at(20, "crate::a"),
        at(10, "crate::a"),
        at(10, "crate::b"),
    ];
    let outcome = watching("duty-order", &findings).check();
    let report = outcome.complete(1);
    let found = report
        .obligations()
        .unwrap()
        .findings()
        .iter()
        .map(|lost| {
            (
                lost.site.as_ref().unwrap().line.get(),
                lost.function.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            (10, "crate::a"),
            (10, "crate::b"),
            (10, "crate::b"),
            (20, "crate::a"),
            (30, "crate::c"),
        ]
    );
}
