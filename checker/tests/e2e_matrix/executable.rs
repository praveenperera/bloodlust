//! Stack limits in finished executables, and the attempts to get a pass from something else

use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    thread,
};

use bloodlust_checker::{
    machine::{BuildReport, ExecutableReport, Judgment, PanicJudgment, StackBound},
    report::CheckReport,
};
use serde_json::{Value, json};

use crate::{
    Control,
    controls::Area,
    harness::{Consumer, Profile, stable_cargo},
    integration::Sequence,
};

/// Every sequence with its name
pub const JOBS: [(&str, Sequence); 10] = [
    ("limits that hold", limits_that_hold),
    ("limits without a pass", limits_without_a_pass),
    ("panics in the executable", panics_in_the_executable),
    ("another build than the judged one", other_builds),
    ("contracts that changed", changed_contracts),
    ("values that must be finished", values_to_finish),
    ("libraries with one name", libraries_with_one_name),
    ("ordinary builds next to it", ordinary_builds),
    ("files at one place", files_at_one_place),
    ("libraries of another release", libraries_of_another_release),
];

const CODEC: &str = "packet-codec/src/lib.rs";
const AGENT: &str = "packet-agent/src/main.rs";
const EXPECT: &str = "packet-agent/expect.json";

fn control(profile: Profile, name: &str) -> Control {
    Control {
        profile,
        area: Area::Stack,
        name: name.to_owned(),
    }
}

/// Finished `cargo bloodlust build`
struct Built {
    status: Option<i32>,
    result: Value,
    stderr: String,
    /// Result file, for `verify`
    json: PathBuf,
    /// Where the judged program has to be
    program: PathBuf,
}

/// Arguments that differ between the builds of these tests
struct Request<'a> {
    bin: &'a str,
    /// Expectation file below `fixtures/`
    expect: &'a str,
    /// Name of the result file
    json: &'a str,
    /// Options for the profile, and the directory that belongs to them
    profile: (&'a [&'a str], &'a str),
    vars: &'a [(&'a str, &'a str)],
}

impl<'a> Request<'a> {
    fn agent(profile: Profile, json: &'a str) -> Self {
        Self {
            bin: "packet-agent",
            expect: EXPECT,
            json,
            profile: (profile.args(), profile.directory()),
            vars: &[],
        }
    }

    fn run(&self, consumer: &Consumer) -> Built {
        let (output, stderr) = self.output(consumer);
        let json = consumer.path(self.json);
        let text = fs::read(&json).unwrap_or_else(|error| panic!("{error}\n{stderr}"));
        let target = consumer.path("consumer/fixtures/target");

        Built {
            status: output.code(),
            result: serde_json::from_slice(&text).unwrap(),
            stderr,
            json,
            program: target.join("bloodlust").join(self.profile.1).join(self.bin),
        }
    }

    /// Returns the status and the messages, also of a run that cannot write its result
    fn output(&self, consumer: &Consumer) -> (ExitStatus, String) {
        let output = consumer
            .command()
            .envs(self.vars.iter().copied())
            .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
            .args(["build", "-p", "packet-agent", "--bin", self.bin])
            .arg("--manifest-path")
            .arg(consumer.fixtures().join("Cargo.toml"))
            .arg("--expect")
            .arg(consumer.fixtures().join(self.expect))
            .arg("--json")
            .arg(consumer.path(self.json))
            .args(self.profile.0)
            .output()
            .unwrap();

        (output.status, String::from_utf8(output.stderr).unwrap())
    }
}

impl Built {
    /// Returns the judged file, and requires that it is where the report and the output say
    fn report(&self) -> ExecutableReport {
        let report = serde_json::from_value(self.result.clone());
        let Ok(BuildReport::Complete { report, .. }) = report else {
            panic!("{report:?}\n{}", self.stderr);
        };
        assert_eq!(report.path, self.program);
        for line in [
            format!("file: {}\n", self.program.display()),
            format!("sha256: {}\n", report.executable()),
        ] {
            assert!(self.stderr.contains(&line), "{line}\n{}", self.stderr);
        }

        *report
    }

    /// Returns the outcome and the bound of one contract
    fn root(&self, package: &str, path: &str) -> (Judgment, StackBound) {
        let report = self.report();
        let mut targets = report.targets().iter();
        let target = targets
            .find(|target| target.build.package.as_str() == package)
            .unwrap();
        let mut stacks = target.stacks.iter();
        let root = stacks.find(|root| root.path().as_str() == path).unwrap();

        (root.outcome(), root.bound().clone())
    }

    /// Returns the outcome of `no_panic` in one contract, with the answer as text
    fn panic(&self, package: &str, path: &str) -> (PanicJudgment, String) {
        let report = self.report();
        let mut targets = report.targets().iter();
        let target = targets
            .find(|target| target.build.package.as_str() == package)
            .unwrap();
        let mut panics = target.panics.iter();
        let root = panics.find(|root| root.path().as_str() == path).unwrap();

        (root.outcome(), format!("{:?}", root.answer()))
    }

    /// Requires that nothing was judged and that no program is left, and returns the reason
    fn refusal(&self) -> String {
        assert_eq!(self.status, Some(2), "{}", self.stderr);
        assert!(!self.program.exists(), "{}", self.stderr);
        assert!(!self.stderr.contains("result: pass"), "{}", self.stderr);
        match serde_json::from_value(self.result.clone()) {
            Ok(CheckReport::ToolFailure { message, .. }) => message,
            _ => self.stderr.clone(),
        }
    }
}

/// Runs `cargo bloodlust verify`
fn verify(consumer: &Consumer, artifact: &Path, report: &Path) -> (Option<i32>, String) {
    let output = consumer
        .command()
        .args(["verify", "--artifact"])
        .arg(artifact)
        .arg("--report")
        .arg(report)
        .output()
        .unwrap();

    (
        output.status.code(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn run_program(program: &Path) -> String {
    let output = Command::new(program).env_clear().output().unwrap();
    assert!(output.status.success(), "{output:?}");

    String::from_utf8(output.stdout).unwrap()
}

fn check_agent(consumer: &Consumer, profile: Profile) -> String {
    check_agent_status(consumer, profile, 0)
}

fn check_agent_status(consumer: &Consumer, profile: Profile, status: i32) -> String {
    let checked = consumer
        .command()
        .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
        .args(["check", "-p", "packet-agent", "-p", "packet-codec"])
        .args(["--lib", "--bin", "packet-agent", "--manifest-path"])
        .arg(consumer.fixtures().join("Cargo.toml"))
        .arg("--expect")
        .arg(consumer.fixtures().join(EXPECT))
        .arg("--json")
        .arg(consumer.path("check.json"))
        .args(profile.args())
        .output()
        .unwrap();
    let stderr = String::from_utf8(checked.stderr).unwrap();
    assert_eq!(checked.status.code(), Some(status), "{stderr}");
    stderr
}

#[test]
fn check_and_build_share_a_cache_when_a_dependency_becomes_selected() {
    for order in [["check", "build"], ["build", "check"]] {
        let consumer = Consumer::new("cache-selection");
        let inventory: Value =
            serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
        consumer.write("agent.json", &inventory["targets"][0].to_string());
        for step in order.into_iter().cycle().take(4) {
            if step == "check" {
                let checked = consumer
                    .command()
                    .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
                    .args([
                        "check",
                        "-p",
                        "packet-agent",
                        "--bin",
                        "packet-agent",
                        "--release",
                    ])
                    .arg("--manifest-path")
                    .arg(consumer.fixtures().join("Cargo.toml"))
                    .arg("--expect")
                    .arg(consumer.fixtures().join("agent.json"))
                    .arg("--json")
                    .arg(consumer.path("check.json"))
                    .output()
                    .unwrap();
                let text = String::from_utf8(checked.stderr).unwrap();
                assert_eq!(checked.status.code(), Some(0), "{text}");
                assert!(text.contains("pass (source only) crate::decode"), "{text}");
                assert!(!text.contains("crate::checksum"), "{text}");
            } else {
                let built = Request::agent(Profile::Release, "built.json").run(&consumer);
                assert_eq!(built.status, Some(0), "{}", built.stderr);
                assert_eq!(
                    built.root("packet-codec", "crate::checksum").0,
                    Judgment::Pass
                );
                assert_eq!(
                    built.root("packet-agent", "crate::decode").0,
                    Judgment::Pass
                );
            }
        }
    }
}

/// The application and its library hold with optimization, and have no bound without it
fn limits_that_hold(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("stack-holds");
    let stderr = check_agent(&consumer, profile);
    for line in [
        "pass (source only) crate::decode\n",
        "pass (source only) crate::checksum\n",
        "2 stack limits were not judged\n",
    ] {
        assert!(stderr.contains(line), "{line}\n{stderr}");
    }

    let built = Request::agent(profile, "result.json").run(&consumer);
    let outcomes = [
        built.root("packet-agent", "crate::decode"),
        built.root("packet-codec", "crate::checksum"),
    ];
    match profile {
        Profile::Dev => {
            assert_eq!(built.status, Some(1), "{}", built.stderr);
            assert!(outcomes.iter().all(|(own, _)| *own == Judgment::Unknown));
            assert!(built.stderr.contains("help: this build is not optimized"));
        }
        Profile::Release => {
            assert_eq!(built.status, Some(0), "{}", built.stderr);
            for (outcome, bound) in &outcomes {
                assert_eq!(*outcome, Judgment::Pass, "{bound:?}");
            }
            let StackBound::Within { bytes, path } = &outcomes[0].1 else {
                unreachable!("a pass has a bound");
            };
            assert!(*bytes >= 32, "the readings of `decode` are on its stack");
            assert_eq!(path[0].function, "packet_agent::decode");
            assert_eq!(path.iter().map(|frame| frame.bytes).sum::<u64>(), *bytes);
        }
    }
    assert_eq!(run_program(&built.program), "sum 84\n");

    let (status, stderr) = verify(&consumer, &built.program, &built.json);
    assert_eq!(status, built.status, "{stderr}");

    vec![
        control(profile, "source check leaves the limits to the build"),
        control(profile, "application function"),
        control(profile, "library function in the application"),
        control(profile, "verify repeats the result"),
    ]
}

#[test]
fn tracked_stack_limits_include_the_pointer_and_object_adapter() {
    let consumer = Consumer::new("stack-adapter");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    let roots = inventory["targets"][0]["roots"].as_array_mut().unwrap();
    let method = "crate::{impl#0 <u64 as Reader>}::read";
    let mut source = String::new();
    // the seventh argument is the hidden location. The adapter needs space to pass it
    for (name, limit, attribute, condition) in [
        ("callback", 48, "", ", ensures(|r| r == a)"),
        ("exact", 80, "", ", ensures(|r| r == a)"),
        ("tracked", 48, "#[track_caller]", ""),
        ("plain", 48, "", ""),
    ] {
        source.push_str(&format!(
            r#"
            #[contract(effects(), budget(stack = {limit}){condition})]
            {attribute} #[inline(never)]
            fn {name}(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {{
                black_box(&mut [b, c, d, e, f]); a
            }}
        "#
        ));
        let mut clauses = vec![json!({"kind":"stack","limit":limit})];
        if !condition.is_empty() {
            clauses.push(json!({"kind":"ensures","text":"| r | r == a"}));
        }
        roots.push(json!({
            "path":format!("crate::{name}"), "effects":[], "allocation":{"kind":"unlimited"},
            "clauses":clauses
        }));
    }
    roots.push(json!({
        "path":method, "effects":[], "allocation":{"kind":"unlimited"},
        "clauses":[{"kind":"stack","limit":48}]
    }));
    source.push_str(
        r#"
        trait Reader { fn read(&self, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64; }
        impl Reader for u64 {
            #[contract(effects(), budget(stack = 48))]
            #[track_caller] #[inline(never)]
            fn read(&self, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
                black_box(&mut [b, c, d, e, f]); *self
            }
        }
        fn main() {
            type F = fn(u64, u64, u64, u64, u64, u64) -> u64;
            for f in [callback as F, exact, tracked, plain] {
                assert_eq!(black_box(f)(1, 2, 3, 4, 5, 6), 1);
            }
            let reader: &dyn Reader = black_box(&1u64);
            assert_eq!(black_box(reader).read(1, 2, 3, 4, 5), 1);
    "#,
    );
    consumer.edit(AGENT, "fn main() {\n", &source);
    consumer.write(EXPECT, &inventory.to_string());
    let built = Request::agent(Profile::Release, "result.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    assert_eq!(run_program(&built.program), "sum 84\n");
    let report = built.report();
    let adapters = report
        .targets()
        .iter()
        .flat_map(|target| &target.build.stack_adapters)
        .map(|path| path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        adapters,
        ["crate::callback", "crate::exact", "crate::tracked", method]
    );
    for (path, judgment, expected) in [
        ("crate::callback", Judgment::Exceeded, 80),
        ("crate::exact", Judgment::Pass, 80),
        ("crate::tracked", Judgment::Exceeded, 80),
        ("crate::plain", Judgment::Pass, 48),
        (method, Judgment::Exceeded, 64),
    ] {
        let (outcome, bound) = built.root("packet-agent", path);
        assert_eq!(outcome, judgment, "{path} {bound:?}");
        assert!(
            matches!(bound, StackBound::Within { bytes, .. } if bytes == expected),
            "{path} {bound:?}"
        );
    }
    let (status, verified) = verify(&consumer, &built.program, &built.json);
    assert_eq!(status, built.status);
    for text in [&built.stderr, &verified] {
        assert_eq!(
            text.matches("through a function pointer").count(),
            4,
            "{text}"
        );
    }
}

#[test]
fn conditions_and_stack_limits_keep_their_own_evidence() {
    let consumer = Consumer::new("stack-conditions");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    let roots = inventory["targets"][0]["roots"].as_array_mut().unwrap();
    let mut source = String::from("#[contract(requires(n > 0))] fn only(n: u64) -> u64 { n }\n");
    roots.push(json!({
        "path":"crate::only", "effects":null, "allocation":{"kind":"unlimited"},
        "clauses":[{"kind":"requires","text":"n > 0"}]
    }));
    // a retained assertion can enter the panic hook. When both disappear, the array
    // in the closure must still be counted, even if the closure was inlined
    for (name, limit, pre, post, body) in [
        ("entry", 512, "n > 0", "r == n", "n"),
        ("exit", 512, "true", "r > 0", "n"),
        ("fits", 512, "true", "r == n", "black_box(&mut [n; 8]); n"),
        ("small", 1, "true", "r == n", "black_box(&mut [n; 8]); n"),
    ] {
        source.push_str(&format!(
            "#[contract(effects(), budget(stack = {limit}), requires({pre}), ensures(|r| {post}))]\nfn {name}(n: u64) -> u64 {{ {body} }}\n"
        ));
        roots.push(json!({
            "path":format!("crate::{name}"), "effects":[], "allocation":{"kind":"unlimited"},
            "clauses":[{"kind":"stack","limit":limit},{"kind":"requires","text":pre},
                       {"kind":"ensures","text":format!("| r | {post}")}]
        }));
    }
    source.push_str("fn main() {\n    assert_eq!(only(entry(exit(fits(small(2))))), 2);\n");
    consumer.edit(AGENT, "fn main() {\n", &source);
    consumer.write(EXPECT, &inventory.to_string());

    for profile in [Profile::Dev, Profile::Release] {
        let summary = check_agent(&consumer, profile);
        assert!(
            summary.contains("run-time checks not run, 5 stack limits were not judged"),
            "{summary}"
        );
        assert!(
            summary.contains("contracts passed 6, failed 0"),
            "{summary}"
        );
        let check: Value =
            serde_json::from_slice(&fs::read(consumer.path("check.json")).unwrap()).unwrap();
        let agent = check["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["package"] == "packet-agent")
            .unwrap();
        let roots = agent["outcome"]["report"]["roots"].as_array().unwrap();
        let root = |name: &str| {
            roots
                .iter()
                .find(|r| r["path"] == format!("crate::{name}"))
                .unwrap()
        };
        assert_eq!(root("only")["verdict"], "run-time-only");
        for name in ["entry", "exit", "fits", "small"] {
            assert_eq!(root(name)["verdict"], "pass");
            assert_eq!(
                root(name)["checks"],
                json!([
                    {"clause":"services","evidence":"source","outcome":"pass"},
                    {"clause":"stack","evidence":"executable","outcome":"not-run"},
                    {"clause":"requires","evidence":"run-time","outcome":"not-run"},
                    {"clause":"ensures","evidence":"run-time","outcome":"not-run"}
                ])
            );
        }
        let built = Request::agent(profile, "result.json").run(&consumer);
        assert_eq!(built.status, Some(1), "{}", built.stderr);
        assert_eq!(built.report().stacks().count(), 6);
        assert_eq!(run_program(&built.program), "sum 84\n");
        for name in ["entry", "exit"] {
            let (outcome, bound) = built.root("packet-agent", &format!("crate::{name}"));
            assert_eq!(outcome, Judgment::Unknown, "{name} {bound:?}");
        }
        if matches!(profile, Profile::Release) {
            for (name, expected) in [("fits", Judgment::Pass), ("small", Judgment::Exceeded)] {
                let (outcome, bound) = built.root("packet-agent", &format!("crate::{name}"));
                assert_eq!(outcome, expected, "{}", built.stderr);
                assert!(
                    matches!(bound, StackBound::Within { bytes: 64.., .. }),
                    "{bound:?}"
                );
            }
            assert!(built.stderr.contains("BL109"));
        }
        let (status, evidence) = verify(&consumer, &built.program, &built.json);
        assert_eq!(status, Some(1), "{evidence}");
        assert!(evidence.contains("UNKNOWN crate::entry"), "{evidence}");
        if matches!(profile, Profile::Release) {
            assert!(evidence.contains("BL109"), "{evidence}");
        }
        let mut forged = built.result.clone();
        forged["report"]["verdict"] = json!("run-time-only");
        assert!(serde_json::from_value::<BuildReport>(forged).is_err());
    }
}

#[test]
fn conditions_count_as_panic_paths_until_removed() {
    let consumer = Consumer::new("panic-conditions");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    let roots = inventory["targets"][0]["roots"].as_array_mut().unwrap();
    let mut source = String::new();
    for (name, guard, clauses) in [
        (
            "entry",
            "requires(n > 0)",
            json!([{"kind":"requires","text":"n > 0"}]),
        ),
        (
            "exit",
            "ensures(|r| r > 0)",
            json!([{"kind":"ensures","text":"| r | r > 0"}]),
        ),
        (
            "elided",
            "requires(true), ensures(|r| r == n)",
            json!([
                {"kind":"requires","text":"true"}, {"kind":"ensures","text":"| r | r == n"}
            ]),
        ),
    ] {
        source.push_str(&format!(
            "#[contract(effects(), no_panic, {guard})] fn {name}(n: u64) -> u64 {{ n }}\n"
        ));
        let mut declared = vec![json!({"kind":"no-panic"})];
        declared.extend_from_slice(clauses.as_array().unwrap());
        roots.push(json!({
            "path":format!("crate::{name}"), "effects":[], "allocation":{"kind":"unlimited"},
            "clauses":declared
        }));
    }
    source.push_str("fn main() {\n    assert_eq!(entry(exit(elided(1))), 1);\n");
    consumer.edit(AGENT, "fn main() {\n", &source);
    consumer.write(EXPECT, &inventory.to_string());

    for profile in [Profile::Dev, Profile::Release] {
        let summary = check_agent(&consumer, profile);
        for name in ["entry", "exit", "elided"] {
            assert!(
                summary.contains(&format!("pass (source only) crate::{name}\n")),
                "{summary}"
            );
        }
        assert!(
            summary.contains(
                "run-time checks not run, 1 stack limit and 3 `no_panic` were not judged"
            ),
            "{summary}"
        );
        let built = Request::agent(profile, "result.json").run(&consumer);
        assert_eq!(built.status, Some(1), "{}", built.stderr);
        let (status, verified) = verify(&consumer, &built.program, &built.json);
        assert_eq!(status, built.status, "{verified}");
        for (name, condition) in [
            ("entry", "requires(n > 0)"),
            ("exit", "ensures(| r | r > 0)"),
        ] {
            let (outcome, detail) = built.panic("packet-agent", &format!("crate::{name}"));
            assert_eq!(outcome, PanicJudgment::Finding, "{detail}");
            for text in [&built.stderr, &verified] {
                let heading = format!("FAIL crate::{name}\n  BL110");
                let (_, rest) = text
                    .split_once(&heading)
                    .unwrap_or_else(|| panic!("{text}"));
                assert!(
                    rest.lines()
                        .skip(1)
                        .take_while(|line| line.starts_with("  "))
                        .any(|line| line.contains(condition)),
                    "{text}"
                );
            }
        }
        if matches!(profile, Profile::Release) {
            let (outcome, detail) = built.panic("packet-agent", "crate::elided");
            assert_eq!(outcome, PanicJudgment::Pass, "{detail}");
            assert!(verified.contains("pass crate::elided\n"), "{verified}");
        }
    }
}

/// Every reason to withhold a pass, next to a function that has one
fn limits_without_a_pass(profile: Profile) -> Vec<Control> {
    use Judgment::{Exceeded, Pass, Unknown};

    const LIBRARY: &str = "`memset` comes from another file";
    const CALL: &str = "the targets of this call are not known";
    const JUMP: &str = "the targets of this jump are not known";

    let consumer = Consumer::new("stack-fails");
    let built = Request {
        bin: "packet-limits",
        expect: "packet-agent/expect-limits.json",
        ..Request::agent(profile, "result.json")
    }
    .run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);

    let optimized = [
        ("fits", Pass, ""),
        ("oversized", Exceeded, ""),
        ("cleared", Unknown, LIBRARY),
        ("through_pointer", Unknown, JUMP),
        ("indexed", Unknown, CALL),
        ("recursive", Unknown, "the function can call itself"),
        ("guarded", Unknown, CALL),
    ];
    let plain = [
        ("fits", Unknown, CALL),
        ("oversized", Unknown, LIBRARY),
        ("cleared", Unknown, LIBRARY),
        ("through_pointer", Unknown, CALL),
        ("indexed", Unknown, CALL),
        ("recursive", Unknown, "the function can call itself"),
        ("guarded", Unknown, CALL),
    ];
    let expected = match profile {
        Profile::Dev => plain,
        Profile::Release => optimized,
    };
    let controls = expected.map(|(name, outcome, reason)| {
        let (found, bound) = built.root("packet-agent", &format!("crate::{name}"));
        assert_eq!(found, outcome, "{name}: {bound:?}");
        if let StackBound::Unknown(gap) = &bound {
            assert_eq!(gap.reason.to_string(), reason, "{name}");
        }
        control(profile, name)
    });
    if profile == Profile::Release {
        let text = &built.stderr;
        assert!(text.contains("FAIL crate::oversized\n  BL109 the bound of "));
        assert!(text.contains(" bytes exceeds the limit of 64\n"), "{text}");
        assert!(text.contains("the run-time guard of this contract can panic"));
    }

    controls.into()
}

/// `no_panic` has a pass, a finding and an unknown, also next to a stack limit and in a library
fn panics_in_the_executable(profile: Profile) -> Vec<Control> {
    use PanicJudgment::{Finding, Pass, Unknown};

    const PANICS: &str = "packet-agent/expect-panics.json";
    let consumer = Consumer::new("panics");
    let checked = consumer
        .command()
        .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
        .args(["check", "-p", "packet-agent", "-p", "packet-codec"])
        .args(["--lib", "--bin", "packet-panics", "--manifest-path"])
        .arg(consumer.fixtures().join("Cargo.toml"))
        .arg("--expect")
        .arg(consumer.fixtures().join(PANICS))
        .arg("--json")
        .arg(consumer.path("check.json"))
        .args(profile.args())
        .output()
        .unwrap();
    let stderr = String::from_utf8(checked.stderr).unwrap();
    for line in [
        "pass (source only) crate::reading\n",
        "  no_panic: was not judged. `cargo bloodlust build` judges it in the finished executable\n",
    ] {
        assert!(stderr.contains(line), "{line}\n{stderr}");
    }

    let request = Request {
        bin: "packet-panics",
        expect: PANICS,
        ..Request::agent(profile, "result.json")
    };
    let built = request.run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    let expected = [
        ("reading", Pass, ""),
        ("recursive", Pass, ""),
        ("indexed", Finding, "panic_bounds_check"),
        ("through_pointer", Unknown, "Indirect"),
        ("guarded", Finding, "bloodlust::"),
    ];
    let mut controls = Vec::new();
    for (name, outcome, part) in expected {
        let (found, answer) = built.panic("packet-agent", &format!("crate::{name}"));
        // without optimization the standard library checks its own arguments
        if profile == Profile::Release || outcome != Pass {
            assert_eq!(found, outcome, "{name}: {answer}");
        }
        assert!(answer.contains(part), "{name}: {answer}");
        controls.push(control(profile, &format!("no_panic in {name}")));
    }
    let text = &built.stderr;
    for part in [
        "FAIL crate::indexed\n  BL110 a call can panic, 1 place found\n    packet-agent/src/bin/packet-panics.rs:31:5: ",
        "UNKNOWN crate::through_pointer\n",
        "the run-time guard of this contract can panic. `no_alloc(static)` has no guard",
        "It does not exclude an abort, a failed allocation, an endless loop, a signal or too little stack.",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    if profile == Profile::Release {
        assert!(text.contains("  no_panic: no path leads to a panic\n"));
        assert_eq!(
            built.root("packet-agent", "crate::reading").0,
            Judgment::Pass
        );
    }
    let (status, stderr) = verify(&consumer, &built.program, &built.json);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.contains("FAIL crate::indexed\n  BL110 "), "{stderr}");

    let forged = consumer.path("forged.json");
    let mut result = built.result.clone();
    let panics = result["report"]["targets"][0]["panics"].as_array_mut();
    let indexed = panics
        .unwrap()
        .iter_mut()
        .find(|root| root["path"] == "crate::indexed")
        .unwrap();
    indexed["outcome"] = json!("pass");
    indexed["answer"] = json!({ "kind": "absent" });
    fs::write(&forged, result.to_string()).unwrap();
    let (status, stderr) = verify(&consumer, &built.program, &forged);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(!stderr.contains("result: "), "{stderr}");

    // the clause also belongs to a library, where the inventory has to know it
    consumer.edit(
        CODEC,
        "budget(stack = 64))]",
        "budget(stack = 64), no_panic)]",
    );
    let unknown = Request::agent(profile, "unknown.json").run(&consumer);
    assert_eq!(unknown.status, Some(2), "{}", unknown.stderr);
    let mut reviewed =
        serde_json::from_slice::<Value>(&fs::read(consumer.fixtures().join(EXPECT)).unwrap())
            .unwrap();
    let targets = reviewed["targets"].as_array_mut().unwrap();
    let codec = targets
        .iter_mut()
        .find(|target| target["package"] == "packet-codec")
        .unwrap();
    let clauses = codec["roots"][0]["clauses"].as_array_mut().unwrap();
    clauses.push(json!({ "kind": "no-panic" }));
    fs::write(
        consumer.fixtures().join("with-library.json"),
        reviewed.to_string(),
    )
    .unwrap();
    let library = Request {
        expect: "with-library.json",
        ..Request::agent(profile, "library.json")
    }
    .run(&consumer);
    let (outcome, answer) = library.panic("packet-codec", "crate::checksum");
    if profile == Profile::Release {
        assert_eq!(library.status, Some(0), "{}", library.stderr);
        assert_eq!(outcome, Pass, "{answer}");
        let line = "result: pass, 2 stack limits and 1 `no_panic` hold in this file";
        assert!(library.stderr.contains(line), "{}", library.stderr);
    }

    controls.extend([
        control(profile, "source check leaves `no_panic` to the build"),
        control(profile, "verify repeats a panic"),
        control(profile, "edited answer about a panic"),
        control(profile, "library function without a panic"),
    ]);
    controls
}

/// Only the file of one build has its report, whatever else is at the same place
fn other_builds(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("stack-builds");
    let expected = match profile {
        Profile::Dev => Some(1),
        Profile::Release => Some(0),
    };
    let first = Request::agent(profile, "first.json").run(&consumer);
    assert_eq!(first.status, expected, "{}", first.stderr);
    let bytes = fs::read(&first.program).unwrap();
    let kept = consumer.path("kept");
    fs::write(&kept, &bytes).unwrap();

    // the second run finds the dependencies of the first, and still judges its own file
    let again = Request::agent(profile, "again.json").run(&consumer);
    assert_eq!(again.status, expected, "{}", again.stderr);
    assert!(!again.stderr.contains("Compiling syn "), "{}", again.stderr);
    assert!(again.stderr.contains("Compiling packet-codec "));
    assert_eq!(fs::read(&again.program).unwrap(), bytes);

    // another flag gives another file, which the first report does not cover
    let flags = Request {
        vars: &[("RUSTFLAGS", "-C force-frame-pointers=yes")],
        ..Request::agent(profile, "flags.json")
    }
    .run(&consumer);
    assert_eq!(flags.status, expected, "{}", flags.stderr);
    assert_ne!(first.report().executable(), flags.report().executable());
    let refuse = |artifact: &Path, report: &Path, reason: &str| {
        let (status, stderr) = verify(&consumer, artifact, report);
        assert_eq!(status, Some(2), "{stderr}");
        assert!(stderr.contains(reason), "{reason}\n{stderr}");
        assert!(!stderr.contains("result:"), "{stderr}");
    };
    refuse(
        &flags.program,
        &first.json,
        "the executable changed after the build",
    );

    // a report that somebody edited
    let forged = consumer.path("forged.json");
    let forge = |change: fn(&mut Value), reason: &str| {
        let mut result = first.result.clone();
        change(&mut result["report"]);
        fs::write(&forged, result.to_string()).unwrap();
        refuse(&kept, &forged, reason);
    };
    forge(
        |report| report["targets"][0]["build"]["contracts"][0]["clauses"][0]["limit"] = json!(9999),
        "the executable has no entries of `packet-agent` from the recorded build",
    );
    forge(
        |report| report["targets"][0]["stacks"][0]["path"] = json!("crate::other"),
        "the report contradicts the executable",
    );
    forge(
        |report| {
            report["targets"].as_array_mut().unwrap().pop();
        },
        "which no record describes",
    );
    forge(
        |report| report["checker"] = json!("0.0.1"),
        "is no complete report",
    );

    // a changed dependency is judged again, although the application is the same
    consumer.edit(
        CODEC,
        "    let mut hash = 0x811c_9dc5_u32;",
        "    std::hint::black_box([0_u64; 12]);\n    let mut hash = 0x811c_9dc5_u32;",
    );
    let larger = Request::agent(profile, "larger.json").run(&consumer);
    assert_eq!(larger.status, Some(1), "{}", larger.stderr);
    if profile == Profile::Release {
        let (outcome, bound) = larger.root("packet-codec", "crate::checksum");
        assert_eq!(outcome, Judgment::Exceeded, "{bound:?}");
    }

    // a stripped program has no names, and stripping it later makes it another file
    consumer.edit(
        "Cargo.toml",
        "[workspace.package]",
        "[profile.small]\ninherits = \"release\"\nlto = true\nstrip = true\npanic = \"abort\"\n\n[workspace.package]",
    );
    let small = Request {
        profile: (&["--profile", "small"], "small"),
        ..Request::agent(profile, "small.json")
    }
    .run(&consumer);
    let (outcome, bound) = small.root("packet-codec", "crate::checksum");
    assert_eq!(outcome, Judgment::Exceeded, "{bound:?}");
    assert_eq!(
        small.root("packet-agent", "crate::decode").0,
        Judgment::Pass
    );
    let stripped = consumer.path("stripped");
    let status = Command::new("strip")
        .arg(&kept)
        .arg("-o")
        .arg(&stripped)
        .status()
        .unwrap();
    assert!(status.success());
    refuse(
        &stripped,
        &first.json,
        "the executable changed after the build",
    );

    vec![
        control(profile, "second build reuses no judgment"),
        control(profile, "changed compiler flag"),
        control(profile, "edited report"),
        control(profile, "changed dependency"),
        control(profile, "stripped program"),
        control(profile, "program that was stripped later"),
    ]
}

/// A contract that differs from the reviewed one ends the build without a program
fn changed_contracts(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("stack-contracts");
    let build = || Request::agent(profile, "result.json").run(&consumer);
    assert!(build().program.exists());
    let changed = |file: &str, from: &str, to: &str, codes: &[&str]| {
        let original = consumer.edit(file, from, to);
        let reason = build().refusal();
        for code in codes {
            assert!(reason.contains(code), "{code}\n{reason}");
        }
        consumer.write(file, &original);
    };

    let library = "budget(stack = 64)";
    changed(CODEC, library, "budget(stack = 65)", &["BL303"]);
    changed(CODEC, &format!(", {library}"), "", &["BL303"]);
    let contract = "#[contract(effects(), no_alloc(static), budget(stack = 256))]\n";
    changed(AGENT, contract, "", &["BL301: crate::decode"]);
    let agent = fs::read_to_string(consumer.fixtures().join(AGENT)).unwrap();
    consumer.write(AGENT, &agent.replace("decode(", "decoded("));
    let reason = build().refusal();
    for code in ["BL301: crate::decode is", "BL302: crate::decoded has"] {
        assert!(reason.contains(code), "{code}\n{reason}");
    }
    consumer.write(AGENT, &agent);
    let main = "fn main() {\n";
    changed(
        AGENT,
        main,
        &format!("{contract}fn late() {{}}\n\n{main}    late();\n"),
        &["BL302: crate::late"],
    );

    // two functions in blocks of one function differ only in their order
    let twins = format!(
        "fn twins() {{\n    {{\n        {contract}        fn twin() {{}}\n        twin();\n    }}\n    {{\n        {contract}        fn twin() {{}}\n        twin();\n    }}\n}}\n\n{main}    twins();\n"
    );
    changed(
        AGENT,
        main,
        &twins,
        &[
            "BL302: crate::{fn twins}::twin has",
            "BL302: crate::{fn twins}::twin#1 has",
        ],
    );

    // a file for the application alone leaves out the contract of the library
    let reviewed: Value =
        serde_json::from_str(&fs::read_to_string(consumer.fixtures().join(EXPECT)).unwrap())
            .unwrap();
    consumer.write("alone.json", &reviewed["targets"][0].to_string());
    let alone = Request {
        expect: "alone.json",
        ..Request::agent(profile, "alone-result.json")
    };
    let reason = alone.run(&consumer).refusal();
    assert!(
        reason.contains("missing package `packet-codec`, lib `packet_codec`"),
        "{reason}"
    );

    // the driver has no record of a dynamic library, so its limits must not go unnoticed
    consumer.edit(
        "packet-codec/Cargo.toml",
        "[dependencies]",
        "[lib]\ncrate-type = [\"dylib\"]\n\n[dependencies]",
    );
    let reason = build().refusal();
    assert!(
        reason.contains("cargo built package `packet-codec`, lib `packet_codec`"),
        "{reason}"
    );
    assert!(reason.contains("needs the `rlib` crate type"), "{reason}");

    vec![
        control(profile, "raised limit"),
        control(profile, "removed limit"),
        control(profile, "removed contract"),
        control(profile, "renamed function"),
        control(profile, "added contract"),
        control(profile, "two contracts with one name"),
        control(profile, "library without a reviewed entry"),
        control(profile, "dynamic library"),
    ]
}

/// The build reports a lost value like `check`, and its result belongs to the file
fn values_to_finish(profile: Profile) -> Vec<Control> {
    const DUTY: &str = "bloodlust::linear::Duty";

    let consumer = Consumer::new("stack-duties");
    let build = |json| Request::agent(profile, json).run(&consumer);
    let requires = |built: &Built, lines: &[&str]| {
        for line in lines {
            assert!(built.stderr.contains(line), "{line}\n{}", built.stderr);
        }
    };
    let main = "fn main() {\n";
    let report = "struct Report(bloodlust::linear::Duty);\n\nimpl Report {\n    fn send(self) {\n        self.0.fulfil();\n    }\n}\n\n";
    let original = consumer.edit(
        AGENT,
        main,
        &format!("{report}{main}    Report(bloodlust::linear::Duty::new()).send();\n"),
    );
    let reason = build("unreviewed.json").refusal();
    assert!(reason.contains("BL304"), "{reason}");

    let text = fs::read_to_string(consumer.fixtures().join(EXPECT)).unwrap();
    let mut reviewed: Value = serde_json::from_str(&text).unwrap();
    reviewed["targets"][0]["must_finish"] = json!([DUTY]);
    consumer.write(EXPECT, &reviewed.to_string());
    let kept = build("kept.json");
    // without optimization the stack limits have no bound
    let (status, verdict) = match profile {
        Profile::Dev => (Some(1), "fail"),
        Profile::Release => (Some(0), "pass"),
    };
    assert_eq!(kept.status, status, "{}", kept.stderr);
    requires(
        &kept,
        &[
            "pass whole crate, must finish: bloodlust::linear::Duty\n",
            "in this file, and values that must be finished in its sources.",
            ", every value is finished\n",
        ],
    );
    assert_eq!(run_program(&kept.program), "sum 84\n");

    // the application and its library lose one each
    consumer.edit(AGENT, "::new()).send();", "::new());");
    let library = consumer.edit(
        CODEC,
        "/// Appends the checksum",
        "pub fn leak() {\n    std::mem::forget(bloodlust::linear::Duty::new());\n}\n\n/// Appends the checksum",
    );
    reviewed["targets"][1]["must_finish"] = json!([DUTY]);
    consumer.write(EXPECT, &reviewed.to_string());
    let lost = build("lost.json");
    assert_eq!(lost.status, Some(1), "{}", lost.stderr);
    let lines = [
        "BL103: packet_agent::main can drop an unfinished value",
        "BL103: packet_codec::leak gives an unfinished value away",
        ", 2 places can lose a value\n",
    ];
    requires(&lost, &lines);
    assert!(lost.stderr.contains("result: fail, "), "{}", lost.stderr);
    let (status, stderr) = verify(&consumer, &lost.program, &lost.json);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(lines.iter().all(|line| stderr.contains(line)), "{stderr}");

    // a report without the findings is not the one of this file
    let mut forged = lost.result.clone();
    for target in forged["report"]["targets"].as_array_mut().unwrap() {
        let result = &mut target["build"]["obligations"];
        result["findings"] = json!([]);
        result["outcome"] = json!("pass");
    }
    forged["report"]["verdict"] = json!(verdict);
    consumer.write("forged.json", &forged.to_string());
    let (status, stderr) = verify(
        &consumer,
        &lost.program,
        &consumer.fixtures().join("forged.json"),
    );
    assert_eq!(status, Some(2), "{stderr}");
    let reason = "the executable has no entries of `packet-agent` from the recorded build";
    assert!(stderr.contains(reason), "{stderr}");

    // both steps have to read the same files, and this script changes one before each of them
    consumer.write(CODEC, &library);
    consumer.write(
        AGENT,
        &original.replace(main, &format!("mod stamp;\n\n{main}")),
    );
    consumer.write(EXPECT, &text);
    consumer.write("packet-agent/src/stamp.rs", "");
    consumer.write(
        "packet-agent/build.rs",
        "use std::fs;\n\nfn main() {\n    let old = fs::read_to_string(\"src/stamp.rs\").unwrap();\n    fs::write(\"src/stamp.rs\", format!(\"{old}// once more\\n\")).unwrap();\n}\n",
    );
    let changed = build("changed.json");
    changed.refusal();
    requires(&changed, &["the source files changed while"]);

    vec![
        control(profile, "values that nobody reviewed"),
        control(profile, "finished value"),
        control(profile, "value that the program loses"),
        control(profile, "value that a library loses"),
        control(profile, "edited result about the values"),
        control(profile, "sources that change during the build"),
    ]
}

/// The name of a crate does not decide which library a contract belongs to
fn libraries_with_one_name(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("stack-names");
    consumer.edit(
        "packet-codec/Cargo.toml",
        "[dependencies]",
        "[lib]\nname = \"palette\"\n\n[dependencies]",
    );
    consumer.edit(
        "palette/Cargo.toml",
        "[features]",
        "[dependencies]\nbloodlust = { path = \"../..\" }\n\n[features]",
    );
    consumer.edit(
        "packet-agent/Cargo.toml",
        "packet-codec = { path = \"../packet-codec\" }",
        "packet_codec = { path = \"../packet-codec\", package = \"packet-codec\" }\ncolors = { path = \"../palette\", package = \"palette\" }",
    );
    let lock = consumer.edit(
        "Cargo.lock",
        "name = \"palette\"\nversion = \"0.0.0\"\n",
        "name = \"palette\"\nversion = \"0.0.0\"\ndependencies = [\n \"bloodlust\",\n]\n",
    );
    assert!(lock.contains("name = \"packet-agent\""));
    consumer.edit(
        "Cargo.lock",
        "dependencies = [\n \"bloodlust\",\n \"packet-codec\",\n]",
        "dependencies = [\n \"bloodlust\",\n \"packet-codec\",\n \"palette\",\n]",
    );
    // the same path with another limit, which only the larger function exceeds
    consumer.write(
        "palette/src/lib.rs",
        "use std::hint::black_box;\n\n#[bloodlust::contract(effects(), no_alloc(static), budget(stack = 16))]\npub fn checksum(value: u8) -> u64 {\n    black_box(&mut [u64::from(value); 8]).iter().sum()\n}\n",
    );
    consumer.edit(
        AGENT,
        "fn main() {\n",
        "fn main() {\n    std::hint::black_box(colors::checksum(3));\n",
    );
    let text = fs::read_to_string(consumer.fixtures().join(EXPECT)).unwrap();
    let mut reviewed: Value = serde_json::from_str(&text).unwrap();
    let targets = reviewed["targets"].as_array_mut().unwrap();
    let codec = targets
        .iter_mut()
        .find(|target| target["package"] == "packet-codec")
        .unwrap();
    codec["target"]["name"] = json!("palette");
    let mut palette = codec.clone();
    palette["package"] = json!("palette");
    palette["roots"][0]["clauses"][0]["limit"] = json!(16);
    targets.push(palette);
    consumer.write(EXPECT, &reviewed.to_string());

    let built = Request::agent(profile, "result.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    let codec = built.root("packet-codec", "crate::checksum").0;
    let palette = built.root("palette", "crate::checksum").0;
    match profile {
        Profile::Dev => assert_eq!((codec, palette), (Judgment::Unknown, Judgment::Unknown)),
        Profile::Release => assert_eq!((codec, palette), (Judgment::Pass, Judgment::Exceeded)),
    }

    // without the call, Cargo still builds the library but the program has no part of it
    consumer.edit(
        AGENT,
        "    std::hint::black_box(colors::checksum(3));\n",
        "",
    );
    let unused = Request::agent(profile, "unused.json").run(&consumer);
    let report = unused.report();
    let palette = report
        .targets()
        .iter()
        .find(|target| target.build.package.as_str() == "palette")
        .unwrap();
    assert!(!palette.in_executable && palette.stacks.is_empty());
    let note = "not judged: package `palette`, lib `palette` has contracts about an executable";
    assert!(unused.stderr.contains(note), "{}", unused.stderr);

    // Cargo built it, so its contracts still have to be in the reviewed file
    let mut linked = reviewed.clone();
    linked["targets"]
        .as_array_mut()
        .unwrap()
        .retain(|target| target["package"] != "palette");
    consumer.write("linked.json", &linked.to_string());
    let reason = Request {
        expect: "linked.json",
        ..Request::agent(profile, "linked-result.json")
    }
    .run(&consumer)
    .refusal();
    assert!(
        reason.contains("missing package `palette`, lib `palette`"),
        "{reason}"
    );
    assert!(
        reason.contains("also when the program does not use it"),
        "{reason}"
    );

    vec![
        control(profile, "two libraries with one crate name"),
        control(profile, "library that the program does not use"),
        control(profile, "unused library without a reviewed entry"),
    ]
}

/// The command leaves the files of Cargo alone, and two runs do not mix their results
fn ordinary_builds(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("stack-cargo");
    let target = consumer.path("consumer/fixtures/target");
    let cargo = || {
        let output = stable_cargo(&target)
            .args(["build", "--locked", "-p", "packet-agent", "--manifest-path"])
            .arg(consumer.fixtures().join("Cargo.toml"))
            .args(profile.args())
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
        stderr
    };
    assert!(cargo().contains("Compiling packet-agent "));
    let plain = target.join(profile.directory()).join("packet-agent");
    let before = fs::read(&plain).unwrap();

    let [first, second] = thread::scope(|scope| {
        let runs = ["first.json", "second.json"].map(|json| {
            let consumer = &consumer;
            scope.spawn(move || Request::agent(profile, json).run(consumer))
        });
        runs.map(|run| run.join().unwrap())
    });
    assert_eq!(
        first.status, second.status,
        "{}\n{}",
        first.stderr, second.stderr
    );
    assert_eq!(first.report().executable(), second.report().executable());
    let (status, stderr) = verify(&consumer, &second.program, &first.json);
    assert_eq!(status, first.status, "{stderr}");

    assert!(!cargo().contains("Compiling "), "Cargo has to build again");
    assert_eq!(fs::read(&plain).unwrap(), before);
    // the program of the ordinary build looks the same to a user, but nobody judged it
    let (status, stderr) = verify(&consumer, &plain, &first.json);
    assert_eq!(status, Some(2), "{stderr}");

    // code that counts coverage is no part of the program that ships
    let coverage = Request {
        vars: &[("RUSTFLAGS", "-C instrument-coverage")],
        ..Request::agent(profile, "coverage.json")
    }
    .run(&consumer);
    let reason = coverage.refusal();
    assert!(reason.contains("the build failed"), "{reason}");
    assert!(
        coverage
            .stderr
            .contains("cannot judge a contract about the executable with `-C instrument-coverage`"),
        "{}",
        coverage.stderr
    );

    vec![
        control(profile, "two builds at the same time"),
        control(profile, "ordinary build stays fresh"),
        control(profile, "program of an ordinary build"),
        control(profile, "coverage build"),
    ]
}

/// The program, the result and the reviewed contracts each need a file of their own
fn files_at_one_place(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("stack-places");
    let directory = format!("consumer/fixtures/target/bloodlust/{}", profile.directory());
    let program = consumer.path(&directory).join("packet-agent");
    let refused = |request: Request<'_>, option: &str| {
        let built = request.run(&consumer);
        assert_eq!(built.status, Some(2), "{}", built.stderr);
        assert!(!built.stderr.contains("result: "), "{}", built.stderr);
        let expected = format!("`{option}` names the file of the judged program");
        assert!(built.stderr.contains(&expected), "{}", built.stderr);
    };

    // the directory does not exist before the first build
    let plain = format!("{directory}/packet-agent");
    let around = format!("consumer/fixtures/absent/../../../{directory}/./packet-agent");
    for json in [&plain, &around] {
        refused(Request::agent(profile, json), "--json");
        assert!(fs::read(&program).unwrap().starts_with(b"{"), "no program");
        fs::remove_file(&program).unwrap();
        fs::remove_dir(program.parent().unwrap()).unwrap();
    }

    // a link can lead to that directory before it exists, here through a second link
    symlink("linked", consumer.path("early")).unwrap();
    symlink(program.parent().unwrap(), consumer.path("linked")).unwrap();
    let (status, stderr) = Request::agent(profile, "early/packet-agent").output(&consumer);
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("`--json` names the file of the judged program"),
        "{stderr}"
    );
    assert!(!program.exists(), "a refused run left a file");

    let built = Request::agent(profile, "result.json").run(&consumer);
    built.report();
    refused(Request::agent(profile, "linked/packet-agent"), "--json");
    assert!(
        fs::read(&program).unwrap().starts_with(b"{"),
        "the older program looks like the result of the refused run"
    );

    // the reviewed contracts must survive, whatever they are called
    let reviewed = fs::read(consumer.fixtures().join(EXPECT)).unwrap();
    fs::write(&program, &reviewed).unwrap();
    let expect = format!("target/bloodlust/{}/packet-agent", profile.directory());
    let request = Request {
        expect: &expect,
        ..Request::agent(profile, "reviewed.json")
    };
    let result = request.run(&consumer);
    assert_eq!(result.status, Some(2), "{}", result.stderr);
    assert!(
        result
            .stderr
            .contains("`--expect` names the file of the judged program"),
        "{}",
        result.stderr
    );
    assert_eq!(fs::read(&program).unwrap(), reviewed);

    // a link to the program is replaced and not followed
    symlink(&program, consumer.path("link.json")).unwrap();
    let built = Request::agent(profile, "link.json").run(&consumer);
    built.report();
    let (status, stderr) = verify(&consumer, &built.program, &built.json);
    assert_eq!(status, built.status, "{stderr}");

    vec![
        control(profile, "result at the place of the program"),
        control(profile, "reviewed contracts at the place of the program"),
        control(profile, "result that was a link to the program"),
    ]
}

/// Another release of the library matters only when its contracts are in the build
fn libraries_of_another_release(profile: Profile) -> Vec<Control> {
    let consumer = Consumer::new("stack-release");
    for (file, text) in [
        (
            "../../old/Cargo.toml",
            "[package]\nname = \"bloodlust\"\nversion = \"0.0.1\"\nedition = \"2024\"\n\n[workspace]\n",
        ),
        ("../../old/src/lib.rs", ""),
        (
            "legacy/Cargo.toml",
            "[package]\nname = \"legacy\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nbloodlust = { path = \"../../../old\" }\n",
        ),
        ("legacy/src/lib.rs", "pub fn value() -> u8 {\n    3\n}\n"),
    ] {
        let path = consumer.fixtures().join(file);
        fs::create_dir_all(consumer.fixtures().join("../../old/src")).unwrap();
        fs::create_dir_all(consumer.fixtures().join("legacy/src")).unwrap();
        fs::write(path, text).unwrap();
    }
    consumer.edit(
        "Cargo.toml",
        "    \"palette\",\n",
        "    \"legacy\",\n    \"palette\",\n",
    );
    let target = consumer.path("consumer/fixtures/target");
    // adds the new packages to the lockfile and leaves the others alone
    let lock = || {
        let output = stable_cargo(&target)
            .args([
                "metadata",
                "--offline",
                "--format-version",
                "1",
                "--manifest-path",
            ])
            .arg(consumer.fixtures().join("Cargo.toml"))
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
    };
    lock();
    let unused = Request::agent(profile, "unused.json").run(&consumer);
    assert_eq!(unused.report().targets().len(), 2);
    assert!(!unused.stderr.contains("Compiling legacy "));

    consumer.edit(
        "packet-agent/Cargo.toml",
        "packet-codec = { path = \"../packet-codec\" }",
        "packet-codec = { path = \"../packet-codec\" }\nlegacy = { path = \"../legacy\" }",
    );
    lock();
    let used = Request::agent(profile, "used.json").run(&consumer);
    let reason = used.refusal();
    assert!(
        reason.contains("`legacy` uses bloodlust 0.0.1, but bloodlust-checker is "),
        "{reason}"
    );

    vec![
        control(profile, "unused member with another release"),
        control(profile, "library with another release"),
    ]
}

#[test]
fn if_valid_checks_the_witness_and_the_origin_of_each_guard() {
    let consumer = Consumer::new("if-valid");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    let roots = inventory["targets"][0]["roots"].as_array_mut().unwrap();
    let mut source = String::new();
    let cases = [
        ("outer", "n: u8", "n > 0", "inner(0)", "ready"),
        ("inner", "n: u8", "n > 0", "n", "ready"),
        ("narrow", "n: u8", "n == 93", "n", "ready"),
        ("math", "n: u8", "n + 1 > 1", "n", "ready"),
        ("elided", "", "true", "0", "ready"),
        ("unused", "_unused: bool", "true", "1", "ready"),
        (
            "missing",
            "_unused: &[Void]",
            "true",
            "1",
            "unsupported-parameter",
        ),
        ("capped", "n: u8", "n * n == 9", "n", "no-witness"),
        ("signed", "n: i8", "n == - 7", "n as u8", "ready"),
        (
            "slice",
            "xs: &[u8], flag: bool",
            "flag && xs.len() == 11",
            "xs.len() as u8",
            "ready",
        ),
        ("wide", "n: u8", "u32::from(n) > 89", "n", "ready"),
        ("empty", "n: u8", "n > 9 && n < 3", "n", "no-witness"),
        ("overflow", "n: u8", "n + 1 == 0", "n", "no-witness"),
        (
            "again",
            "n: u8",
            "n > 0",
            "if n == 1 { again(0) } else { n }",
            "reentry",
        ),
        (
            "indirect",
            "n: u8",
            "n > 0",
            "black_box(indirect as fn(u8) -> u8)(0)",
            "unresolved",
        ),
        ("post", "n: u8", "n > 0", "n", "ready"),
        ("body", "n: u8", "n > 0", "assert!(n != 7); n", "ready"),
        (
            "cycle",
            "n: u8",
            "n > 0",
            "if n == 1 { back(0) } else { n }",
            "reentry",
        ),
    ];
    for (name, args, pre, body, _) in cases {
        let mut clauses = vec![
            json!({"kind":"no-panic-if-valid"}),
            json!({"kind":"requires","text":pre}),
        ];
        let post = if name == "post" {
            clauses.push(json!({"kind":"ensures","text":"| r | r < 2"}));
            ", ensures(|r| r < 2)"
        } else {
            ""
        };
        source.push_str(&format!(
            "#[contract(effects(), no_panic(if_valid), requires({pre}){post})]\nfn {name}({args}) -> u8 {{ {body} }}\n"
        ));
        roots.push(json!({
            "path":format!("crate::{name}"), "effects":[], "allocation":{"kind":"unlimited"},
            "clauses":clauses
        }));
    }
    source.push_str("enum Void {}\n#[inline(always)] fn back(n: u8) -> u8 { cycle(n) }\nfn main() {\n    assert_eq!(narrow(93), 93);\n");
    consumer.edit(AGENT, "fn main() {\n", &source);
    consumer.write(EXPECT, &inventory.to_string());
    let summary = check_agent_status(&consumer, Profile::Release, 1);
    assert!(summary.contains("UNKNOWN crate::indirect\n"), "{summary}");
    assert!(
        summary.contains("pass (source only) crate::inner\n"),
        "{summary}"
    );
    let built = Request::agent(Profile::Release, "result.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    let guards = &built.result["report"]["targets"][0]["build"]["input_guards"];
    for (name, _, _, _, expected) in cases {
        assert_eq!(
            guards[format!("crate::{name}")]["kind"],
            expected,
            "{name} {guards}"
        );
        let outcome = match (name, expected) {
            ("post" | "body" | "outer", _) => PanicJudgment::Finding,
            (_, "ready") => PanicJudgment::Conditional,
            _ => PanicJudgment::Unknown,
        };
        let (found, detail) = built.panic("packet-agent", &format!("crate::{name}"));
        assert_eq!(found, outcome, "{name} {detail}\n{}", built.stderr);
        match expected {
            "reentry" => assert!(detail.contains("Reentry"), "{detail}"),
            "no-witness" => assert!(detail.contains("NoWitness"), "{detail}"),
            "unsupported-parameter" => {
                assert!(
                    detail.contains("UnsupportedParameter(\"_unused\")"),
                    "{detail}"
                )
            }
            "unresolved" => assert!(detail.contains("Unresolved("), "{detail}"),
            _ => {}
        }
    }
    assert_eq!(guards["crate::narrow"]["witness"], "(n = 93)");
    assert_eq!(guards["crate::elided"]["witness"], "()");
    assert_eq!(
        guards["crate::unused"]["witness"],
        "(_unused = Default::default())"
    );
    assert_eq!(guards["crate::signed"]["witness"], "(n = -7)");
    assert_eq!(
        guards["crate::slice"]["witness"],
        "(xs.len() = 11, flag = true)"
    );
    let (status, text) = verify(&consumer, &built.program, &built.json);
    assert_eq!(status, Some(1), "{text}");
    assert!(text.contains("conditional crate::inner\n  no_panic(if_valid): the caller must satisfy requires(n > 0)\n  valid input: (n = 1)"), "{text}");
    assert!(text.contains("condition: ensures(| r | r < 2)"), "{text}");
    assert!(!text.contains("condition: requires("), "{text}");
}

// these generated programs need the real contract macro and a Cargo build
#[path = "../machine/conditions.rs"]
mod conditions;
