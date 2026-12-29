//! Runs the real `cargo-bloodlust` binary against controllable stand-ins for its tools
//!
//! Every failing control differs from the passing run in [`passing_run_is_complete`] by one change,
//! and must fail for the reason that the change introduced

use std::{
    collections::HashSet,
    env,
    ffi::OsStr,
    fs::{self, Permissions},
    io::{BufRead, BufReader, Read},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use bloodlust_checker::{
    policy::ExpectationFile,
    report::{CheckReport, DiagnosticCode, DriverReport, InventoryMismatch, Verdict},
};
use serde_json::{Value, from_str, json};

const COMMAND: &str = env!("CARGO_BIN_EXE_cargo-bloodlust");
const COMMIT: &str = "4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25";
const HOST: &str = "x86_64-unknown-linux-gnu";
const TOOLCHAIN: &str = "1.101.0-x86_64-unknown-linux-gnu";
const EXPECT: &str = include_str!("../../fixtures/frame-demo/expect.json");
const PACKAGE_ID: &str = "path+file:///work/frame-demo#0.0.0";
const CHECKER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Compiles the selected unit once, like Cargo does
const BUILD_ONCE: &str =
    r#""$RUSTC_WRAPPER" "$RUSTC" --crate-name frame_demo --target "$HOST" || exit 101"#;

/// Writes the prepared report, failing like the real driver when it exists
const WRITE_REPORT: &str = r#"
request() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p" "$BLOODLUST_DRIVER_REQUEST"; }
set -C
sed "s/@RUN_ID@/$(request run_id)/" "$ROOT/report.json" > "$(request report_path)" || exit 2"#;

/// Test name, change to an input and expected reason
type Edit<T> = (&'static str, fn(&mut T), &'static str);

/// Test name, stand-in to change, its new shell code and expected reason
type Hook = (&'static str, fn(&mut Setup, String), String, &'static str);

/// A script that is still open for writing in another thread's child cannot be started
static EXECUTABLES: Mutex<()> = Mutex::new(());

fn lock_executables() -> MutexGuard<'static, ()> {
    EXECUTABLES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn spawn(command: &mut Command) -> Child {
    let _guard = lock_executables();
    command.spawn().unwrap()
}

/// Stand-in tools and inputs of one test, all inside one directory
struct Setup {
    root: PathBuf,
    expect: Value,
    report: Value,
    metadata: Value,
    messages: Vec<Value>,
    /// Shell code of `cargo metadata`, before it prints
    on_metadata: String,
    /// Shell code of `cargo check`, before it prints its messages
    on_build: String,
    /// Shell code of the driver for a compilation
    on_compile: String,
    commit: String,
    host: String,
    env: Vec<(String, String)>,
}

impl Setup {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("command-{name}"));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(root.join("runs")).unwrap();
        // no control may pass because of a result that was there before
        fs::write(root.join("result.json"), "result of an earlier run").unwrap();

        let target = json!({
            "name": "frame-demo", "kind": ["bin"], "crate_types": ["bin"],
            "src_path": "/work/frame-demo/src/main.rs", "edition": "2024",
        });

        Self {
            root,
            expect: from_str(EXPECT).unwrap(),
            report: passing_report(),
            metadata: json!({
                "packages": [{
                    "name": "frame-demo", "version": "0.0.0", "id": PACKAGE_ID,
                    "dependencies": [], "targets": [target], "features": {"extra": []},
                    "manifest_path": "/work/frame-demo/Cargo.toml",
                }],
                "workspace_members": [PACKAGE_ID],
                "resolve": {
                    "nodes": [{"id": PACKAGE_ID, "dependencies": [], "deps": [], "features": []}],
                    "root": null,
                },
                "workspace_root": "/work", "target_directory": "/work/target", "version": 1,
            }),
            messages: vec![
                json!({
                    "reason": "compiler-artifact", "package_id": PACKAGE_ID,
                    "manifest_path": "/work/frame-demo/Cargo.toml", "target": target,
                    "profile": {
                        "opt_level": "3", "debuginfo": 0, "debug_assertions": false,
                        "overflow_checks": false, "test": false,
                    },
                    "features": [], "filenames": [], "executable": null, "fresh": false,
                }),
                json!({"reason": "build-finished", "success": true}),
            ],
            on_metadata: String::new(),
            on_build: BUILD_ONCE.to_owned(),
            on_compile: WRITE_REPORT.to_owned(),
            commit: COMMIT.to_owned(),
            host: HOST.to_owned(),
            env: Vec::new(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Adds a resolved package and an edge from its consumer
    fn dependency(
        &mut self,
        consumer: &str,
        name: &str,
        version: &str,
        alias: &str,
        kind: Option<&str>,
    ) -> String {
        let id = format!("path+file:///work/{name}-{version}#{name}@{version}");
        self.metadata["packages"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name": name, "version": version, "id": id,
                "dependencies": [], "targets": [], "features": {},
                "manifest_path": format!("/work/{name}-{version}/Cargo.toml"),
            }));
        let nodes = self.metadata["resolve"]["nodes"].as_array_mut().unwrap();
        let parent = nodes
            .iter_mut()
            .find(|node| node["id"] == consumer)
            .unwrap();
        parent["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(json!(id));
        parent["deps"].as_array_mut().unwrap().push(json!({
            "name": alias, "pkg": id, "dep_kinds": [{"kind": kind, "target": null}],
        }));
        nodes.push(json!({"id": id, "dependencies": [], "deps": [], "features": []}));
        id
    }

    fn sysroot(&self) -> PathBuf {
        self.root.join("rustup/toolchains").join(TOOLCHAIN)
    }

    fn env(&mut self, name: &str, value: impl AsRef<OsStr>) -> &mut Self {
        let value = value.as_ref().to_str().unwrap().to_owned();
        self.env.push((name.to_owned(), value));
        self
    }

    fn script(&self, path: &Path, body: &str) {
        let root = self.root.display();
        let text = format!("#!/bin/sh\nROOT='{root}'\nHOST='{HOST}'\n{body}\n");
        let _guard = lock_executables();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
    }

    fn install(&self) {
        let write = |name: &str, value: &Value| {
            fs::write(self.path(name), value.to_string()).unwrap();
        };
        write("expect.json", &self.expect);
        write("report.json", &self.report);
        write("metadata.json", &self.metadata);
        let messages = self.messages.iter().map(|message| format!("{message}\n"));
        fs::write(self.path("messages.jsonl"), messages.collect::<String>()).unwrap();

        let Self { commit, host, .. } = self;
        let sysroot = self.sysroot();
        self.script(
            &sysroot.join("bin/rustc"),
            &format!(
                r#"echo "rustc $*" >> "$ROOT/calls"
case "$1" in
-Vv|-vV) printf 'rustc 1.101.0\ncommit-hash: {commit}\nhost: {host}\nrelease: 1.101.0\n' ;;
--print) echo '{}' ;;
esac"#,
                sysroot.display()
            ),
        );
        let Self {
            on_metadata,
            on_build,
            ..
        } = self;
        self.script(
            &sysroot.join("bin/cargo"),
            &format!(
                r#"echo "cargo $*" >> "$ROOT/calls"
case "$1" in
metadata)
{on_metadata}
cat "$ROOT/metadata.json" ;;
check)
env > "$ROOT/build-env"
{on_build}
cat "$ROOT/messages.jsonl" ;;
esac"#
            ),
        );
        let on_compile = &self.on_compile;
        self.script(
            &self.path("driver/bloodlust-driver"),
            &format!(
                r#"if [ "$2" = -vV ]; then exec "$@"; fi
{on_compile}"#
            ),
        );
    }

    fn command(&self, program: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.path("home"))
            .env("TMPDIR", self.path("runs"))
            .env("BLOODLUST_PIN_HOME", self.path("rustup"))
            .env("BLOODLUST_DRIVER", self.path("driver/bloodlust-driver"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in &self.env {
            command.env(name, value);
        }
        command
    }

    fn run_raw(&self, program: &Path, args: &[&str]) -> Outcome {
        self.finish(spawn(&mut self.command(program, args)))
    }

    fn finish(&self, child: Child) -> Outcome {
        let Output {
            status,
            stdout,
            stderr,
        } = child.wait_with_output().unwrap();

        let leftovers = fs::read_dir(self.path("runs")).unwrap().count();
        assert_eq!(leftovers, 0, "a run directory was left behind");

        Outcome {
            code: status.code(),
            stdout: String::from_utf8(stdout).unwrap(),
            stderr: String::from_utf8(stderr).unwrap(),
            result: fs::read_to_string(self.path("result.json")).unwrap_or_default(),
        }
    }

    fn run(&self, args: &[&str]) -> Outcome {
        self.install();
        self.run_raw(Path::new(COMMAND), args)
    }

    fn check(&self) -> Outcome {
        self.run(&CHECK)
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.path("calls")).unwrap_or_default()
    }

    /// Value of a variable that `cargo check` received
    fn build_env(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.path("build-env"))
            .unwrap()
            .lines()
            .find_map(|line| Some(line.strip_prefix(name)?.strip_prefix('=')?.to_owned()))
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }
}

/// Arguments of the passing run
const CHECK: [&str; 13] = [
    "bloodlust",
    "check",
    "--manifest-path",
    "Cargo.toml",
    "-p",
    "frame-demo",
    "--bin",
    "frame-demo",
    "--release",
    "--expect",
    "expect.json",
    "--json",
    "result.json",
];

struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    result: String,
}

impl Outcome {
    #[track_caller]
    fn report(&self) -> CheckReport {
        from_str(&self.result).unwrap_or_else(|error| {
            panic!("invalid result: {error}\n{}\n{}", self.result, self.stderr)
        })
    }

    #[track_caller]
    fn complete(&self, code: i32) -> DriverReport {
        assert_eq!(self.code, Some(code), "{}", self.stderr);
        match self.report() {
            CheckReport::Complete { report, .. } => report,
            other => panic!("not complete: {other:?}"),
        }
    }

    #[track_caller]
    fn mismatches(&self) -> Vec<InventoryMismatch> {
        assert_eq!(self.code, Some(2), "{}", self.stderr);
        match self.report() {
            CheckReport::InventoryMismatch { mismatches, .. } => mismatches.as_slice().to_vec(),
            other => panic!("not an inventory mismatch: {other:?}"),
        }
    }

    /// Requires status 2 with the reason in the result file and in the text for people
    #[track_caller]
    fn tool_failure(&self, reason: &str) {
        assert_eq!(self.code, Some(2), "{}", self.stderr);
        match self.report() {
            CheckReport::ToolFailure { message, .. } => {
                assert!(message.contains(reason), "`{reason}` not in: {message}");
            }
            other => panic!("not a tool failure: {other:?}"),
        }
        assert!(self.stderr.contains("error: "), "{}", self.stderr);
        assert!(!self.stderr.contains("result: "), "{}", self.stderr);
    }

    /// Requires status 2 without any result file being written
    #[track_caller]
    fn unrecorded_failure(&self, reason: &str) {
        assert_eq!(self.code, Some(2), "{}", self.stderr);
        assert!(
            self.stderr.contains(reason),
            "`{reason}` not in: {}",
            self.stderr
        );
    }
}

/// Result of one request, as `clause`, `evidence` and `outcome`
fn check(clause: &str, evidence: &str, outcome: &str) -> Value {
    json!({"clause": clause, "evidence": evidence, "outcome": outcome})
}

fn root(path: &str, effects: &Value, allocation: &Value, checks: &[Value]) -> Value {
    json!({
        "path": path,
        "scope": {"kind": "concrete"},
        "declared": {"effects": effects, "allocation": allocation, "clauses": []},
        "checks": checks,
        "inferred": {"effects": [], "may_allocate": false, "may_wait": false, "may_vary": false, "unknowns": []},
        "rule_hits": {},
        "findings": [],
      "bounds": {"kind": "unchecked"},
        "exhaustion": null,
        "verdict": "pass",
    })
}

/// Report that satisfies the expectation file of the `frame-demo` fixture
fn passing_report() -> Value {
    let limited = json!({"kind": "limited", "allocations": 4, "bytes": 4096});
    let services = check("services", "source", "pass");
    let zero = check("allocation", "source", "pass");
    let guard = check("allocation", "run-time", "not-run");

    json!({
        "schema": 5,
        "run_id": "@RUN_ID@",
        "package": "frame-demo",
        "target": {"kind": "bin", "name": "frame-demo"},
        "compiler_commit": COMMIT,
        "host": HOST,
        "features": [],
        "profile": "release",
        "rules_version": 11,
        "roots": [
            root("crate::draw", &json!([]), &json!({"kind": "none"}), &[services.clone(), zero, guard.clone()]),
            root("crate::host_time", &json!(["clock"]), &json!({"kind": "unlimited"}), std::slice::from_ref(&services)),
            root("crate::copy_frame", &json!([]), &limited, &[services.clone(), guard]),
        ],
        "assumptions": ["panic-machinery"],
        "stats": {"instances": 6, "edges": 5, "roots": 3, "failed_roots": 0},
        "verdict": "pass",
    })
}

/// Makes `crate::draw` fail for one reason
fn fail_draw(report: &mut Value, code: &str, violation: Value, inferred: Value) {
    let draw = &mut report["roots"][0];
    let outcome = match code {
        "BL201" => "unknown",
        "BL202" => "unsupported",
        _ => "finding",
    };
    for (index, dimension) in ["effects", "allocation"].into_iter().enumerate() {
        let subject = match violation["kind"].as_str().unwrap() {
            "forbidden-service" => "effects",
            "potential-allocation" => "allocation",
            _ => violation["unknown"]["dimension"].as_str().unwrap(),
        };
        let is_concerned = [dimension, "all"].contains(&subject);
        draw["checks"][index]["outcome"] = json!(if is_concerned { outcome } else { "pass" });
    }
    draw["inferred"] = inferred;
    draw["verdict"] = json!("fail");
    draw["findings"] = json!([{
        "code": code,
        "violation": violation,
        "sources": 1,
        "omitted": 0,
        "witnesses": [{
            "place": 0,
            "steps": [
                {
                    "callee": "scene::shade", "owner": "dependency", "kind": "call", "path": "normal",
                    "site": {"file": "src/main.rs", "line": 13, "column": 17},
                },
                {"callee": "scene::Guard", "owner": "dependency", "kind": "drop", "path": "cleanup", "site": null},
            ],
            "operation": "the operation",
            "rule": "clock::instant-now",
            "site": {"file": "src/scene.rs", "line": 20, "column": 5},
        }],
    }]);
    report["stats"]["failed_roots"] = json!(1);
    report["verdict"] = json!("fail");
}

fn json_path(value: &mut Value, pointer: &str, new: Value) {
    *value.pointer_mut(pointer).unwrap() = new;
}

// complete runs

#[test]
fn check_without_json_keeps_the_text_and_exit_status() {
    for status in 0..=2 {
        let mut setup = Setup::new(&format!("text-only-{status}"));
        match status {
            1 => fail_draw(
                &mut setup.report,
                "BL102",
                json!({"kind":"potential-allocation"}),
                json!({"effects":[], "may_allocate":true, "may_wait":false, "may_vary":false, "unknowns":[]}),
            ),
            2 => setup.expect = json!({}),
            _ => {}
        }
        let text = setup.run(&CHECK[..11]);
        assert_eq!(text.code, Some(status), "{}", text.stderr);
        assert_eq!(text.result, "result of an earlier run");
        let saved = setup.check();
        assert_eq!(saved.code, text.code);
        assert!(!text.stderr.is_empty());
        assert_eq!(text.stderr, saved.stderr);
        assert_eq!(text.stdout, saved.stdout);
    }
}

#[test]
fn passing_run_is_complete() {
    let setup = Setup::new("pass");
    let outcome = setup.check();

    let report = outcome.complete(0);
    assert_eq!(report.verdict(), Verdict::Pass);
    assert_eq!(report.roots().len(), 3);
    assert!(outcome.stderr.contains("pass crate::draw"));
    assert!(outcome.stderr.contains("check code generation and linking"));
    assert!(outcome.stderr.contains("only checked when the code runs"));
    assert!(outcome.stderr.contains("assumes: panic-machinery"));
    assert!(
        outcome
            .stderr
            .contains("result: pass, all 3 contracts hold")
    );
    assert!(!outcome.stderr.contains('\u{1b}'), "colored output");
    assert_eq!(outcome.stdout, "");

    // a second run has its own identity, and works without the name that Cargo adds
    let again = setup.run(&CHECK[1..]).complete(0);
    assert_ne!(again.build().run_id, report.build().run_id);
    assert_eq!(again.roots(), report.roots());
}

#[test]
fn cargo_gets_the_exact_settings_of_the_protocol() {
    let mut setup = Setup::new("settings");
    setup.env("LD_LIBRARY_PATH", "/inherited");
    setup.env("CARGO_TARGET_DIR", "/shared/target");
    setup.env("CARGO_BUILD_BUILD_DIR", "/shared/build");
    setup.env("BLOODLUST_EMIT_MARKERS", "1");
    setup.env("BLOODLUST_MACHINE_REQUEST", "/another/run");
    setup.on_compile = format!("env > \"$ROOT/driver-env\"\n{WRITE_REPORT}");
    setup.check().complete(0);

    let sysroot = setup.sysroot();
    let sysroot = sysroot.to_str().unwrap();
    let env = |name: &str| setup.build_env(name).unwrap_or_else(|| panic!("no {name}"));
    let request = env("BLOODLUST_DRIVER_REQUEST");
    let run = request.strip_suffix("/request.json").unwrap();
    assert_eq!(env("RUSTC_WRAPPER"), format!("{run}/bloodlust-launch"));
    assert_eq!(env("CARGO_BUILD_RUSTC_WRAPPER"), env("RUSTC_WRAPPER"));
    assert_eq!(env("RUSTC_WORKSPACE_WRAPPER"), "");
    assert_eq!(env("CARGO_INCREMENTAL"), "0");
    // only the driver knows which unit is judged, so Cargo and its build scripts get no request
    assert_eq!(setup.build_env("BLOODLUST_EMIT_MARKERS"), None);
    assert_eq!(setup.build_env("BLOODLUST_MACHINE_REQUEST"), None);
    assert_eq!(env("RUSTUP_AUTO_INSTALL"), "0");
    assert_eq!(env("RUSTC"), format!("{sysroot}/bin/rustc"));
    assert_eq!(env("CARGO"), format!("{sysroot}/bin/cargo"));
    assert_eq!(env("LD_LIBRARY_PATH"), "/inherited");
    let driver_env = fs::read_to_string(setup.path("driver-env")).unwrap();
    assert!(
        driver_env
            .lines()
            .any(|line| line == format!("LD_LIBRARY_PATH={sysroot}/lib:/inherited"))
    );

    assert!(run.starts_with(setup.path("runs").to_str().unwrap()));
    let target = PathBuf::from(env("CARGO_TARGET_DIR"));
    assert!(target.starts_with(setup.path("home/.cache/bloodlust")));
    assert_eq!(target.file_name().unwrap(), "target");
    assert_eq!(
        PathBuf::from(env("CARGO_BUILD_BUILD_DIR")),
        target.with_file_name("build")
    );

    let calls = setup.calls();
    assert!(calls.contains(&format!(
        "cargo metadata --format-version 1 --locked --filter-platform {HOST} --manifest-path Cargo.toml\n"
    )));
    assert!(calls.contains(&format!(
        "cargo check --locked --manifest-path Cargo.toml -p {PACKAGE_ID} --target {HOST} \
         --config build.rustc-workspace-wrapper=\"\" --bin frame-demo --profile release \
         --message-format=json\n"
    )));
}

#[test]
fn a_compiler_environment_override_cannot_redirect_a_run() {
    for name in [
        "BLOODLUST_DRIVER_REQUEST",
        "BLOODLUST_MACHINE_REQUEST",
        "BLOODLUST_EMIT_MARKERS",
        "BLOODLUST_MARKER_TOOL",
    ] {
        let mut setup = Setup::new(&format!("override-{name}"));
        // Cargo chooses the executable and arguments before applying rustc-env
        setup.on_build = format!("{name}=changed {BUILD_ONCE}");
        setup.on_compile = format!("touch \"$ROOT/driver-started\"\n{WRITE_REPORT}");
        let outcome = setup.check();
        outcome.tool_failure("the build failed");
        assert!(
            outcome
                .stderr
                .contains(&format!("compiler setting `{name}` changed")),
            "{}",
            outcome.stderr
        );
        assert!(!setup.path("driver-started").exists(), "{name}");
    }
}

#[test]
fn findings_are_a_complete_run_with_status_1() {
    let unknown = |reason: &str| json!({"reason": reason, "dimension": "all"});
    let inferred = |effects: Value, may_allocate: bool, unknowns: Value| json!({"effects": effects, "may_allocate": may_allocate, "may_wait": false, "may_vary": false, "unknowns": unknowns});
    let cases = [
        (
            DiagnosticCode::ForbiddenService,
            json!({"kind": "forbidden-service", "service": "clock"}),
            inferred(json!(["clock"]), false, json!([])),
            "undeclared service `clock`",
        ),
        (
            DiagnosticCode::PotentialAllocation,
            json!({"kind": "potential-allocation"}),
            inferred(json!([]), true, json!([])),
            "declares a limit of zero",
        ),
        (
            DiagnosticCode::UnresolvedCall,
            json!({"kind": "unknown", "unknown": unknown("dynamic-dispatch")}),
            inferred(json!([]), false, json!([unknown("dynamic-dispatch")])),
            "unknown because of `dynamic-dispatch`",
        ),
        (
            DiagnosticCode::UnsupportedForm,
            json!({"kind": "unknown", "unknown": unknown("inline-assembly")}),
            inferred(json!([]), false, json!([unknown("inline-assembly")])),
            "unknown because of `inline-assembly`",
        ),
    ];

    for (code, violation, inferred, explanation) in cases {
        let mut setup = Setup::new(&format!("finding-{}", code.as_str()));
        fail_draw(&mut setup.report, code.as_str(), violation, inferred);
        let outcome = setup.check();

        let report = outcome.complete(1);
        assert_eq!(report.verdict(), Verdict::Fail);
        assert_eq!(report.roots()[0].path().as_str(), "crate::draw");
        assert_eq!(report.roots()[0].findings()[0].violation().code(), code);
        let unknown = matches!(
            code,
            DiagnosticCode::UnresolvedCall | DiagnosticCode::UnsupportedForm
        );
        for line in [
            if unknown {
                "UNKNOWN crate::draw"
            } else {
                "FAIL crate::draw"
            },
            &format!("  {}: ", code.as_str()),
            explanation,
            "in 1 place",
            "    calls scene::shade at src/main.rs:13:17",
            "    help: ",
            "pass crate::host_time",
            if unknown {
                "result: fail, 0 of 3 contracts violated, 1 could not be decided"
            } else {
                "result: fail, 1 of 3 contracts violated, 0 could not be decided"
            },
        ] {
            assert!(
                outcome.stderr.contains(line),
                "`{line}` not in:\n{}",
                outcome.stderr
            );
        }
    }
}

#[test]
fn only_hash_seeds_explain_random_state() {
    let mut setup = Setup::new("seed");
    fail_draw(
        &mut setup.report,
        "BL101",
        json!({"kind": "forbidden-service", "service": "fs"}),
        json!({"effects": ["fs"], "may_allocate": false, "may_wait": false, "may_vary": false, "unknowns": []}),
    );
    for (rule, seed) in [("fs::hash-seed", true), ("fs::read", false)] {
        setup.report["roots"][0]["findings"][0]["witnesses"][0]["rule"] = json!(rule);
        let outcome = setup.check();
        outcome.complete(1);
        assert!(outcome.stderr.contains("undeclared service `fs`"));
        for part in [
            "RandomState",
            "/dev/urandom",
            "fixed hasher",
            "trusted keys",
        ] {
            assert_eq!(outcome.stderr.contains(part), seed, "{}", outcome.stderr);
        }
    }
}

#[test]
fn findings_explain_empty_storage_and_erased_panic_payloads() {
    for rule in [
        "alloc::vec-with-capacity",
        "alloc::slice-to-vec",
        "support::catch-unwind",
    ] {
        let mut setup = Setup::new("allocation-help");
        fail_draw(
            &mut setup.report,
            DiagnosticCode::PotentialAllocation.as_str(),
            json!({"kind": "potential-allocation"}),
            json!({"effects": [], "may_allocate": true, "may_wait": false, "may_vary": false, "unknowns": []}),
        );
        setup.report["roots"][0]["findings"][0]["witnesses"][0]["rule"] = json!(rule);
        let outcome = setup.check();
        outcome.complete(1);
        if rule == "support::catch-unwind" {
            assert!(
                outcome
                    .stderr
                    .contains("a caught panic allocates storage for its payload")
            );
            continue;
        }
        assert!(
            outcome
                .stderr
                .contains("pass in preallocated storage, or declare a budget")
        );
        assert!(
            outcome
                .stderr
                .contains("use `Vec::new()` for an empty vector")
        );
    }

    let mut setup = Setup::new("panic-payload");
    let unknown = json!({"reason": "dynamic-dispatch", "dimension": "all"});
    fail_draw(
        &mut setup.report,
        DiagnosticCode::UnresolvedCall.as_str(),
        json!({"kind": "unknown", "unknown": unknown}),
        json!({"effects": [], "may_allocate": false, "may_wait": false, "may_vary": false, "unknowns": [unknown]}),
    );
    let witness = &mut setup.report["roots"][0]["findings"][0]["witnesses"][0];
    witness["rule"] = Value::Null;
    witness["operation"] = json!("dynamic drop of dyn core::any::Any + core::marker::Send");
    let outcome = setup.check();
    outcome.complete(1);
    assert!(
        outcome
            .stderr
            .contains("For catch_unwind, return the result")
    );
}

#[test]
fn only_a_zero_limit_explains_exhaustion() {
    let mut setup = Setup::new("exhaustion");
    let exhaustion = |callee: &str| {
        json!({
            "sources": 1,
            "omitted": 0,
            "witnesses": [{
                "place": 0,
                "steps": [{
                    "callee": callee, "owner": "dependency", "kind": "call", "path": "normal",
                    "site": {"file": "src/main.rs", "line": 13, "column": 17},
                }],
                "operation": "alloc::raw_vec::handle_error",
                "rule": "support::storage-exhaustion",
                "site": null,
            }],
        })
    };
    setup.report["roots"][0]["exhaustion"] = exhaustion("scene::shade");
    setup.report["roots"][2]["exhaustion"] = exhaustion("scene::copy");
    let outcome = setup.check();

    let report = outcome.complete(0);
    assert_eq!(report.verdict(), Verdict::Pass);
    let sources = |root: usize| report.roots()[root].exhaustion().map(|e| e.sources().get());
    assert_eq!(
        [sources(0), sources(1), sources(2)],
        [Some(1), None, Some(1)]
    );
    assert!(
        outcome.stderr.contains(
            "pass crate::draw\n  \
             note: aborts when an allocator has no storage left, in 1 place\n    \
             calls scene::shade at src/main.rs:13:17\n    \
             help: request storage with `try_reserve`"
        ),
        "{}",
        outcome.stderr
    );
    assert!(
        !outcome.stderr.contains("scene::copy"),
        "{}",
        outcome.stderr
    );
}

#[test]
fn mixed_violations_count_once_and_only_unknowns_are_undecided() {
    let mut setup = Setup::new("mixed");
    let unknown = json!({"reason":"function-pointer","dimension":"all"});
    fail_draw(
        &mut setup.report,
        "BL201",
        json!({"kind":"unknown","unknown":unknown}),
        json!({"effects":[], "may_allocate":false, "may_wait": false, "may_vary": false, "unknowns":[unknown]}),
    );
    let roots = &mut setup.report["roots"];
    roots[1]["inferred"] = roots[0]["inferred"].clone();
    roots[1]["findings"] = roots[0]["findings"].clone();
    roots[1]["checks"][0]["outcome"] = json!("unknown");
    roots[1]["verdict"] = json!("fail");
    let mut allocation = roots[0]["findings"][0].clone();
    allocation["code"] = json!("BL102");
    allocation["violation"] = json!({"kind":"potential-allocation"});
    roots[0]["findings"]
        .as_array_mut()
        .unwrap()
        .push(allocation);
    roots[0]["inferred"]["may_allocate"] = json!(true);
    roots[0]["checks"][1]["outcome"] = json!("finding");
    setup.report["stats"]["failed_roots"] = json!(2);

    let outcome = setup.check();
    outcome.complete(1);
    assert!(outcome.stderr.contains("FAIL crate::draw"));
    assert!(outcome.stderr.contains("UNKNOWN crate::host_time"));
    assert!(
        outcome
            .stderr
            .contains("result: fail, 1 of 3 contracts violated, 1 could not be decided")
    );
}

#[test]
fn generated_places_name_the_owner_and_the_operation() {
    let mut setup = Setup::new("generated");
    fail_draw(
        &mut setup.report,
        "BL102",
        json!({"kind":"potential-allocation"}),
        json!({"effects":[], "may_allocate":true, "may_wait": false, "may_vary": false, "unknowns":[]}),
    );
    let finding = &mut setup.report["roots"][0]["findings"][0];
    finding["sources"] = json!(3);
    finding["witnesses"][0]["place"] = json!(1);
    finding["witnesses"].as_array_mut().unwrap().push(json!({
        "place": 0, "steps": [], "operation": "create a buffer", "rule": null, "site": null
    }));
    finding["witnesses"].as_array_mut().unwrap().push(json!({
        "place": 0, "steps": [], "operation": "crate::draw", "rule": null, "site": null
    }));
    let outcome = setup.check();
    outcome.complete(1);
    assert!(
        outcome
            .stderr
            .contains("drops scene::Guard while unwinding in generated code (last known call at src/main.rs:13:17)")
    );
    assert!(
        outcome
            .stderr
            .contains("create a buffer in generated code (crate::draw)")
    );
    assert!(
        outcome
            .stderr
            .contains("    crate::draw in generated code\n")
    );
}

#[test]
fn only_unknowns_need_the_operation_inside_a_standard_library_call() {
    let mut setup = Setup::new("inside-std");
    let unknown = json!({"reason":"dynamic-dispatch","dimension":"all"});
    fail_draw(
        &mut setup.report,
        "BL201",
        json!({"kind":"unknown","unknown":unknown}),
        json!({"effects":[], "may_allocate":false, "may_wait": false, "may_vary": false, "unknowns":[unknown]}),
    );
    let witness = &mut setup.report["roots"][0]["findings"][0]["witnesses"][0];
    witness["steps"][0]["callee"] = json!("alloc::vec::Vec::push");
    witness["steps"][1]["callee"] = json!("alloc::vec::Vec");
    for step in witness["steps"].as_array_mut().unwrap() {
        step["owner"] = json!("standard-library");
    }
    witness["operation"] = json!("dynamic call of Allocator::allocate");
    witness["site"] = Value::Null;
    let outcome = setup.check();
    outcome.complete(1);
    assert!(
        outcome.stderr.contains(
            "    calls alloc::vec::Vec::push at src/main.rs:13:17\n      \
         cannot follow dynamic call of Allocator::allocate (last known call at src/main.rs:13:17)\n"
        ),
        "{}",
        outcome.stderr
    );

    fail_draw(
        &mut setup.report,
        "BL102",
        json!({"kind":"potential-allocation"}),
        json!({"effects":[], "may_allocate":true, "may_wait": false, "may_vary": false, "unknowns":[]}),
    );
    let finding = &mut setup.report["roots"][0]["findings"][0];
    let mut direct = finding["witnesses"][0].clone();
    direct["steps"].as_array_mut().unwrap().truncate(1);
    direct["operation"] = json!("scene::shade");
    direct["site"] = Value::Null;
    let mut paths = vec![direct];
    for (line, callee) in [
        (14, "std::fs::read"),
        (15, "alloc::vec::Vec::push"),
        (16, "core::slice::sort"),
    ] {
        let mut path = finding["witnesses"][0].clone();
        path["steps"][0]["callee"] = json!(callee);
        path["steps"][1]["callee"] = json!("alloc::vec::Vec");
        for step in path["steps"].as_array_mut().unwrap() {
            step["owner"] = json!("standard-library");
        }
        path["steps"][0]["site"]["line"] = json!(line);
        paths.push(path);
    }
    let mut lookalike = finding["witnesses"][0].clone();
    lookalike["steps"][0]["callee"] = json!("std::shade");
    lookalike["steps"][0]["site"]["line"] = json!(17);
    paths.push(lookalike);
    finding["sources"] = json!(paths.len());
    finding["witnesses"] = json!(paths);
    let outcome = setup.check();
    outcome.complete(1);
    assert!(
        outcome.stderr.contains(
            "    calls scene::shade at src/main.rs:13:17\n    \
         calls std::fs::read at src/main.rs:14:17\n    \
         calls alloc::vec::Vec::push at src/main.rs:15:17\n    \
         calls core::slice::sort at src/main.rs:16:17\n    \
         calls std::shade at src/main.rs:17:17\n      reaches the operation"
        ),
        "{}",
        outcome.stderr
    );
}

#[test]
fn text_lists_eight_places_and_json_lists_all_in_source_order() {
    let mut setup = Setup::new("many");
    let member = setup.dependency(PACKAGE_ID, "helper", "1.0.0", "helper", None);
    setup.metadata["workspace_members"] = json!([PACKAGE_ID, member]);
    fail_draw(
        &mut setup.report,
        "BL102",
        json!({"kind":"potential-allocation"}),
        json!({"effects":[], "may_allocate":true, "may_wait": false, "may_vary": false, "unknowns":[]}),
    );
    let finding = &mut setup.report["roots"][0]["findings"][0];
    let paths = (1..=40)
        .map(|line| {
            let mut witness = finding["witnesses"][0].clone();
            witness["steps"][0]["site"]["file"] = json!(match line {
                1..=5 => "frame-demo/src/main.rs",
                6..=10 => "/work/helper-1.0.0/src/lib.rs",
                _ => "/other/src/lib.rs",
            });
            witness["steps"][0]["site"]["line"] = json!(line);
            witness
        })
        .collect::<Vec<_>>();
    finding["sources"] = json!(40);
    finding["witnesses"] = json!(paths.iter().rev().collect::<Vec<_>>());
    let outcome = setup.check();
    let report = outcome.complete(1);
    assert_eq!(report.roots()[0].findings()[0].witnesses().len(), 40);
    let result: Value = from_str(&outcome.result).unwrap();
    let saved = &result["report"]["roots"][0]["findings"][0];
    assert_eq!(saved["witnesses"], json!(paths));
    assert_eq!(saved["omitted"], 0);
    assert_eq!(outcome.stderr.matches("calls scene::shade").count(), 8);
    assert_eq!(
        outcome
            .stderr
            .matches("reaches the operation at src/scene.rs:20:5")
            .count(),
        8
    );
    assert!(outcome.stderr.contains("in 40 places"));
    assert!(
        outcome
            .stderr
            .contains("    32 more places omitted. Use `--json <path>` for all places\n")
    );
    assert!(
        outcome
            .stderr
            .contains("    calls scene::shade at /work/helper-1.0.0/src/lib.rs:8:17\n")
    );
    assert!(!outcome.stderr.contains("/other/src/lib.rs"));
    // the former partial report must not look complete
    let finding = &mut setup.report["roots"][0]["findings"][0];
    finding["witnesses"] = json!(paths[..16]);
    finding["omitted"] = json!(24);
    setup
        .check()
        .tool_failure("invalid witness count 16 for a place count of 40");
}

#[test]
fn a_copy_limit_names_every_place_once() {
    let mut setup = Setup::new("copies");
    let copies = |maximum: u64| json!({"kind": "finite", "maximum": maximum});
    let counts = json!({"allocations": copies(0), "copies": copies(2), "relocations": copies(0)});
    let place = |line: u64| {
        json!({
            "place": 0,
            "steps": [{
                "callee": "scene::shade", "owner": "dependency", "kind": "call", "path": "normal",
                "site": {"file": "src/main.rs", "line": line, "column": 17},
            }],
            "operation": "alloc::slice::[]::to_vec",
            "rule": null,
            "site": {"file": "src/scene.rs", "line": 20, "column": 5},
        })
    };
    let clauses = json!([{"kind": "copies", "limit": 0}]);
    setup.expect["roots"][0]["clauses"] = clauses.clone();
    let root = &mut setup.report["roots"][0];
    root["declared"]["clauses"] = clauses;
    root["checks"]
        .as_array_mut()
        .unwrap()
        .push(check("copies", "source", "finding"));
    root["bounds"] = json!({
        "kind": "checked",
        "prefixes": counts,
        "returns": counts,
        "steps": null,
        // the counts know one way to the copy, the finding knows both
        "operations": [{
            "movement": {"kind": "copy", "buffer": "slice"},
            "name": "alloc::slice::[]::to_vec",
            "path": [{"function": "crate::draw", "site": {"file": "src/main.rs", "line": 13, "column": 17}}],
        }],
    });
    root["findings"] = json!([{
        "code": "BL104",
        "violation": {"kind": "copy-limit"},
        "sources": 2,
        "omitted": 0,
        "witnesses": [place(13), place(14)],
    }]);
    root["verdict"] = json!("fail");
    setup.report["stats"]["failed_roots"] = json!(1);
    setup.report["verdict"] = json!("fail");

    let outcome = setup.check();
    let report = outcome.complete(1);
    let copies = report.roots()[0].limit_places().copies.as_ref().unwrap();
    assert_eq!(copies.sources().get(), 2);
    assert!(
        outcome.stderr.contains(
            "  BL104 cannot prove the limit of 0 logical copies, in 2 places\n    \
             calls scene::shade at src/main.rs:13:17\n      \
             reaches alloc::slice::[]::to_vec at src/scene.rs:20:5\n    \
             calls scene::shade at src/main.rs:14:17\n      \
             reaches alloc::slice::[]::to_vec at src/scene.rs:20:5\n"
        ),
        "{}",
        outcome.stderr
    );
    assert!(!outcome.stderr.contains("copies slice via"));

    // a broken limit that names no place is no result
    setup.report["roots"][0]["findings"] = json!([]);
    setup
        .check()
        .tool_failure("no place explains the broken limit");
}

#[test]
fn a_request_limit_without_a_guard_needs_a_count_on_every_path() {
    let mut setup = Setup::new("requests");
    let finite = |maximum: u64| json!({"kind": "finite", "maximum": maximum});
    let allocation = json!({"kind": "limited-static-only", "allocations": 1});
    setup.expect["roots"][0]["allocation"] = allocation.clone();
    let root = &mut setup.report["roots"][0];
    root["declared"]["allocation"] = allocation;
    root["inferred"]["may_allocate"] = json!(true);
    root["checks"].as_array_mut().unwrap().pop();
    let mut judge = |prefixes: Value, outcome: &str, findings: Value| {
        let failed = outcome != "pass";
        let verdict = if failed { "fail" } else { "pass" };
        let root = &mut setup.report["roots"][0];
        root["checks"][1]["outcome"] = json!(outcome);
        // an unwinding call can request more than one that returns
        let counts = |allocations| json!({"allocations": allocations, "copies": finite(0), "relocations": finite(0)});
        root["bounds"] = json!({
            "kind": "checked", "prefixes": counts(prefixes), "returns": counts(finite(1)),
            "steps": null, "operations": [],
        });
        root["findings"] = findings;
        root["verdict"] = json!(verdict);
        setup.report["stats"]["failed_roots"] = json!(u64::from(failed));
        setup.report["verdict"] = json!(verdict);
        setup.check()
    };

    let within = judge(finite(1), "pass", json!([]));
    within.complete(0);
    let proven = "  proven: within 1 heap request\n";
    assert!(within.stderr.contains(proven), "{}", within.stderr);
    assert!(!within.stderr.contains("run-time"), "{}", within.stderr);

    let site = |line: u64| json!({"file": "src/main.rs", "line": line, "column": 17});
    let place = |line| json!({"place": 0, "steps": [], "operation": "alloc::boxed::Box::new", "rule": null, "site": site(line)});
    let beyond = json!([{
        "code": "BL111", "violation": {"kind": "request-limit"},
        "sources": 2, "omitted": 0, "witnesses": [place(13), place(14)],
    }]);
    let over = judge(finite(2), "finding", beyond);
    let report = over.complete(1);
    let requests = report.roots()[0].limit_places().requests.as_ref().unwrap();
    assert_eq!(requests.sources().get(), 2);
    assert!(
        over.stderr
            .contains("  BL111 cannot prove the limit of 1 heap request, in 2 places\n"),
        "{}",
        over.stderr
    );

    let at = json!({"function": "crate::draw", "site": site(15)});
    let unknown = json!({"kind": "unknown", "reason": "handed-over", "at": at});
    let open = json!([{
        "code": "BL201", "violation": {"kind": "unknown-requests", "reason": "handed-over"},
        "paths": [[at]],
    }]);
    let unproven = judge(unknown.clone(), "unknown", open);
    unproven.complete(1);
    let line = "  BL201 cannot prove the limit of 1 heap request\n";
    assert!(unproven.stderr.contains(line), "{}", unproven.stderr);

    // a stored report cannot pass over the limit
    judge(finite(2), "pass", json!([])).tool_failure("no place explains the broken limit");
    judge(unknown, "pass", json!([])).tool_failure("a derived field does not match");
}

// inventory

#[test]
fn different_roots_are_an_inventory_mismatch() {
    let drop_root = |setup: &mut Setup| {
        setup.report["roots"].as_array_mut().unwrap().remove(0);
        setup.report["stats"]["roots"] = json!(2);
    };
    let codes = |mismatches: &[InventoryMismatch]| {
        mismatches
            .iter()
            .map(|mismatch| mismatch.code().as_str())
            .collect::<Vec<_>>()
    };

    let mut missing = Setup::new("missing-root");
    drop_root(&mut missing);
    let outcome = missing.check();
    let mismatches = outcome.mismatches();
    assert_eq!(codes(&mismatches), ["BL301"]);
    assert!(
        matches!(&mismatches[0], InventoryMismatch::Missing { path } if path.as_str() == "crate::draw")
    );
    assert!(outcome.stderr.contains("BL301: crate::draw is expected"));
    assert!(outcome.stderr.contains("result: not judged"));

    let mut extra = Setup::new("extra-root");
    extra.expect["roots"].as_array_mut().unwrap().remove(1);
    let mismatches = extra.check().mismatches();
    assert_eq!(codes(&mismatches), ["BL302"]);
    assert!(
        matches!(&mismatches[0], InventoryMismatch::Unexpected { path } if path.as_str() == "crate::host_time")
    );

    let mut renamed = Setup::new("renamed-root");
    json_path(&mut renamed.report, "/roots/0/path", json!("crate::paint"));
    assert_eq!(codes(&renamed.check().mismatches()), ["BL301", "BL302"]);

    // a target without any contract has a passing driver report, which must not pass the check
    let mut none = Setup::new("no-roots");
    none.report["roots"] = json!([]);
    none.report["stats"]["roots"] = json!(0);
    assert_eq!(
        codes(&none.check().mismatches()),
        ["BL301", "BL301", "BL301"]
    );
}

#[test]
fn dropping_the_guard_requires_review_and_changes_the_summary() {
    let mut setup = Setup::new("static-only");
    let allocation = json!({"kind": "none-static-only"});
    setup.report["roots"][0]["declared"]["allocation"] = allocation.clone();
    // a guard in the report would contradict the declaration
    setup.check().tool_failure("a derived field does not match");
    setup.report["roots"][0]["checks"]
        .as_array_mut()
        .unwrap()
        .pop();
    let changed = setup.check();
    assert!(matches!(
        changed.mismatches().as_slice(),
        [InventoryMismatch::Changed { .. }]
    ));
    assert!(
        changed
            .stderr
            .contains("reviewed: effects(), no_alloc(runtime)\n")
    );
    assert!(changed.stderr.contains("found:    effects(), no_alloc\n"));

    let printed = setup.run(&INVENTORY);
    assert_eq!(printed.code, Some(0), "{}", printed.stderr);
    setup.expect["roots"][0]["allocation"] = allocation;
    assert_eq!(from_str::<Value>(&printed.stdout).unwrap(), setup.expect);
    let checked = setup.check();
    checked.complete(0);
    let result: Value = from_str(&checked.result).unwrap();
    assert_eq!(
        result["report"]["roots"][0]["checks"],
        json!([
            check("services", "source", "pass"),
            check("allocation", "source", "pass")
        ])
    );
}

#[test]
fn a_stack_limit_is_not_run_and_never_a_plain_pass() {
    let mut setup = Setup::new("stack");
    let stack = |limit: u64| json!([{"kind": "stack", "limit": limit}]);
    setup.report["roots"][1]["declared"]["clauses"] = stack(512);
    setup.expect["roots"][1]["clauses"] = stack(512);
    let add_check = |report: &mut Value, outcome: &str| {
        let checks = report["roots"][1]["checks"].as_array_mut().unwrap();
        checks.truncate(1);
        checks.push(check("stack", "executable", outcome));
    };
    // the result cannot leave the limit out or claim an outcome that nothing measured
    setup.check().tool_failure("a derived field does not match");
    add_check(&mut setup.report, "pass");
    setup.check().tool_failure("a derived field does not match");

    add_check(&mut setup.report, "not-run");
    let checked = setup.check();
    checked.complete(0);
    let stderr = &checked.stderr;
    assert!(stderr.contains("pass (source only) crate::host_time\n"));
    assert!(stderr.contains("pass crate::draw\n"));
    assert!(stderr.contains(
        "  stack: the limit of 512 bytes was not judged. `cargo bloodlust build` judges it in the finished executable\n"
    ));
    assert!(stderr.contains(
        "result: pass in the source, 3 contracts hold there. 1 stack limit was not judged\n"
    ));

    // the source clauses decide the status, and the limit stays visible next to them
    let mut failed = Setup::new("stack-finding");
    failed.report = setup.report.clone();
    failed.expect = setup.expect.clone();
    fail_draw(
        &mut failed.report,
        "BL102",
        json!({"kind": "potential-allocation"}),
        json!({"effects": [], "may_allocate": true, "may_wait": false, "may_vary": false, "unknowns": []}),
    );
    let outcome = failed.check();
    outcome.complete(1);
    assert!(
        outcome
            .stderr
            .contains("the limit of 512 bytes was not judged")
    );

    // `no_panic` is kept apart in the same way, alone and next to a limit
    for (clauses, checks, result) in [
        (
            json!([{"kind": "no-panic"}]),
            vec!["no-panic"],
            "result: pass in the source, 3 contracts hold there. 1 `no_panic` was not judged\n",
        ),
        (
            json!([{"kind": "stack", "limit": 512}, {"kind": "no-panic"}]),
            vec!["stack", "no-panic"],
            "result: pass in the source, 3 contracts hold there. 1 stack limit and 1 `no_panic` were not judged\n",
        ),
    ] {
        let mut other = Setup::new("no-panic");
        other.report["roots"][1]["declared"]["clauses"] = clauses.clone();
        other.expect["roots"][1]["clauses"] = clauses;
        for clause in checks {
            let list = other.report["roots"][1]["checks"].as_array_mut().unwrap();
            list.push(check(clause, "executable", "not-run"));
        }
        let checked = other.check();
        checked.complete(0);
        let stderr = &checked.stderr;
        assert!(
            stderr.contains("pass (source only) crate::host_time\n"),
            "{stderr}"
        );
        assert!(
            stderr.contains("  no_panic: was not judged. `cargo bloodlust build` judges it in the finished executable\n"),
            "{stderr}"
        );
        assert!(stderr.contains(result), "{stderr}");
    }

    for (clauses, found) in [
        (stack(513), "budget(stack = 513)"),
        (json!([]), "effects(clock)\n"),
    ] {
        json_path(&mut setup.report, "/roots/1/declared/clauses", clauses);
        if found.starts_with("effects") {
            let checks = setup.report["roots"][1]["checks"].as_array_mut().unwrap();
            checks.pop();
        }
        let changed = setup.check();
        assert_eq!(changed.mismatches().len(), 1);
        let reviewed = "reviewed: effects(clock), budget(stack = 512)\n";
        assert!(changed.stderr.contains(reviewed), "{}", changed.stderr);
        assert!(changed.stderr.contains(found), "{}", changed.stderr);
    }
}

#[test]
fn a_changed_policy_is_an_inventory_mismatch_even_with_findings() {
    let limited =
        |allocations: u64| json!({"kind": "limited", "allocations": allocations, "bytes": 4096});
    let cases = [
        (
            "weaker-effects",
            "/roots/0/declared/effects",
            json!(["clock"]),
            "crate::draw",
        ),
        (
            "stronger-effects",
            "/roots/1/declared/effects",
            json!([]),
            "crate::host_time",
        ),
        (
            "weaker-limit",
            "/roots/2/declared/allocation",
            limited(5),
            "crate::copy_frame",
        ),
    ];
    for (name, pointer, value, changed) in cases {
        let mut setup = Setup::new(name);
        json_path(&mut setup.report, pointer, value);
        let outcome = setup.check();
        match outcome.mismatches().as_slice() {
            [
                InventoryMismatch::Changed {
                    path,
                    expected,
                    found,
                },
            ] => {
                assert_eq!(path.as_str(), changed);
                assert_ne!(expected, found);
            }
            other => panic!("{name}: {other:?}"),
        }
        assert!(outcome.stderr.contains("  reviewed: effects("));
    }

    // two spellings that enforce the same are still different declarations
    let mut respelled = Setup::new("respelled");
    let zero = json!({"kind": "limited", "allocations": 0, "bytes": 0});
    json_path(&mut respelled.report, "/roots/0/declared/allocation", zero);
    let outcome = respelled.check();
    assert_eq!(outcome.mismatches().len(), 1);
    assert!(
        outcome
            .stderr
            .contains("reviewed: effects(), no_alloc(runtime)\n")
    );
    assert!(
        outcome
            .stderr
            .contains("found:    effects(), budget(allocations = 0, bytes = 0, runtime)\n")
    );

    let mut both = Setup::new("mismatch-with-finding");
    fail_draw(
        &mut both.report,
        "BL102",
        json!({"kind": "potential-allocation"}),
        json!({"effects": [], "may_allocate": true, "may_wait": false, "may_vary": false, "unknowns": []}),
    );
    both.expect["roots"].as_array_mut().unwrap().remove(1);
    assert_eq!(both.check().mismatches().len(), 1);
}

#[test]
fn invalid_expectation_files_stop_before_cargo_runs() {
    let cases: [Edit<Value>; 7] = [
        (
            "expect-empty",
            |v| v["roots"] = json!([]),
            "at least one root",
        ),
        ("expect-schema", |v| v["schema"] = json!(3), "schema 3"),
        ("expect-old-schema", |v| v["schema"] = json!(1), "schema 1"),
        (
            "expect-duplicate",
            |v| v["roots"][1]["path"] = json!("crate::draw"),
            "listed more than once",
        ),
        ("expect-unknown", |v| v["note"] = json!(1), "unknown field"),
        ("expect-shape", |v| *v = json!([]), "is invalid"),
        (
            "expect-service",
            |v| v["roots"][0]["effects"] = json!(["disk"]),
            "disk",
        ),
    ];
    for (name, edit, reason) in cases {
        let mut setup = Setup::new(name);
        edit(&mut setup.expect);
        setup.check().tool_failure(reason);
        assert_eq!(setup.calls(), "", "{name}");
    }

    let setup = Setup::new("expect-missing");
    setup.install();
    fs::remove_file(setup.path("expect.json")).unwrap();
    setup
        .run_raw(Path::new(COMMAND), &CHECK)
        .tool_failure("cannot read the expectation file `expect.json`");
}

#[test]
fn an_expectation_file_for_another_build_is_refused() {
    let cases: [Edit<Value>; 4] = [
        (
            "other-package",
            |v| v["package"] = json!("other"),
            "it has package other",
        ),
        (
            "other-target",
            |v| v["target"]["name"] = json!("other"),
            "it has target bin `other`",
        ),
        (
            "other-kind",
            |v| v["target"]["kind"] = json!("lib"),
            "it has target lib `frame-demo`",
        ),
        (
            "other-features",
            |v| v["features"] = json!(["extra"]),
            "it has features [extra], but [] is selected",
        ),
    ];
    for (name, edit, reason) in cases {
        let mut setup = Setup::new(name);
        edit(&mut setup.expect);
        setup.check().tool_failure(reason);
        assert!(!setup.calls().contains("cargo check"), "{name}");
    }
}

#[test]
fn the_built_features_must_equal_the_reviewed_ones() {
    let mut setup = Setup::new("features");
    setup.metadata["resolve"]["nodes"][0]["features"] = json!(["default", "extra"]);
    setup.messages[0]["features"] = json!(["extra"]);
    setup.report["features"] = json!(["extra"]);

    // Cargo built a feature that nobody reviewed
    setup
        .check()
        .tool_failure("it has features [], but [extra] is selected");

    setup.expect["features"] = json!(["extra"]);
    let mut args = CHECK.to_vec();
    args.extend(["--features", "extra", "--no-default-features"]);
    let report = setup.run(&args).complete(0);
    assert_eq!(report.build().features.iter().count(), 1);
    let calls = setup.calls();
    let flags = "--no-default-features --features extra";
    assert!(calls.contains(&format!("--manifest-path Cargo.toml {flags}\n")));
    assert!(calls.contains(&format!(
        "--bin frame-demo {flags} --profile release --message-format=json\n"
    )));

    // the driver saw something else than Cargo reported
    setup.report["features"] = json!([]);
    setup
        .run(&args)
        .tool_failure("expected features [extra], found []");
}

// driver evidence

#[test]
fn reports_of_another_build_are_refused() {
    let other_commit = "0000000000000000000000000000000000000000";
    let cases = [
        ("run-id", "/run_id", json!("earlier-run"), "expected run ID"),
        (
            "package",
            "/package",
            json!("other"),
            "expected package frame-demo, found other",
        ),
        (
            "target-name",
            "/target/name",
            json!("other"),
            "found bin `other`",
        ),
        (
            "target-kind",
            "/target/kind",
            json!("lib"),
            "found lib `frame-demo`",
        ),
        (
            "commit",
            "/compiler_commit",
            json!(other_commit),
            "expected compiler commit",
        ),
        (
            "host",
            "/host",
            json!("aarch64-unknown-linux-gnu"),
            "expected host",
        ),
        (
            "feature-set",
            "/features",
            json!(["extra"]),
            "expected features [], found [extra]",
        ),
        (
            "profile",
            "/profile",
            json!("dev"),
            "expected profile release, found dev",
        ),
        (
            "schema",
            "/schema",
            json!(1),
            "report schema 1 is not supported",
        ),
        (
            "rules",
            "/rules_version",
            json!(2),
            "rules version 2 does not match",
        ),
        ("verdict", "/verdict", json!("fail"), "derived field"),
        ("count", "/stats/roots", json!(4), "derived field"),
        (
            "guard",
            "/roots/0/checks/2/outcome",
            json!("pass"),
            "derived field",
        ),
        (
            "root-twice",
            "/roots/1/path",
            json!("crate::draw"),
            "reported more than once",
        ),
        (
            "hidden-fact",
            "/roots/0/inferred/may_allocate",
            json!(true),
            "do not match its facts",
        ),
    ];
    for (name, pointer, value, reason) in cases {
        let mut setup = Setup::new(&format!("report-{name}"));
        json_path(&mut setup.report, pointer, value);
        setup.check().tool_failure(reason);
    }
}

#[test]
fn a_missing_stale_duplicate_or_corrupt_report_is_refused() {
    let written =
        |after: &str| format!("{WRITE_REPORT}\nset +C\nreport=$(request report_path)\n{after}");
    let twice = format!("{BUILD_ONCE}\n{BUILD_ONCE}");
    // the run directory is private, so its standard output file is the only trace of it
    let planted =
        r#"cp "$ROOT/report.json" "$(dirname "$(readlink "/proc/$$/fd/1")")/report.json""#;
    let cases: [Hook; 8] = [
        (
            "report-missing",
            |s, v| s.on_compile = v,
            String::new(),
            "wrote no report for package `frame-demo`, bin `frame-demo`",
        ),
        (
            "report-planted",
            |s, v| s.on_metadata = v,
            planted.to_owned(),
            "exists before the build",
        ),
        (
            "report-duplicate",
            |s, v| s.on_build = v,
            twice,
            "the build failed",
        ),
        (
            "report-empty",
            |s, v| s.on_compile = v,
            written(r#": > "$report""#),
            "report is invalid",
        ),
        (
            "report-truncated",
            |s, v| s.on_compile = v,
            written(r#"head -c 200 "$ROOT/report.json" > "$report""#),
            "report is invalid",
        ),
        (
            "report-trailing",
            |s, v| s.on_compile = v,
            written(r#"echo '{}' >> "$report""#),
            "trailing characters",
        ),
        (
            "report-text",
            |s, v| s.on_compile = v,
            written(r#"echo done > "$report""#),
            "report is invalid",
        ),
        (
            "report-directory",
            |s, v| s.on_compile = v,
            written(r#"rm "$report"; mkdir "$report""#),
            "cannot access",
        ),
    ];
    for (name, install, code, reason) in cases {
        let mut setup = Setup::new(name);
        install(&mut setup, code);
        setup.check().tool_failure(reason);
    }

    let mut unknown = Setup::new("report-unknown-field");
    unknown.report["note"] = json!(1);
    unknown.check().tool_failure("unknown field `note`");
}

#[test]
fn cargo_must_confirm_one_new_artifact_of_the_target() {
    let cases: [Edit<Vec<Value>>; 7] = [
        (
            "artifact-reused",
            |m| m[0]["fresh"] = json!(true),
            "reused an earlier build",
        ),
        (
            "artifact-missing",
            |m| drop(m.remove(0)),
            "reported 0 artifacts for package `frame-demo`, bin `frame-demo`",
        ),
        (
            "artifact-twice",
            |m| m.insert(0, m[0].clone()),
            "reported 2 artifacts",
        ),
        (
            "artifact-package",
            |m| m[0]["package_id"] = json!("other"),
            "reported 0 artifacts",
        ),
        (
            "artifact-source",
            |m| m[0]["target"]["src_path"] = json!("/work/other.rs"),
            "package `frame-demo`, bin `frame-demo` without a matching driver request",
        ),
        ("build-unfinished", |m| drop(m.pop()), "did not confirm"),
        (
            "build-unsuccessful",
            |m| m[1]["success"] = json!(false),
            "did not confirm",
        ),
    ];
    for (name, edit, reason) in cases {
        let mut setup = Setup::new(name);
        edit(&mut setup.messages);
        setup.check().tool_failure(reason);
    }
}

// failing processes

#[test]
fn a_failed_build_never_counts_as_findings() {
    // the driver already wrote a failing report when the build breaks
    let mut setup = Setup::new("build-failed");
    fail_draw(
        &mut setup.report,
        "BL102",
        json!({"kind": "potential-allocation"}),
        json!({"effects": [], "may_allocate": true, "may_wait": false, "may_vary": false, "unknowns": []}),
    );
    setup.on_build = format!("{BUILD_ONCE}\necho 'error[E0308]: mismatched types' >&2\nexit 101");
    let outcome = setup.check();
    outcome.tool_failure("the build failed, so no contract was judged: cargo check failed");
    assert!(outcome.stderr.contains("error[E0308]: mismatched types"));

    // status 1 of a tool is not status 1 of the command
    setup.on_build = "exit 1".to_owned();
    setup.check().tool_failure("exit status: 1");
}

#[test]
fn killed_processes_are_a_tool_failure() {
    let mut driver = Setup::new("driver-killed");
    driver.on_compile = "kill -9 $$".to_owned();
    driver.check().tool_failure("the build failed");

    let mut cargo = Setup::new("cargo-killed");
    cargo.on_build = format!("{BUILD_ONCE}\nkill -9 $$");
    cargo.check().tool_failure("signal: 9");
}

#[test]
fn a_timeout_stops_the_whole_process_tree() {
    let mut args = CHECK.to_vec();
    args.extend(["--timeout", "1"]);
    let sleep = || "sleep 30; exit 1".to_owned();
    let cases: [Hook; 2] = [
        (
            "timeout-build",
            |s, v| s.on_compile = v,
            sleep(),
            "cargo check did not finish within 1 seconds",
        ),
        (
            "timeout-metadata",
            |s, v| s.on_metadata = v,
            sleep(),
            "cargo metadata did not finish",
        ),
    ];
    for (name, install, code, reason) in cases {
        let mut setup = Setup::new(name);
        // the sleeping grandchild keeps the output pipe of this test open while it lives
        install(&mut setup, code);
        let started = Instant::now();
        setup.run(&args).tool_failure(reason);
        assert!(started.elapsed() < Duration::from_secs(15), "{name}");
    }
}

// selection

#[test]
fn both_commands_explain_a_library_mismatch_before_building() {
    let mut setup = Setup::new("old-library");
    setup.dependency(PACKAGE_ID, "bloodlust", "0.0.9", "bloodlust", None);
    let check = setup.check();
    let inventory = setup.run(&INVENTORY);
    let reason = format!("bloodlust 0.0.9, but bloodlust-checker is {CHECKER_VERSION}");
    check.tool_failure(&reason);
    inventory.unrecorded_failure(&reason);
    for outcome in [check, inventory] {
        assert!(outcome.stderr.contains(&reason));
        assert!(outcome.stderr.contains(&format!(
            "cargo update -p bloodlust@0.0.9 --precise {CHECKER_VERSION}"
        )));
        // the other release can need another compiler, so only its own page has the command
        assert!(outcome.stderr.contains(
            "install checker 0.0.9 as described at https://crates.io/crates/bloodlust-checker/0.0.9"
        ));
        assert!(outcome.stdout.is_empty());
    }
    assert!(!setup.calls().contains("cargo check"));
}

#[test]
fn a_matching_indirect_version_cannot_hide_a_renamed_direct_dependency() {
    let mut setup = Setup::new("renamed-library");
    let helper = setup.dependency(PACKAGE_ID, "helper", "1.0.0", "helper", None);
    setup.dependency(&helper, "bloodlust", CHECKER_VERSION, "bloodlust", None);
    setup.dependency(PACKAGE_ID, "bloodlust", "0.0.9", "contracts", None);
    setup.check().tool_failure("uses bloodlust 0.0.9");
    assert!(!setup.calls().contains("cargo check"));
}

#[test]
fn an_older_indirect_library_does_not_block_the_selected_package() {
    let mut setup = Setup::new("indirect-library");
    let helper = setup.dependency(PACKAGE_ID, "helper", "1.0.0", "helper", None);
    setup.dependency(&helper, "bloodlust", "0.0.9", "bloodlust", None);
    setup.dependency(PACKAGE_ID, "bloodlust", CHECKER_VERSION, "contracts", None);
    assert_eq!(setup.check().complete(0).verdict(), Verdict::Pass);
}

#[test]
fn only_a_direct_runtime_dependency_on_the_package_counts() {
    let mut setup = Setup::new("no-library");
    setup.dependency(PACKAGE_ID, "other", "0.0.9", "bloodlust", None);
    setup.dependency(PACKAGE_ID, "bloodlust", "0.0.9", "tools", Some("build"));
    setup.dependency(PACKAGE_ID, "bloodlust", "0.0.1", "tests", Some("dev"));
    assert_eq!(setup.check().complete(0).verdict(), Verdict::Pass);
}

#[test]
fn unresolvable_selections_are_refused() {
    let cases: [Edit<Value>; 6] = [
        (
            "package-missing",
            |m| m["packages"][0]["name"] = json!("other"),
            "has no package `frame-demo`",
        ),
        (
            "package-outside",
            |m| m["workspace_members"] = json!([]),
            "has no package `frame-demo`",
        ),
        (
            "target-missing",
            |m| m["packages"][0]["targets"][0]["name"] = json!("other"),
            "has no binary `frame-demo` target",
        ),
        (
            "target-example",
            |m| m["packages"][0]["targets"][0]["kind"] = json!(["example"]),
            "has no binary `frame-demo` target",
        ),
        (
            "target-twice",
            |m| {
                let targets = m["packages"][0]["targets"].as_array_mut().unwrap();
                targets.push(targets[0].clone());
            },
            "more than one binary `frame-demo` target",
        ),
        (
            "graph-missing",
            |m| m["resolve"] = Value::Null,
            "did not resolve the features",
        ),
    ];
    for (name, edit, reason) in cases {
        let mut setup = Setup::new(name);
        edit(&mut setup.metadata);
        setup.check().tool_failure(reason);
        assert!(!setup.calls().contains("cargo check"), "{name}");
    }

    let mut unlocked = Setup::new("unlocked");
    unlocked.on_metadata = "echo 'cannot update the lock file' >&2; exit 101".to_owned();
    let outcome = unlocked.check();
    outcome.tool_failure("The lockfile must exist and be up to date");
    assert!(outcome.stderr.contains("cannot update the lock file"));

    let mut garbled = Setup::new("metadata-garbled");
    garbled.metadata = json!({"packages": 1});
    garbled.check().tool_failure("printed invalid data");
}

#[test]
fn libraries_are_selected_by_kind() {
    let mut setup = Setup::new("library");
    let use_library = |setup: &mut Setup, kinds: Value| {
        for target in [
            &mut setup.metadata["packages"][0]["targets"][0],
            &mut setup.messages[0]["target"],
        ] {
            target["name"] = json!("frame_lib");
            target["kind"] = kinds.clone();
            target["crate_types"] = kinds.clone();
        }
        let target = json!({"kind": "lib", "name": "frame_lib"});
        setup.expect["target"] = target.clone();
        setup.report["target"] = target;
        setup.report["profile"] = json!("dev");
    };
    let args = [
        "check",
        "--manifest-path=Cargo.toml",
        "--package=frame-demo",
        "--lib",
        "--all-features",
        "--expect=expect.json",
        "--json=result.json",
    ];

    use_library(&mut setup, json!(["cdylib", "rlib"]));
    let report = setup.run(&args).complete(0);
    assert_eq!(report.build().target.name.as_str(), "frame_lib");
    assert!(
        setup
            .calls()
            .contains("--lib --all-features --profile dev --message-format=json\n")
    );

    use_library(&mut setup, json!(["proc-macro"]));
    setup
        .run(&args)
        .tool_failure("Add the `rlib` crate type or select other packages with `-p`");
}

// environment and toolchain

#[test]
fn wrappers_and_flags_from_the_environment_conflict() {
    let cases = [
        ("RUSTC_WRAPPER", "wrapper conflict: `RUSTC_WRAPPER`"),
        (
            "RUSTC_WORKSPACE_WRAPPER",
            "wrapper conflict: `RUSTC_WORKSPACE_WRAPPER`",
        ),
        (
            "CARGO_BUILD_RUSTC_WRAPPER",
            "wrapper conflict: `CARGO_BUILD_RUSTC_WRAPPER`",
        ),
        (
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
            "wrapper conflict: `CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER`",
        ),
        ("RUSTFLAGS", "flag conflict: `RUSTFLAGS`"),
        (
            "CARGO_ENCODED_RUSTFLAGS",
            "flag conflict: `CARGO_ENCODED_RUSTFLAGS`",
        ),
        (
            "CARGO_BUILD_RUSTFLAGS",
            "flag conflict: `CARGO_BUILD_RUSTFLAGS`",
        ),
        (
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
            "flag conflict: `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS`",
        ),
    ];
    for (name, reason) in cases {
        let mut setup = Setup::new(&format!("env-{name}"));
        setup.env(name, "-Zinline-mir=yes");
        setup.check().tool_failure(reason);
        assert_eq!(setup.calls(), "", "{name}");
    }

    let mut empty = Setup::new("env-empty");
    for (name, _) in cases {
        empty.env(name, "");
    }
    empty.check().complete(0);
}

#[test]
fn only_the_pinned_compiler_is_used() {
    let mut commit = Setup::new("pin-commit");
    commit.commit = "0000000000000000000000000000000000000000".to_owned();
    commit
        .check()
        .tool_failure(&format!("expected commit-hash {COMMIT}, found 00000000"));
    assert_eq!(commit.calls(), "rustc -Vv\n");

    let mut host = Setup::new("pin-host");
    host.host = "aarch64-unknown-linux-gnu".to_owned();
    host.check()
        .tool_failure("expected host x86_64-unknown-linux-gnu, found aarch64");
    assert_eq!(host.calls(), "rustc -Vv\n");

    let mut missing = Setup::new("pin-missing");
    let empty = missing.path("empty");
    missing.env("BLOODLUST_PIN_HOME", empty);
    let outcome = missing.check();
    outcome.tool_failure("toolchain 1.101.0 was not found");
    outcome.tool_failure("https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md");
    assert_eq!(missing.calls(), "");

    let mut cargo_only = Setup::new("pin-cargo-only");
    cargo_only.env("BLOODLUST_PIN_CARGO", "/usr/bin/true");
    cargo_only
        .check()
        .tool_failure("`BLOODLUST_PIN_CARGO` needs `BLOODLUST_PIN_RUSTC`");

    let mut no_cargo = Setup::new("pin-without-cargo");
    let rustc = no_cargo.sysroot().join("bin/rustc");
    no_cargo.env("BLOODLUST_PIN_RUSTC", rustc);
    no_cargo.env("BLOODLUST_PIN_CARGO", "/missing/cargo");
    no_cargo
        .check()
        .tool_failure("`/missing/cargo` does not exist");
}

#[test]
fn the_toolchain_is_found_in_each_documented_place() {
    let mut explicit = Setup::new("find-explicit");
    // a relative path must keep working when Cargo changes the directory
    let rustc = format!("rustup/toolchains/{TOOLCHAIN}/bin/rustc");
    explicit.env("BLOODLUST_PIN_HOME", "/missing");
    explicit.env("BLOODLUST_PIN_RUSTC", &rustc);
    explicit.check().complete(0);
    assert_eq!(
        explicit.build_env("RUSTC").unwrap(),
        explicit.path(&rustc).to_str().unwrap()
    );

    // a proxy on PATH leads to the toolchain itself
    let mut proxy = Setup::new("find-path");
    let rustc = proxy.sysroot().join("bin/rustc");
    proxy.script(
        &proxy.path("proxy/rustc"),
        &format!("exec '{}' \"$@\"", rustc.display()),
    );
    let path = format!("{}:/usr/bin:/bin", proxy.path("proxy").display());
    proxy.env("BLOODLUST_PIN_HOME", "");
    proxy.env("RUSTUP_HOME", proxy.path("rustup"));
    proxy.env("PATH", path);
    proxy.check().complete(0);
    assert_eq!(proxy.build_env("RUSTC").unwrap(), rustc.to_str().unwrap());
}

#[test]
fn the_driver_is_found_and_started_before_cargo_runs() {
    let mut on_path = Setup::new("driver-path");
    let path = format!("{}:/usr/bin:/bin", on_path.path("driver").display());
    on_path.env("BLOODLUST_DRIVER", "");
    on_path.env("PATH", path);

    // the copied command has no other build product next to it
    let sibling = on_path.path("bin/cargo-bloodlust");
    {
        let _guard = lock_executables();
        fs::create_dir_all(sibling.parent().unwrap()).unwrap();
        fs::copy(COMMAND, &sibling).unwrap();
    }
    on_path.install();
    on_path.run_raw(&sibling, &CHECK).complete(0);

    // the driver next to the command wins over one on PATH
    on_path.script(
        &sibling.with_file_name("bloodlust-driver"),
        "echo 'librustc_driver.so: cannot open shared object file' >&2\nexit 127",
    );
    fs::remove_file(on_path.path("calls")).unwrap();
    let outcome = on_path.run_raw(&sibling, &CHECK);
    outcome.tool_failure("bloodlust-driver failed with exit status: 127");
    assert!(outcome.stderr.contains("librustc_driver.so"));
    assert!(!on_path.calls().contains("cargo"));

    // a driver that swallows requests cannot stand in for the compiler
    on_path.script(&sibling.with_file_name("bloodlust-driver"), "exit 0");
    on_path
        .run_raw(&sibling, &CHECK)
        .tool_failure("did not forward a version request");

    let mut missing = Setup::new("driver-missing");
    missing.env("BLOODLUST_DRIVER", "/missing/driver");
    missing
        .check()
        .tool_failure("`/missing/driver` does not exist");
}

/// Uses the Cargo and compiler that built this test, because only a real Cargo reads its
/// configuration files. The compiler stand-in changes nothing but the reported commit
#[test]
fn real_cargo_ignores_the_wrapper_and_build_dir_of_its_configuration() {
    let cargo = PathBuf::from(env::var_os("CARGO").expect("run this test with Cargo"));
    let real_rustc = cargo.with_file_name("rustc");
    let mut setup = Setup::new("ambient");
    setup.install();

    let write = |name: &str, text: &str| {
        let path = setup.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "Cargo.toml",
        "[package]\nname = \"ambient-demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         [features]\ndefault = [\"fast\"]\nfast = []\nslow = []\n\n[workspace]\n",
    );
    write(
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"ambient-demo\"\nversion = \"0.1.0\"\n",
    );
    write(
        "src/lib.rs",
        "#[cfg(not(from_config))]\ncompile_error!(\"configured flags were lost\");\n",
    );
    let shared = setup.path("shared-build");
    let wrapper = setup.path("ambient-wrapper");
    write(
        ".cargo/config.toml",
        &format!(
            "[build]\nbuild-dir = {shared:?}\nrustc-wrapper = {wrapper:?}\n\
             rustc-workspace-wrapper = {wrapper:?}\nrustflags = [\"--cfg\", \"from_config\"]\n"
        ),
    );
    setup.script(&wrapper, "touch \"$ROOT/wrapper-ran\"\nexit 1");
    let rustc = setup.path("rustc");
    setup.script(
        &rustc,
        &format!(
            "case \"$1\" in\n-vV|-Vv) '{0}' -vV | sed 's/^commit-hash: .*/commit-hash: {COMMIT}/' ;;\n\
             *) exec '{0}' \"$@\" ;;\nesac",
            real_rustc.display()
        ),
    );
    setup.script(
        &setup.path("driver/bloodlust-driver"),
        &format!(
            "case \"$*\" in\n*'--crate-name ambient_demo '*'--target {HOST}'*)\n\"$@\" || exit\n\
             {WRITE_REPORT} ;;\n*) exec \"$@\" ;;\nesac"
        ),
    );

    let target = json!({"kind": "lib", "name": "ambient_demo"});
    for value in [&mut setup.expect, &mut setup.report] {
        value["package"] = json!("ambient-demo");
        value["target"] = target.clone();
        value["features"] = json!(["default", "fast"]);
    }
    fs::write(setup.path("expect.json"), setup.expect.to_string()).unwrap();
    fs::write(setup.path("report.json"), setup.report.to_string()).unwrap();
    setup.env("BLOODLUST_PIN_RUSTC", &rustc);
    setup.env("BLOODLUST_PIN_CARGO", &cargo);
    let args = [
        "check",
        "--manifest-path",
        "Cargo.toml",
        "-p",
        "ambient-demo",
        "--lib",
        "--release",
        "--expect",
        "expect.json",
        "--json",
        "result.json",
    ];

    // the configuration is in effect for an ordinary build
    let mut plain = Command::new(&cargo);
    plain
        .args(["build", "--lib", "--locked"])
        .current_dir(&setup.root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", setup.path("home"))
        .env("RUSTC", &real_rustc)
        .stderr(Stdio::null());
    let status = {
        let _guard = lock_executables();
        plain.spawn().unwrap()
    }
    .wait()
    .unwrap();
    assert!(!status.success());
    assert!(setup.path("wrapper-ran").exists());
    fs::remove_file(setup.path("wrapper-ran")).unwrap();
    if shared.exists() {
        fs::remove_dir_all(&shared).unwrap();
    }

    let outcome = setup.run_raw(Path::new(COMMAND), &args);
    outcome.complete(0);
    assert!(!setup.path("wrapper-ran").exists());
    assert!(!shared.exists());

    // real Cargo refuses a feature that the package does not have
    let mut unknown = args.to_vec();
    unknown.extend(["--features", "missing"]);
    setup
        .run_raw(Path::new(COMMAND), &unknown)
        .tool_failure("cannot resolve the workspace");

    // and reports the features of the build itself
    let mut slow = args.to_vec();
    slow.extend(["--no-default-features", "--features", "slow"]);
    setup
        .run_raw(Path::new(COMMAND), &slow)
        .tool_failure("it has features [default, fast], but [slow] is selected");

    // a missing lockfile is never created
    fs::remove_file(setup.path("Cargo.lock")).unwrap();
    setup
        .run_raw(Path::new(COMMAND), &args)
        .tool_failure("cannot resolve the workspace");
    assert!(!setup.path("Cargo.lock").exists());
}

// command line

#[test]
fn invalid_arguments_are_refused_before_anything_runs() {
    let without = |name: &str, count: usize| {
        let at = CHECK.iter().position(|arg| *arg == name).unwrap();
        let mut args = CHECK.to_vec();
        args.drain(at..at + count);
        args
    };
    let with = |extra: &[&'static str]| [&CHECK, extra].concat();
    let mut without_target = without("--bin", 2);
    without_target.push("--lib=yes");

    let cases = [
        (with(&["--bogus"]), "unknown option `--bogus` for `check`"),
        (with(&["--out", "x"]), "unknown option `--out` for `check`"),
        (with(&["-F", "extra"]), "unknown option `-F`"),
        (with(&["--target", HOST]), "`--target` is not supported"),
        (
            with(&["--target=wasm32-wasip1"]),
            "`--target` is not supported",
        ),
        (with(&["--profile=bench"]), "unknown option `--profile`"),
        (with(&["--"]), "unknown option `--`"),
        (with(&["stray"]), "unexpected argument `stray`"),
        (with(&[""]), "unexpected argument ``"),
        (with(&["--workspace"]), "cannot be combined"),
        (with(&["--release"]), "`--release` is given more than once"),
        (with(&["--package", ""]), "`--package` needs a value"),
        (with(&["--features"]), "`--features` needs a value"),
        (with(&["--features="]), "`--features` needs a value"),
        (with(&["--features", "--lib"]), "`--features` needs a value"),
        (with(&["--features", "a,,b"]), "`--features` is invalid"),
        (
            with(&["--features", "a,b,a"]),
            "`a` is listed more than once",
        ),
        (
            with(&["--all-features", "--features", "a"]),
            "`--all-features` cannot be combined",
        ),
        (
            with(&["--all-features", "--no-default-features"]),
            "`--all-features` cannot be combined",
        ),
        (with(&["--timeout", "0"]), "positive number of seconds"),
        (with(&["--timeout", "-1"]), "`--timeout` needs a value"),
        (with(&["--timeout", "soon"]), "not `soon`"),
        (without("--bin", 2), "select one target"),
        (without_target, "`--lib` does not take a value"),
        (
            without("--manifest-path", 2),
            "`--manifest-path` is required",
        ),
        (without("-p", 2), "`--package` is required"),
        (without("--expect", 2), "`--expect` is required"),
    ];
    for (args, reason) in &cases {
        let setup = Setup::new("usage");
        setup.run(args).tool_failure(reason);
        assert_eq!(setup.calls(), "", "{args:?}");
    }

    // an error in front of `--json` is recorded as well
    let setup = Setup::new("usage-order");
    setup
        .run(&["check", "--bogus", "--json", "result.json"])
        .tool_failure("unknown option `--bogus`");
}

#[test]
fn a_build_names_one_executable_and_one_profile() {
    const BUILD: [&str; 12] = [
        "build",
        "--manifest-path",
        "Cargo.toml",
        "--json",
        "result.json",
        "--expect",
        "expect.json",
        "--release",
        "-p",
        "frame-demo",
        "--bin",
        "frame-demo",
    ];
    let with = |extra: &[&'static str]| [&BUILD, extra].concat();
    let one_bin = "`build` needs exactly one `--bin`";
    let cases = [
        (BUILD[..10].to_vec(), one_bin),
        (with(&["--bin", "other"]), one_bin),
        (
            with(&["-p", "other"]),
            "`build` needs exactly one `--package`",
        ),
        (with(&["--lib"]), "unknown option `--lib` for `build`"),
        (
            with(&["--workspace"]),
            "unknown option `--workspace` for `build`",
        ),
        (
            with(&["--profile", "small"]),
            "`--release` and `--profile` cannot be combined",
        ),
        (
            [&BUILD[..7], &BUILD[8..], &["--profile=../x"]].concat(),
            "the value of `--profile` is invalid",
        ),
        (with(&["--target", HOST]), "`--target` is not supported"),
        (
            with(&["--artifact", "x"]),
            "unknown option `--artifact` for `build`",
        ),
        (
            [&BUILD[..5], &BUILD[7..]].concat(),
            "`--expect` is required",
        ),
    ];
    for (args, reason) in &cases {
        let setup = Setup::new("build-usage");
        setup.run(args).tool_failure(reason);
        assert_eq!(setup.calls(), "", "{args:?}");
    }

    let mut wrapped = Setup::new("build-wrapper");
    wrapped
        .env
        .push(("RUSTC_WRAPPER".to_owned(), "sccache".to_owned()));
    wrapped.run(&BUILD).tool_failure("wrapper conflict");
    assert_eq!(wrapped.calls(), "");

    let setup = Setup::new("verify-usage");
    let report = "result.json";
    for (args, reason) in [
        (&["verify"][..], "`--artifact` is required"),
        (&["verify", "--artifact", "x"], "`--report` is required"),
        (
            &["verify", "--artifact", "x", "--release"],
            "unknown option `--release` for `verify`",
        ),
        (
            &["verify", "--artifact", "x", "--report", report],
            "cannot read `x`",
        ),
        (
            &["verify", "--artifact", report, "--report", report],
            "is no complete report of `cargo bloodlust build`",
        ),
    ] {
        setup.run(args).unrecorded_failure(reason);
    }
}

#[test]
fn failures_without_a_usable_result_file_still_have_status_2() {
    let mut twice = CHECK.to_vec();
    twice.extend(["--json", "other.json"]);
    let cases: [(&[&str], &str); 5] = [
        (&[], "a subcommand is missing"),
        (&["bloodlust"], "a subcommand is missing"),
        (&["bloodlust", "judge"], "unknown subcommand `judge`"),
        (&CHECK[..12], "`--json` needs a value"),
        (&twice, "`--json` is given more than once"),
    ];
    for (args, reason) in cases {
        let setup = Setup::new("usage-unrecorded");
        let outcome = setup.run(args);
        outcome.unrecorded_failure(reason);
        assert_eq!(outcome.result, "result of an earlier run");
        assert!(!setup.path("other.json").exists());
    }

    let mut build = CHECK[..11].to_vec();
    build[1] = "build";
    Setup::new("build-needs-json")
        .run(&build)
        .unrecorded_failure("`--json` is required");
    let help = Setup::new("help").run(&["bloodlust", "--help"]);
    assert!(
        help.stdout
            .contains("--expect <path> [--json <path>] [--timeout <seconds>]")
    );
    assert_eq!(help.code, Some(0));
    assert!(
        help.stdout
            .contains("cargo bloodlust check --manifest-path")
    );
}

#[test]
fn the_version_needs_no_toolchain_or_cache() {
    let setup = Setup::new("version");
    let pin: Value = serde_json::from_str(include_str!("../toolchain-pin.json")).unwrap();
    let expected = format!(
        "bloodlust-checker {} ({})\n",
        env!("CARGO_PKG_VERSION"),
        pin["channel"].as_str().unwrap()
    );
    // nothing was installed and the home directory does not exist
    for args in [&["bloodlust", "--version"][..], &["-V"]] {
        let run = setup.run_raw(Path::new(COMMAND), args);
        assert_eq!(run.code, Some(0), "{}", run.stderr);
        assert_eq!((run.stdout.as_str(), run.stderr.as_str()), (&*expected, ""));
    }
    assert!(!setup.path("home").exists());
}

#[test]
fn the_result_file_never_replaces_an_input() {
    let mut args = CHECK.to_vec();
    args[12] = "./runs/../expect.json";
    let setup = Setup::new("json-is-expect");
    let outcome = setup.run(&args);
    outcome.unrecorded_failure("`--json` would overwrite the file of `--expect`");
    let reviewed = fs::read_to_string(setup.path("expect.json")).unwrap();
    assert_eq!(reviewed, setup.expect.to_string());

    // also when another error comes first
    args.push("--bogus");
    setup.run(&args).unrecorded_failure("unknown option");
    let reviewed = fs::read_to_string(setup.path("expect.json")).unwrap();
    assert_eq!(reviewed, setup.expect.to_string());
}

#[test]
fn an_earlier_result_is_gone_while_a_check_runs() {
    let mut setup = Setup::new("json-earlier");
    setup.on_build = format!("test ! -e \"$ROOT/result.json\" || exit 7\n{BUILD_ONCE}");
    setup.check().complete(0);
}

#[test]
fn a_result_that_cannot_be_written_is_a_failure() {
    let mut args = CHECK.to_vec();
    args[12] = "new/directory/result.json";
    let setup = Setup::new("json-new-directory");
    assert_eq!(setup.run(&args).code, Some(0));
    let written = fs::read_to_string(setup.path(args[12])).unwrap();
    assert!(matches!(
        from_str(&written).unwrap(),
        CheckReport::Complete { .. }
    ));
    // no temporary file stays next to the result
    let files = fs::read_dir(setup.path("new/directory")).unwrap().count();
    assert_eq!(files, 1);

    args[12] = "expect.json/result.json";
    let setup = Setup::new("json-unwritable");
    setup
        .run(&args)
        .unrecorded_failure("cannot write `expect.json/result.json`");
}

// the inventory subcommand

const INVENTORY: [&str; 9] = [
    "bloodlust",
    "inventory",
    "--manifest-path",
    "Cargo.toml",
    "-p",
    "frame-demo",
    "--bin",
    "frame-demo",
    "--release",
];

#[test]
fn inventory_prints_what_check_expects() {
    let mut setup = Setup::new("inventory");
    // listing contracts does not judge them
    fail_draw(
        &mut setup.report,
        "BL102",
        json!({"kind": "potential-allocation"}),
        json!({"effects": [], "may_allocate": true, "may_wait": false, "may_vary": false, "unknowns": []}),
    );
    let printed = setup.run(&INVENTORY);
    assert_eq!(printed.code, Some(0), "{}", printed.stderr);
    let expected: Value = from_str(EXPECT).unwrap();
    assert_eq!(from_str::<Value>(&printed.stdout).unwrap(), expected);
    from_str::<ExpectationFile>(&printed.stdout).unwrap();
    assert!(printed.stderr.contains("without judging them"));

    let mut args = INVENTORY.to_vec();
    args.extend(["--out", "listed.json"]);
    let written = setup.run(&args);
    assert_eq!(written.code, Some(0), "{}", written.stderr);
    assert_eq!(written.stdout, "");
    let listed = fs::read_to_string(setup.path("listed.json")).unwrap();
    assert_eq!(listed, printed.stdout);
    assert_eq!(written.result, "result of an earlier run");
}

#[test]
fn inventory_never_replaces_a_file() {
    let mut setup = Setup::new("inventory-exists");
    setup.expect["roots"].as_array_mut().unwrap().truncate(1);
    let mut args = INVENTORY.to_vec();
    args.extend(["--out", "expect.json"]);
    setup
        .run(&args)
        .unrecorded_failure("`expect.json` already exists and is never overwritten");
    assert_eq!(setup.calls(), "");

    // a file that appears during the build is safe too
    setup.on_build = format!("{BUILD_ONCE}\necho reviewed > \"$ROOT/late.json\"");
    *args.last_mut().unwrap() = "late.json";
    setup
        .run(&args)
        .unrecorded_failure("`late.json` already exists and is never overwritten");
    let late = fs::read_to_string(setup.path("late.json")).unwrap();
    assert_eq!(late, "reviewed\n");

    let reviewed = fs::read_to_string(setup.path("expect.json")).unwrap();
    assert_eq!(reviewed, setup.expect.to_string());
}

#[test]
fn inventory_fails_without_contracts_or_evidence() {
    let mut none = Setup::new("inventory-none");
    none.report["roots"] = json!([]);
    none.report["stats"]["roots"] = json!(0);
    let outcome = none.run(&INVENTORY);
    outcome.unrecorded_failure("has no contracts to list");
    assert_eq!(outcome.stdout, "");

    let mut failed = Setup::new("inventory-failed");
    failed.on_build = "exit 101".to_owned();
    failed
        .run(&INVENTORY)
        .unrecorded_failure("the build failed");

    let mut args = INVENTORY.to_vec();
    args.extend(["--json", "result.json"]);
    let outcome = Setup::new("inventory-json").run(&args);
    outcome.unrecorded_failure("unknown option `--json` for `inventory`");
    assert_eq!(outcome.result, "result of an earlier run");
}

// the review subcommand

const REVIEW: [&str; 11] = [
    "bloodlust",
    "review",
    "--manifest-path",
    "Cargo.toml",
    "-p",
    "frame-demo",
    "--bin",
    "frame-demo",
    "--release",
    "--expect",
    "expect.json",
];

/// Runs `review` and returns its outcome with the expectation file it leaves behind
fn review(setup: &Setup, accept: bool) -> (Outcome, String) {
    let mut args = REVIEW.to_vec();
    if accept {
        args.push("--accept");
    }
    let outcome = setup.run(&args);
    let file = fs::read_to_string(setup.path("expect.json")).unwrap();

    (outcome, file)
}

#[test]
fn review_shows_each_difference_and_writes_only_when_accepted() {
    let mut setup = Setup::new("review");
    let (same, file) = review(&setup, true);
    assert_eq!(same.code, Some(0), "{}", same.stderr);
    assert_eq!(
        same.stdout,
        "package `frame-demo`, bin `frame-demo`\n  3 contracts unchanged\n"
    );
    // nothing to accept leaves the layout of the file alone
    assert_eq!(file, setup.expect.to_string());

    let roots = &mut setup.expect["roots"];
    roots[0]["allocation"] = json!({"kind": "unlimited"});
    roots[1]["path"] = json!("crate::gone");
    setup.expect["features"] = json!(["extra"]);
    let (shown, file) = review(&setup, false);
    assert_eq!(shown.code, Some(2), "{}", shown.stderr);
    assert_eq!(file, setup.expect.to_string());
    let difference = "\
package `frame-demo`, bin `frame-demo`
  features: [extra] becomes []
  ~ crate::draw
      reviewed: effects()
      found:    effects(), no_alloc(runtime)
  - crate::gone: effects(clock)
  + crate::host_time: effects(clock)
  1 contract unchanged
";
    assert_eq!(shown.stdout, difference);
    assert!(shown.stderr.contains("`expect.json` is unchanged"));
    assert_eq!(shown.result, "result of an earlier run");

    // a link keeps pointing at the reviewed file
    let accepted = setup.path("accepted.json");
    let (written, file) = {
        let mut args = REVIEW.to_vec();
        *args.last_mut().unwrap() = "link.json";
        args.push("--accept");
        fs::write(&accepted, setup.expect.to_string()).unwrap();
        std::os::unix::fs::symlink(&accepted, setup.path("link.json")).unwrap();
        let outcome = setup.run(&args);
        (outcome, fs::read_to_string(&accepted).unwrap())
    };
    assert_eq!(written.code, Some(0), "{}", written.stderr);
    assert_eq!(written.stdout, difference);
    assert!(setup.path("link.json").is_symlink());
    assert_eq!(
        from_str::<Value>(&file).unwrap(),
        from_str::<Value>(EXPECT).unwrap()
    );
    setup.expect = from_str(&file).unwrap();
    setup.check().complete(0);
}

#[test]
fn review_brings_a_file_of_the_first_schema_up_to_date() {
    let mut setup = Setup::new("review-first-schema");
    setup.expect["schema"] = json!(1);
    for root in setup.expect["roots"].as_array_mut().unwrap() {
        root.as_object_mut().unwrap().remove("clauses");
    }
    setup.check().tool_failure(
        "expectation schema 1 is not supported, expected 2. `cargo bloodlust review`",
    );

    let (accepted, file) = review(&setup, true);
    assert_eq!(accepted.code, Some(0), "{}", accepted.stderr);
    assert_eq!(
        accepted.stdout,
        "package `frame-demo`, bin `frame-demo`\n  \
         format: schema 1 becomes schema 2\n  3 contracts unchanged\n"
    );
    assert_eq!(
        from_str::<Value>(&file).unwrap(),
        from_str::<Value>(EXPECT).unwrap()
    );

    // the old fields still say what was reviewed
    setup.expect["roots"][0]["copies"] = json!(0);
    setup.expect["roots"][0]["steps"] = json!(true);
    let (shown, _) = review(&setup, false);
    assert_eq!(shown.code, Some(2), "{}", shown.stderr);
    assert!(
        shown.stdout.contains(
            "  ~ crate::draw\n      reviewed: effects(), no_alloc(runtime), no_copy, steps\n      \
             found:    effects(), no_alloc(runtime)\n"
        ),
        "{}",
        shown.stdout
    );
}

#[test]
fn review_never_approves_without_a_readable_file_for_the_target() {
    let cases: [Edit<Value>; 6] = [
        (
            "package",
            |v| v["package"] = json!("other"),
            "it has package other, but frame-demo is selected",
        ),
        (
            "target",
            |v| v["target"]["kind"] = json!("lib"),
            "it has target lib `frame-demo`, but bin `frame-demo` is selected",
        ),
        ("schema", |v| v["schema"] = json!(3), "schema 3"),
        (
            "clause",
            |v| v["roots"][0]["clauses"] = json!([{"kind": "no-unwind"}]),
            "unknown variant `no-unwind`",
        ),
        (
            "field",
            |v| {
                v["schema"] = json!(1);
                v["roots"][0]["limit"] = json!(1);
            },
            "unknown field",
        ),
        (
            "limit",
            |v| {
                v["schema"] = json!(1);
                for root in v["roots"].as_array_mut().unwrap() {
                    root.as_object_mut().unwrap().remove("clauses");
                }
                v["roots"][0]["copies"] = json!(null);
            },
            "invalid type: null, expected u64",
        ),
    ];
    for (name, edit, reason) in cases {
        let mut setup = Setup::new(&format!("review-invalid-{name}"));
        edit(&mut setup.expect);
        let (outcome, file) = review(&setup, true);
        outcome.unrecorded_failure(reason);
        assert_eq!(file, setup.expect.to_string());
    }

    let mut args = REVIEW.to_vec();
    *args.last_mut().unwrap() = "missing.json";
    args.push("--accept");
    let setup = Setup::new("review-missing");
    setup
        .run(&args)
        .unrecorded_failure("cannot read the expectation file `missing.json`");
    assert_eq!(setup.calls(), "");
    assert!(!setup.path("missing.json").exists());
}

/// The driver stand-in leaves a dependency behind, then records whether it was reused
fn cached_setup(name: &str) -> Setup {
    let mut setup = Setup::new(name);
    setup.on_build = format!(
        r#"set -e
mkdir -p "$CARGO_BUILD_BUILD_DIR"
file="$CARGO_BUILD_BUILD_DIR/dependency"
if test -f "$file"; then cat "$file" > "$ROOT/reused"; else echo cold > "$ROOT/reused"; fi
echo warm > "$file"
if test -e "$ROOT/interrupt"; then echo broken > "$file"; kill -9 $$; fi
{BUILD_ONCE}"#
    );
    setup.install();
    setup
}

fn assert_cache(setup: &Setup, expected: &str) -> PathBuf {
    setup.run_raw(Path::new(COMMAND), &CHECK).complete(0);
    assert_eq!(
        fs::read_to_string(setup.path("reused")).unwrap().trim(),
        expected
    );
    PathBuf::from(setup.build_env("CARGO_BUILD_BUILD_DIR").unwrap())
}

#[test]
fn an_interrupted_or_replaced_generation_is_never_reused() {
    let setup = cached_setup("interrupted");
    let first = assert_cache(&setup, "cold");
    assert_eq!(assert_cache(&setup, "warm"), first);
    let file = first.join("dependency");
    let modified = file.metadata().unwrap().modified().unwrap();
    fs::write(&file, "fake\n").unwrap();
    fs::File::open(&file)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let next = assert_cache(&setup, "cold");
    assert_ne!(next, first);

    fs::write(setup.path("interrupt"), "").unwrap();
    setup
        .run_raw(Path::new(COMMAND), &CHECK)
        .tool_failure("signal: 9");
    fs::remove_file(setup.path("interrupt")).unwrap();
    // even a byte-for-byte restoration must not let a surviving writer share the directory
    fs::write(next.join("dependency"), "warm\n").unwrap();
    assert_ne!(assert_cache(&setup, "cold"), next);
}

#[test]
fn a_compiler_driver_or_build_environment_change_starts_clean() {
    let mut setup = cached_setup("environment");
    assert_cache(&setup, "cold");
    assert_cache(&setup, "warm");
    for (key, value) in [
        ("SHLVL", "2"),
        ("_", "/usr/bin/cargo"),
        ("OLDPWD", "/tmp"),
        ("TMUX_PANE", "%42"),
        ("SSH_TTY", "/dev/pts/3"),
        ("HOMEBASED_TASK_ID", "second"),
        ("CI_JOB_ID", "123"),
    ] {
        setup.env(key, value);
    }
    assert_cache(&setup, "warm");
    setup.env("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER", "ld.lld");
    assert_cache(&setup, "cold");
    assert_cache(&setup, "warm");
    for tool in [
        setup.sysroot().join("bin/rustc"),
        setup.sysroot().join("bin/cargo"),
        setup.path("driver/bloodlust-driver"),
    ] {
        let mut text = fs::read_to_string(&tool).unwrap();
        text.push_str("\n# replacement binary\n");
        let _guard = lock_executables();
        fs::write(&tool, text).unwrap();
        drop(_guard);
        assert_cache(&setup, "cold");
        assert_cache(&setup, "warm");
    }
}

#[test]
fn a_second_writer_waits_within_its_deadline() {
    let setup = cached_setup("locked");
    let build = assert_cache(&setup, "cold");
    let slot = fs::File::open(build.parent().unwrap().parent().unwrap()).unwrap();
    slot.lock().unwrap();
    let mut args = CHECK.to_vec();
    args.extend(["--timeout", "1"]);
    setup
        .run_raw(Path::new(COMMAND), &args)
        .tool_failure("waiting for another check");
    drop(slot);
    assert_eq!(assert_cache(&setup, "warm"), build);
}

/// Cargo reuses a target while its request exists, so the next run must not start before that ends
#[test]
fn a_build_is_offered_only_after_its_request_is_gone() {
    let mut setup = cached_setup("request");
    let usual = setup.on_build.clone();
    setup.on_build = format!("{usual}\nchmod 555 \"$(dirname \"$BLOODLUST_DRIVER_REQUEST\")\"");
    setup.install();
    let output = setup.command(Path::new(COMMAND), &CHECK).output().unwrap();
    let request = PathBuf::from(setup.build_env("BLOODLUST_DRIVER_REQUEST").unwrap());
    let run = request.parent().unwrap();
    // before any assertion, as a failed test must not leave a directory that no later run can delete
    fs::set_permissions(run, Permissions::from_mode(0o700)).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("cannot save dependencies"), "{stderr}");
    assert!(request.exists(), "the request was not protected");

    fs::remove_dir_all(run).unwrap();
    setup.on_build = usual;
    setup.install();
    assert_cache(&setup, "cold");
    assert_cache(&setup, "warm");
}

#[test]
fn cargo_options_do_not_share_a_build_directory() {
    let mut setup = cached_setup("options");
    let original = assert_cache(&setup, "cold");
    let mut args = CHECK.to_vec();
    args.push("--no-default-features");
    setup.run_raw(Path::new(COMMAND), &args).complete(0);
    let other = PathBuf::from(setup.build_env("CARGO_BUILD_BUILD_DIR").unwrap());
    assert_ne!(original, other);
    assert_eq!(assert_cache(&setup, "warm"), original);

    setup.report["profile"] = json!("dev");
    setup.install();
    let dev = CHECK
        .into_iter()
        .filter(|arg| *arg != "--release")
        .collect::<Vec<_>>();
    setup.run_raw(Path::new(COMMAND), &dev).complete(0);
    let dev = PathBuf::from(setup.build_env("CARGO_BUILD_BUILD_DIR").unwrap());
    assert_ne!(dev, original);
    assert_ne!(dev, other);

    setup.report["profile"] = json!("release");
    let target = json!({"kind":"bin","name":"other"});
    setup.report["target"] = target.clone();
    setup.expect["target"] = target;
    setup.metadata["packages"][0]["targets"][0]["name"] = json!("other");
    setup.messages[0]["target"]["name"] = json!("other");
    setup.install();
    let mut other_target = CHECK;
    other_target[7] = "other";
    setup.run_raw(Path::new(COMMAND), &other_target).complete(0);
    assert_ne!(
        PathBuf::from(setup.build_env("CARGO_BUILD_BUILD_DIR").unwrap()),
        original
    );
}

#[test]
fn cache_links_inside_the_generation_are_checked_by_name_and_content() {
    let mut setup = cached_setup("links");
    setup.on_build = format!(
        r#"{}
ln -sf dependency "$CARGO_BUILD_BUILD_DIR/alias""#,
        setup.on_build
    );
    setup.install();
    let first = assert_cache(&setup, "cold");
    assert_eq!(first, assert_cache(&setup, "warm"));
    let alias = first.join("alias");
    fs::remove_file(&alias).unwrap();
    symlink("./dependency", &alias).unwrap();
    let second = assert_cache(&setup, "cold");
    assert_ne!(first, second);
    assert_eq!(second, assert_cache(&setup, "warm"));
    fs::remove_file(second.join("alias")).unwrap();
    symlink(setup.path("result.json"), second.join("alias")).unwrap();
    assert_ne!(assert_cache(&setup, "cold"), second);
}

#[test]
fn cache_permission_errors_use_an_ephemeral_build() {
    let mut setup = cached_setup("permission");
    assert_cache(&setup, "cold");
    setup.env("BLOODLUST_CACHE_DIR", "/sys/bloodlust-test");
    let run = setup.run_raw(Path::new(COMMAND), &CHECK);
    run.complete(0);
    assert_eq!(run.stderr.matches("warning:").count(), 1, "{}", run.stderr);
    assert!(run.stderr.contains("temporary build"), "{}", run.stderr);
    let temporary = assert_cache(&setup, "cold");
    assert!(temporary.starts_with(setup.path("runs")));
    assert!(!temporary.exists());
}

#[test]
fn the_cache_has_one_absolute_path_even_when_the_setting_goes_through_a_parent() {
    let mut setup = cached_setup("parent");
    fs::create_dir(setup.path("sub")).unwrap();
    setup.env("BLOODLUST_CACHE_DIR", "sub/../kept");
    let first = assert_cache(&setup, "cold");
    assert!(first.starts_with(setup.path("kept").canonicalize().unwrap()));
    assert_eq!(assert_cache(&setup, "warm"), first);
}

#[test]
fn an_unusable_usual_cache_is_replaced_and_a_chosen_one_is_an_error() {
    let mut setup = cached_setup("location");
    let entry = assert_cache(&setup, "cold");
    let entry = entry.parent().unwrap().parent().unwrap().to_owned();
    let file = setup.path("expect.json").to_str().unwrap().to_owned();

    for (variables, reason) in [
        // an empty variable counts as missing
        ([("HOME", ""), ("XDG_CACHE_HOME", "")], "HOME"),
        ([("HOME", &file), ("XDG_CACHE_HOME", "")], "Not a directory"),
        ([("XDG_CACHE_HOME", &file), ("_", "")], "Not a directory"),
    ] {
        setup.env.clear();
        for (name, value) in variables {
            setup.env(name, value);
        }
        let run = setup.run_raw(Path::new(COMMAND), &CHECK);
        run.complete(0);
        assert_eq!(run.stderr.matches("warning:").count(), 1, "{}", run.stderr);
        assert!(run.stderr.contains(reason), "{}", run.stderr);
        assert!(run.stderr.contains("temporary build"), "{}", run.stderr);
        assert!(assert_cache(&setup, "cold").starts_with(setup.path("runs")));
    }

    setup.env.clear();
    let chosen = format!("{file}/cache");
    setup.env("BLOODLUST_CACHE_DIR", &chosen);
    let run = setup.run_raw(Path::new(COMMAND), &CHECK);
    run.tool_failure(&format!(
        "Check BLOODLUST_CACHE_DIR: `{chosen}`: Not a directory"
    ));

    // the place is fine here, but its content was replaced
    setup.env.clear();
    fs::remove_dir_all(&entry).unwrap();
    symlink(setup.path("sub"), &entry).unwrap();
    setup
        .run_raw(Path::new(COMMAND), &CHECK)
        .tool_failure("the cache entry must be a directory");
}

#[test]
fn a_build_script_that_prevents_reuse_is_named() {
    let mut setup = cached_setup("scripts");
    let ids = ["quote", "zeta", "anyhow"]
        .map(|name| setup.dependency(PACKAGE_ID, name, "1.0.0", name, None));
    let script = |id: &String| {
        json!({
            "reason": "build-script-executed", "package_id": id, "linked_libs": [],
            "linked_paths": [], "cfgs": [], "env": [], "out_dir": "/work/out",
        })
    };
    let artifact = setup.messages.clone();
    for (count, subject) in [
        (1, "`quote` runs a build script"),
        (2, "`quote` and 1 other package run build scripts"),
        (3, "`anyhow` and 2 other packages run build scripts"),
    ] {
        setup.messages = ids.iter().take(count).map(script).collect();
        // one script can run for the host and for the target
        setup.messages.push(script(&ids[0]));
        setup.messages.extend(artifact.clone());
        setup.install();
        for _ in 0..2 {
            assert_cache(&setup, "cold");
            let run = setup.run_raw(Path::new(COMMAND), &CHECK);
            run.complete(0);
            let note = format!(
                "note: {subject} from editable sources, so editable dependencies are checked again each time\n"
            );
            assert_eq!(run.stderr.matches(&note).count(), 1, "{}", run.stderr);
            assert_eq!(run.stderr.matches("note: ").count(), 2, "{}", run.stderr);
        }
    }
    setup.messages = artifact;
    setup.install();
    assert_cache(&setup, "cold");
    let run = setup.run_raw(Path::new(COMMAND), &CHECK);
    assert!(!run.stderr.contains("build script"), "{}", run.stderr);
}

/// Returns a compiler message of the target as Cargo prints it
fn compiler_message(text: &str) -> String {
    json!({
        "reason": "compiler-message", "package_id": PACKAGE_ID,
        "manifest_path": "/work/frame-demo/Cargo.toml",
        "target": {
            "name": "frame-demo", "kind": ["bin"], "crate_types": ["bin"],
            "src_path": "/work/frame-demo/src/main.rs", "edition": "2024",
        },
        "message": {
            "message": text, "code": null, "level": "warning", "spans": [], "children": [],
            "rendered": format!("{text}\n"),
        },
    })
    .to_string()
}

#[test]
fn compiler_messages_appear_once_and_while_cargo_runs() {
    let mut setup = Setup::new("live");
    let first = compiler_message("first message");
    let (start, end) = first.split_at(first.len() / 2);
    let last = compiler_message("last message");
    // an unfinished line must wait for its end, and a stray process must not hold up the command
    setup.on_build = format!(
        r#"printf '%s' '{start}'
sleep 0.1
printf '%s\n' '{end}'
sleep 30 &
tries=0
until test -e "$ROOT/seen"; do
    tries=$((tries + 1))
    test $tries -lt 200 || exit 1
    sleep 0.1
done
{BUILD_ONCE}
printf '%s\n' '{last}'"#
    );
    setup.install();
    let started = Instant::now();
    let mut child = spawn(&mut setup.command(Path::new(COMMAND), &CHECK));
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut text = String::new();
    while !text.contains("first message") {
        assert_ne!(stderr.read_line(&mut text).unwrap(), 0, "{text}");
    }
    assert!(child.try_wait().unwrap().is_none());
    fs::write(setup.path("seen"), "").unwrap();
    stderr.read_to_string(&mut text).unwrap();
    setup.finish(child).complete(0);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(text.matches("first message").count(), 1, "{text}");
    assert_eq!(text.matches("last message").count(), 1, "{text}");
    assert!(text.find("last message") < text.find("result: pass"));
}

#[test]
fn compiler_messages_stay_above_later_lines_of_cargo() {
    let mut setup = Setup::new("live-order");
    let message = compiler_message("message NUMBER.");
    let (start, end) = message.split_once("NUMBER").unwrap();
    let (middle, end) = end.split_once("NUMBER").unwrap();
    // without a pause, many pairs fall between two looks at the output
    setup.on_build = format!(
        r#"{BUILD_ONCE}
number=0
while test $number -lt 5000; do
    printf '%s\n' '{start}'"$number"'{middle}'"$number"'{end}'
    echo "summary $number." >&2
    number=$((number + 1))
done"#
    );
    let run = setup.check();
    run.complete(0);
    let mut messages = HashSet::new();
    let mut summaries = 0;
    for line in run.stderr.lines() {
        if let Some(number) = line.strip_prefix("message ") {
            assert!(messages.insert(number), "message {number} appears twice");
        } else if let Some(number) = line.strip_prefix("summary ") {
            assert!(messages.contains(number), "summary {number} is too early");
            assert_eq!(number, format!("{summaries}."));
            summaries += 1;
        }
    }
    assert_eq!((messages.len(), summaries), (5000, 5000));
}

#[test]
fn compiler_messages_survive_a_timeout() {
    let mut setup = Setup::new("live-timeout");
    let whole = compiler_message("whole message");
    let cut = compiler_message("cut message");
    let cut = &cut[..cut.len() - 1];
    setup.on_build = format!("printf '%s\\n' '{whole}'\nprintf '%s' '{cut}'\nsleep 30");
    let mut args = CHECK.to_vec();
    args.extend(["--timeout", "1"]);
    let run = setup.run(&args);
    run.tool_failure("cargo check did not finish within 1 seconds");
    assert_eq!(run.stderr.matches("whole message").count(), 1);
    assert!(!run.stderr.contains("cut message"), "{}", run.stderr);

    // many messages arrive between the last look at the output and the end of Cargo
    setup.on_build =
        format!("while :; do printf '%s\\n' '{whole}'; echo x >> \"$ROOT/written\"; done");
    let run = setup.run(&args);
    run.tool_failure("cargo check did not finish within 1 seconds");
    let shown = run.stderr.matches("whole message").count();
    let written = fs::read_to_string(setup.path("written"))
        .unwrap()
        .lines()
        .count();
    // the loop can be stopped between its two commands
    assert!(
        (written..=written + 1).contains(&shown),
        "{shown} of {written}"
    );
}

#[test]
fn messages_follow_the_color_settings_of_cargo() {
    const PLAIN: &str = " --message-format=json\n";
    const COLORED: &str = " --message-format=json-diagnostic-rendered-ansi\n";

    /// Color setting in the environment, in a configuration file, and `NO_COLOR`
    type Settings = [&'static str; 3];

    let cases: [(Settings, &str, &str); 8] = [
        (["", "", ""], PLAIN, COLORED),
        (["auto", "", ""], PLAIN, COLORED),
        (["always", "never", "1"], COLORED, COLORED),
        (["never", "always", ""], PLAIN, PLAIN),
        (["", "always", "1"], COLORED, COLORED),
        (["", "never", ""], PLAIN, PLAIN),
        (["", "auto", ""], PLAIN, COLORED),
        (["", "", "1"], PLAIN, PLAIN),
    ];
    let mut setup = Setup::new("color");
    let build = setup.on_build.clone();
    for ([variable, configured, no_color], piped, terminal) in cases {
        fs::create_dir_all(setup.path(".cargo")).unwrap();
        let config = if configured.is_empty() {
            String::new()
        } else {
            format!("[term]\ncolor = {configured:?}\n")
        };
        fs::write(setup.path(".cargo/config.toml"), config).unwrap();
        setup.on_build =
            format!("rm \"$ROOT/calls\"; echo \"cargo $*\" > \"$ROOT/calls\"\n{build}");
        setup.env.clear();
        setup
            .env("CARGO_TERM_COLOR", variable)
            .env("NO_COLOR", no_color)
            .env("TERM", "xterm");
        setup.install();

        let run = setup.run_raw(Path::new(COMMAND), &CHECK);
        run.complete(0);
        assert!(!run.stderr.contains("not set"), "{}", run.stderr);
        assert!(setup.calls().contains(piped), "{variable} {configured}");

        let command = format!("'{COMMAND}' {}", CHECK.join(" "));
        let script = ["--quiet", "--return", "--command", &command, "/dev/null"];
        setup
            .run_raw(Path::new("/usr/bin/script"), &script)
            .complete(0);
        assert!(setup.calls().contains(terminal), "{variable} {configured}");
    }
    setup.env("TERM", "dumb").env("NO_COLOR", "");
    setup.install();
    let command = format!("'{COMMAND}' {}", CHECK.join(" "));
    let script = ["--quiet", "--return", "--command", &command, "/dev/null"];
    setup
        .run_raw(Path::new("/usr/bin/script"), &script)
        .complete(0);
    assert!(setup.calls().contains(PLAIN));
}

#[path = "command_protocol/obligations.rs"]
mod obligations;

#[test]
fn a_repeated_copy_shows_the_loop_once_and_keeps_every_step_in_json() {
    let mut setup = Setup::new("repeated-copy");
    fail_draw(
        &mut setup.report,
        "BL102",
        json!({"kind":"potential-allocation"}),
        json!({"effects":[], "may_allocate":true, "may_wait": false, "may_vary": false, "unknowns":[]}),
    );
    let point = |line| json!({"function":"crate::draw","site":{"file":"src/main.rs","line":line,"column":17}});
    let cycle = json!([point(13), point(15), point(10), point(11), point(13)]);
    let repeated = json!({"kind":"repeated", "recursive":false, "cycle":cycle});
    let counts = json!({"allocations":repeated,"copies":repeated,"relocations":{"kind":"finite","maximum":0}});
    let bounds =
        json!({"kind":"checked","prefixes":counts,"returns":counts,"steps":null,"operations":[]});
    setup.report["roots"][0]["bounds"] = bounds.clone();
    let outcome = setup.check();
    outcome.complete(1);
    let saved: Value = from_str(&outcome.result).unwrap();
    assert_eq!(saved["report"]["roots"][0]["bounds"], bounds);
    let lines = outcome
        .stderr
        .split_once("  allocation requests on return:")
        .unwrap()
        .1;
    let (counts, _) = lines.split_once("pass crate::").unwrap();
    assert_eq!(
        counts,
        concat!(
            " no bound, loop 1\n",
            "    counted at src/main.rs:13:17, loop also at src/main.rs:10:17 (full path in `--json`)\n",
            "  logical copies on return: no bound, loop 1\n",
            "  relocations on return: at most 0\n",
            "  allocation requests including unwind and unfinished calls: no bound, loop 1\n",
            "  logical copies on all paths (independent of machine traffic): no bound, loop 1\n",
            "  relocations on all paths: at most 0\n",
        )
    );
}

#[test]
fn steps_list_local_calls_and_keep_the_closed_walk_even_under_a_gap() {
    let mut setup = Setup::new("cycle-places");
    let zero = json!({"kind":"finite","maximum":0});
    let counts = json!({"allocations":zero, "copies":zero, "relocations":zero});
    let site = |line| json!({"file":"src/main.rs","line":line,"column":5});
    let point = |line| json!({"function":"scene::spin","site":site(line)});
    let cycles = json!([[point(22), point(23), point(22)]]);
    let place = |line| {
        json!({
            "place":0, "operation":"scene::spin", "rule":null, "site":site(22),
            "steps":[{"callee":"scene::draw","owner":"dependency","kind":"call","path":"normal","site":site(line)}]
        })
    };
    let places = json!({"sources":2,"omitted":0,"witnesses":[place(13),place(14)]});
    let clauses = json!([{"kind":"steps"}]);
    setup.expect["roots"][0]["clauses"] = clauses.clone();
    let root = &mut setup.report["roots"][0];
    root["declared"]["clauses"] = clauses;
    root["checks"]
        .as_array_mut()
        .unwrap()
        .push(check("steps", "source", "finding"));
    root["bounds"] = json!({
        "kind":"checked","prefixes":counts,"returns":counts,"operations":[],
        "steps":{"coverage":{"kind":"unticked","cycles":cycles,"places":places},"created":[],"library":[]}
    });
    let mut finding = places;
    finding["code"] = json!("BL105");
    finding["violation"] = json!({"kind":"unmetered-cycle"});
    root["findings"] = json!([finding]);
    root["verdict"] = json!("fail");
    setup.report["stats"]["failed_roots"] = json!(1);
    setup.report["verdict"] = json!("fail");
    let outcome = setup.check();
    outcome.complete(1);
    let saved: Value = from_str(&outcome.result).unwrap();
    assert_eq!(saved["report"]["roots"][0]["findings"], json!([finding]));
    assert!(
        outcome.stderr.contains(concat!(
            "  BL105 loop or recursion can skip every successful tick, in 2 places\n",
            "    calls scene::draw at src/main.rs:13:5\n",
            "      reaches scene::spin at src/main.rs:22:5\n",
            "    calls scene::draw at src/main.rs:14:5\n",
            "      reaches scene::spin at src/main.rs:22:5\n",
        )),
        "{}",
        outcome.stderr
    );

    let root = &mut setup.report["roots"][0];
    let at = json!({"function":"crate::draw","site":site(18)});
    root["bounds"]["steps"]["coverage"] =
        json!({"kind":"unknown","cycles":cycles,"reason":"inline-assembly","at":at});
    root["checks"][3]["outcome"] = json!("unsupported");
    root["findings"] = json!([{"code":"BL202","violation":{"kind":"unknown-steps","reason":"inline-assembly"},"paths":[[at]]}]);
    let outcome = setup.check();
    outcome.complete(1);
    let saved: Value = from_str(&outcome.result).unwrap();
    assert_eq!(
        saved["report"]["roots"][0]["bounds"]["steps"]["coverage"]["cycles"],
        cycles
    );
    assert!(
        outcome
            .stderr
            .contains("  known cycles without a charge: 1. Use `--json <path>` for the paths\n"),
        "{}",
        outcome.stderr
    );
    assert!(!outcome.stderr.contains("BL105"));
}

#[test]
fn suggestions_isolate_a_defect_and_refuse_a_different_run() {
    use bloodlust_checker::{
        facts::{FactsReport, suggest::suggest},
        graph::{self, Fact, GraphBuilder, NodeBody, Observation, Owner, Root},
        quantities::{Count, Counts, Quantities},
    };

    let mut setup = Setup::new("suggest");
    let mut checked = setup.report.clone();
    let body = |path| {
        json!({
            "key": {"path":path, "closures":[], "arguments":[]},
            "scope": {"kind":"concrete"},
            "inferred": checked["roots"][0]["inferred"],
            "counts": {"allocations": Count::Finite { maximum: 0 }, "copies": Count::Finite { maximum: 0 }},
            "places": [], "runs": []
        })
    };
    let mut facts = json!({
        "schema": 1, "run_id":"current", "assumptions":[], "gaps":[],
        "build": {
            "package":"frame-demo", "target": checked["target"], "compiler_commit":COMMIT,
            "host":HOST, "features":[], "profile":"release", "rules_version":checked["rules_version"]
        },
        "bodies":[body("crate::bad"), body("crate::good")]
    });
    let report: FactsReport = serde_json::from_value(facts.clone()).unwrap();
    let mut builder = GraphBuilder::new();
    for proposal in suggest(&report).map(Result::unwrap) {
        let path = proposal.path().clone();
        let entry = builder.intern(path.to_string(), Owner::Local);
        let observations = if path.as_str() == "crate::bad" {
            vec![Observation {
                fact: Fact::MayWait,
                rule: None,
                operation: "wait_for_work".into(),
                site: None,
            }]
        } else {
            vec![]
        };
        builder
            .describe(
                entry,
                NodeBody::Analyzed {
                    observations,
                    edges: vec![],
                },
            )
            .unwrap();
        builder.add_root(Root {
            path,
            entry,
            contract: proposal.contract().clone(),
        });
    }
    let roots = graph::analyze(&builder.finish().unwrap())
        .into_iter()
        .map(|root| {
            root.with_bounds(Quantities::Checked {
                prefixes: Box::new(Counts {
                    allocations: Count::Finite { maximum: 0 },
                    copies: Count::Finite { maximum: 0 },
                    relocations: Count::Finite { maximum: 0 },
                }),
                operations: vec![],
                returns: None,
                steps: None,
            })
            .unwrap()
        })
        .collect::<Vec<_>>();
    checked["roots"] = json!(roots);
    checked["verdict"] = json!("fail");
    checked["stats"]["roots"] = json!(2);
    checked["stats"]["failed_roots"] = json!(1);
    facts["run_id"] = json!("@RUN_ID@");
    setup.report = json!([facts, {"declared":[], "generated":[], "checked":checked}]);
    setup.on_compile = WRITE_REPORT.replace("run_id)/\"", "run_id)/g\"");
    let args = [
        "facts",
        "-p",
        "frame-demo",
        "--bin",
        "frame-demo",
        "--release",
        "--suggest",
        "--json",
        "result.json",
    ];
    let out = setup.run(&args);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert!(
        out.stdout
            .contains("Suggestion defect for crate::bad: contract did not pass")
            && out.stdout.contains("BL107")
            && out.stdout.contains("wait_for_work"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout
            .contains("Confirmed for crate::good in generated code\n#[bloodlust::contract(")
    );
    assert_eq!(out.stdout.matches("#[bloodlust::contract(").count(), 1);
    assert_eq!(setup.calls().matches("cargo check ").count(), 1);
    setup.report[1]["checked"]["run_id"] = "stale".into();
    let stale = setup.run(&args);
    assert_eq!(stale.code, Some(2));
    assert!(
        stale.stderr.contains("run ID") && stale.stderr.contains("stale"),
        "{}",
        stale.stderr
    );
    assert!(stale.result.is_empty() && stale.stdout.is_empty());
}
