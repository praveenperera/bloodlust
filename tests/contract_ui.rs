//! Compiles generated consumers of `#[contract]` and checks their JSON diagnostics and behavior

// its consumers use the default features, whatever this package is tested with
#![cfg(feature = "default")]

use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

use crate::json::Json;

#[path = "ui/contract/json.rs"]
mod json;

const REJECTED_CASES: usize = 48;
const ACCEPTED_CASES: usize = 10;
const MARKER_CASES: usize = 27;

/// Consumers of the real crate and of two stand-ins that make an expansion observable
struct Workspace {
    root: PathBuf,
    /// Keeps a second test run away from the shared build directory
    _lock: File,
}

static WORKSPACE: LazyLock<Workspace> = LazyLock::new(Workspace::generate);

impl Workspace {
    fn generate() -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("contract-ui");
        fs::create_dir_all(&root).unwrap();
        let lock = File::create(root.join("lock")).unwrap();
        lock.lock().unwrap();

        let packages = root.join("workspace");
        if packages.exists() {
            fs::remove_dir_all(&packages).unwrap();
        }
        let workspace = Self { root, _lock: lock };

        workspace.write(
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"*\"]\n",
        );
        // reuses the reviewed versions, so that no test needs the network
        let versions = fs::read_to_string(repository().join("Cargo.lock")).unwrap();
        workspace.write("Cargo.lock", &versions);

        let runtime = format!("bloodlust = {{ path = {:?} }}", repository());
        let macros = format!(
            "bloodlust-macros = {{ path = {:?} }}",
            repository().join("bloodlust-macros")
        );

        workspace.package("reject", "2024", &runtime, "[features]\nbroken = []\n");
        for (name, source) in sources("fail") {
            workspace.write(&format!("reject/src/bin/{name}.rs"), &source);
        }

        for edition in ["2015", "2018", "2021", "2024"] {
            let package = format!("host-{edition}");
            workspace.package(&package, edition, &runtime, "");
            for (kind, prefix) in [
                ("implicit", ""),
                ("explicit", "#![no_std]\nextern crate std;"),
                ("alias", "#![no_std]\nextern crate std as host;"),
            ] {
                workspace.write(
                    &format!("{package}/src/bin/{kind}.rs"),
                    &format!("{prefix}\n{}", source("condition_host.rs")),
                );
            }
        }

        workspace.package("literal", "2024", &runtime, "");
        workspace.write(
            "literal/src/main.rs",
            r#"
            #![allow(overflowing_literals)]
            #[bloodlust::contract(requires(n < 128))]
            fn check(n: i8) {}
            fn main() { check(1); }
        "#,
        );

        for edition in ["2021", "2024"] {
            let accept = format!("accept-{edition}");
            workspace.package(&accept, edition, &runtime, "");
            for (name, source) in sources("pass") {
                workspace.write(&format!("{accept}/src/bin/{name}.rs"), &source);
            }
            // cover the same signatures, body forms and macro inputs without a guard
            let bodies = source("pass/bodies.rs").replace("no_alloc)", "no_alloc(static))");
            workspace.write(&format!("{accept}/src/bin/static_bodies.rs"), &bodies);

            let trace = format!("trace-{edition}");
            workspace.package(
                &trace,
                edition,
                "bloodlust = { path = \"../bloodlust\" }",
                "",
            );
            workspace.write(&format!("{trace}/src/main.rs"), &source("trace.rs"));
        }

        let renamed = format!(
            "bl = {{ package = \"bloodlust\", path = {:?} }}",
            repository()
        );
        workspace.package("renamed", "2024", &renamed, "");
        workspace.write("renamed/src/main.rs", &source("renamed.rs"));

        workspace.package("bloodlust", "2024", &macros, "");
        workspace.write("bloodlust/src/lib.rs", &source("recorder.rs"));

        workspace.package("bloodlust_check", "2024", "", "[lib]\nproc-macro = true\n");
        workspace.write("bloodlust_check/src/lib.rs", &source("witness.rs"));

        let facade = format!(
            "bloodlust = {{ path = {:?}, default-features = false, features = [\"contract\"] }}\n\
             bloodlust_check = {{ path = \"../bloodlust_check\" }}",
            repository()
        );
        workspace.package("facade", "2024", &facade, "");
        workspace.write(
            "facade/src/lib.rs",
            "pub use bloodlust::contract;\npub use bloodlust_check::pass;\n",
        );
        workspace.package(
            "via-facade",
            "2024",
            "facade = { path = \"../facade\" }",
            "[features]\nstacked = []\n",
        );
        workspace.write("via-facade/src/main.rs", &source("facade.rs"));

        let witness = format!("{runtime}\nbloodlust_check = {{ path = \"../bloodlust_check\" }}");
        workspace.package("marked", "2024", &witness, "");
        workspace.write("marked/src/main.rs", &marked_program());

        for (name, _) in MARKER_REQUESTS {
            workspace.package(name, "2024", &runtime, "");
            workspace.write(
                &format!("{name}/src/main.rs"),
                "#[bloodlust::contract(effects())]\nfn main() {}\n",
            );
        }

        workspace
    }

    fn package(&self, name: &str, edition: &str, dependencies: &str, rest: &str) {
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"{edition}\"\n\
             publish = false\n\n[dependencies]\n{dependencies}\n\n{rest}"
        );
        self.write(&format!("{name}/Cargo.toml"), &manifest);
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join("workspace").join(path)
    }

    /// Runs Cargo on one package and collects what it reported about that package
    fn cargo(&self, package: &str, arguments: &[&str], markers: Option<&str>) -> Build {
        let mut command = Command::new(env::var_os("CARGO").unwrap());
        command
            .current_dir(self.path(""))
            .args(arguments)
            .args(["--package", package, "--message-format=json", "--offline"])
            .env("CARGO_TARGET_DIR", self.root.join("target"))
            .env("CARGO_BUILD_BUILD_DIR", self.root.join("target"))
            // a caching wrapper does not know that the marker request changes the output
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .env_remove("BLOODLUST_EMIT_MARKERS");
        if let Some(value) = markers {
            command.env("BLOODLUST_EMIT_MARKERS", value);
        }

        let output = command.output().unwrap();
        let mut build = Build {
            succeeded: output.status.success(),
            targets: BTreeMap::new(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        };
        let manifest = self.path(package).join("Cargo.toml");
        for line in String::from_utf8(output.stdout).unwrap().lines() {
            build.read(&Json::parse(line), &manifest);
        }

        build
    }
}

/// Outcome of one Cargo run
struct Build {
    succeeded: bool,
    targets: BTreeMap<String, Target>,
    stderr: String,
}

#[derive(Default)]
struct Target {
    completed: bool,
    executable: Option<PathBuf>,
    diagnostics: Vec<Diagnostic>,
}

/// One compiler message
#[derive(Debug, PartialEq)]
struct Diagnostic {
    level: String,
    message: String,
    /// The primary span, absent for summaries and spans inside the compiler
    span: Option<Span>,
}

/// Source text that a message points at
#[derive(Debug, PartialEq)]
struct Span {
    line: usize,
    column: usize,
    text: String,
}

impl Build {
    fn read(&mut self, message: &Json, manifest: &Path) {
        let reason = message.field("reason").text().unwrap();
        if !["compiler-message", "compiler-artifact"].contains(&reason)
            || Path::new(message.field("manifest_path").text().unwrap()) != manifest
        {
            return;
        }

        let name = message.field("target").field("name").text().unwrap();
        let target = self.targets.entry(name.to_owned()).or_default();
        if reason == "compiler-artifact" {
            target.completed = true;
            target.executable = message.field("executable").text().map(PathBuf::from);
        } else {
            target.diagnostics.push(message.field("message").into());
        }
    }

    /// Asserts that every target compiled without a warning, and returns their executables
    #[track_caller]
    fn expect_clean(&self, targets: usize) -> BTreeMap<&str, Option<&Path>> {
        for (name, target) in &self.targets {
            assert_eq!(target.diagnostics, [], "`{name}` is not clean");
            assert!(target.completed, "`{name}` was not built");
        }
        assert!(self.succeeded, "{}", self.stderr);
        assert_eq!(self.targets.len(), targets, "{}", self.stderr);

        self.targets
            .iter()
            .map(|(name, target)| (name.as_str(), target.executable.as_deref()))
            .collect()
    }
}

impl From<&Json> for Diagnostic {
    fn from(message: &Json) -> Self {
        let is_primary = |span: &&Json| *span.field("is_primary") == Json::Bool(true);

        Self {
            level: message.field("level").text().unwrap().to_owned(),
            message: message.field("message").text().unwrap().to_owned(),
            span: message
                .field("spans")
                .elements()
                .iter()
                .find(is_primary)
                .filter(|span| !span.field("text").elements().is_empty())
                .map(Span::from),
        }
    }
}

impl From<&Json> for Span {
    fn from(span: &Json) -> Self {
        let number = |name| match span.field(name) {
            Json::Number(number) => *number as usize,
            other => panic!("expected a number, found {other:?}"),
        };
        assert_eq!(number("line_start"), number("line_end"), "{span:?}");
        let (start, end) = (number("column_start"), number("column_end"));
        let line = span.field("text").elements()[0].field("text");
        let line = line.text().unwrap().chars();

        Self {
            line: number("line_start"),
            column: start,
            text: line.skip(start - 1).take(end - start).collect(),
        }
    }
}

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn source(name: &str) -> String {
    fs::read_to_string(repository().join("tests/ui/contract").join(name)).unwrap()
}

/// Reads every case in a directory by name
fn sources(directory: &str) -> BTreeMap<String, String> {
    fs::read_dir(repository().join("tests/ui/contract").join(directory))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| {
            let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
            (name, fs::read_to_string(path).unwrap())
        })
        .collect()
}

/// Reads the error that a rejected case declares as `//~ <highlighted text> => <message>`
fn expected_error(name: &str, source: &str) -> Diagnostic {
    let mut expected = source.lines().enumerate().filter_map(|(index, line)| {
        let (code, annotation) = line.split_once(" //~ ")?;
        let (text, message) = annotation.split_once(" => ")?;
        // the last match is the repeated one in every case about a repetition
        let column = code
            .rfind(text)
            .unwrap_or_else(|| panic!("`{name}` misquotes its line"))
            + 1;

        Some(Diagnostic {
            level: "error".to_owned(),
            message: message.to_owned(),
            span: Some(Span {
                line: index + 1,
                column,
                text: text.to_owned(),
            }),
        })
    });
    let error = expected
        .next()
        .unwrap_or_else(|| panic!("`{name}` expects no error"));
    assert_eq!(expected.next(), None, "`{name}` expects several errors");

    error
}

#[track_caller]
fn run(executable: Option<&Path>) -> String {
    let output = Command::new(executable.unwrap()).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn rejected_contracts_point_at_their_mistake() {
    let cases = sources("fail");
    assert_eq!(cases.len(), REJECTED_CASES);

    // the same files without their broken item prove that nothing else in them fails
    let controls = WORKSPACE.cargo("reject", &["check"], None);
    controls.expect_clean(REJECTED_CASES);

    let broken = ["check", "--keep-going", "--features", "broken"];
    let mut build = WORKSPACE.cargo("reject", &broken, None);
    assert!(!build.succeeded);
    for (name, source) in &cases {
        let target = build
            .targets
            .remove(name)
            .unwrap_or_else(|| panic!("`{name}` was not compiled: {}", build.stderr));
        assert!(!target.completed, "`{name}` was accepted");

        let located: Vec<_> = target
            .diagnostics
            .into_iter()
            .filter(|diagnostic| diagnostic.span.is_some())
            .collect();
        assert_eq!(located, [expected_error(name, source)], "`{name}`");
    }
    assert!(build.targets.is_empty());
}

#[test]
fn accepted_contracts_build_cleanly_in_both_editions() {
    for package in ["accept-2021", "accept-2024"] {
        let build = WORKSPACE.cargo(package, &["build"], None);
        for executable in build.expect_clean(ACCEPTED_CASES).into_values() {
            run(executable);
        }
    }
}

#[test]
fn predicate_helpers_work_with_each_standard_library_import() {
    for edition in ["2015", "2018", "2021", "2024"] {
        let build = WORKSPACE.cargo(&format!("host-{edition}"), &["build"], None);
        for executable in build.expect_clean(3).into_values() {
            run(executable);
        }
    }
}

#[test]
fn a_positive_literal_above_the_maximum_is_still_an_error() {
    let build = WORKSPACE.cargo("literal", &["build"], None);
    assert!(!build.succeeded);
    assert!(
        build.targets["literal"]
            .diagnostics
            .iter()
            .any(|d| d.level == "error" && d.message.contains("condition literal out of range")),
        "{:?}",
        build.targets["literal"].diagnostics
    );
}

#[test]
fn a_renamed_dependency_is_found() {
    let build = WORKSPACE.cargo("renamed", &["build"], None);
    run(build.expect_clean(1)["renamed"]);
}

#[test]
fn checker_only_contracts_work_through_a_reexport_and_still_reject_stacking() {
    let package = "via-facade";
    let build = WORKSPACE.cargo(package, &["build"], None);
    run(build.expect_clean(1)[package]);

    let broken = WORKSPACE.cargo(package, &["check", "--features", "stacked"], None);
    assert!(!broken.succeeded);
    let errors: Vec<_> = broken.targets[package]
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.span.is_some())
        .collect();
    assert_eq!(errors.len(), 4, "{errors:?}");
    for error in errors {
        assert_eq!(error.level, "error");
        assert_eq!(
            error.message,
            "multiple contracts on one function, merge them into one `#[contract(...)]`"
        );
    }
}

#[test]
fn the_window_holds_the_whole_body_in_both_editions() {
    for package in ["trace-2021", "trace-2024"] {
        let build = WORKSPACE.cargo(package, &["build"], None);
        run(build.expect_clean(1)[package]);
    }
}

/// Packages that request markers without a `bloodlust_check` tool, with the requested value
const MARKER_REQUESTS: [(&str, Option<&str>); 5] = [
    ("markers-requested", Some("1")),
    ("markers-unset", None),
    ("markers-empty", Some("")),
    ("markers-zero", Some("0")),
    ("markers-word", Some("true")),
];

#[test]
fn only_an_exact_request_emits_markers() {
    for (package, value) in MARKER_REQUESTS {
        let build = WORKSPACE.cargo(package, &["check"], value);
        if value != Some("1") {
            build.expect_clean(1);
            continue;
        }

        // an ordinary stable build has no such tool, so the marker itself is the error
        assert!(!build.succeeded);
        let diagnostics = &build.targets[package].diagnostics;
        let names_tool = |diagnostic: &Diagnostic| diagnostic.message.contains("`bloodlust_check`");
        assert!(diagnostics.iter().any(names_tool), "{diagnostics:?}");
    }
}

#[test]
fn emitted_markers_match_the_golden_schema() {
    let build = WORKSPACE.cargo("marked", &["build"], Some("1"));
    let actual = run(build.expect_clean(1)["marked"]);

    let compact = |text: &str| text.split_whitespace().collect::<String>();
    let actual: Vec<_> = actual.lines().map(compact).collect();
    let expected: Vec<_> = golden_markers()
        .iter()
        .map(|(_, marker)| compact(marker))
        .collect();
    assert_eq!(actual, expected);
}

/// Returns pairs of contract arguments and marker arguments
fn golden_markers() -> Vec<(String, String)> {
    let cases: Vec<_> = source("marker-v2.golden")
        .lines()
        .filter(|line| !line.starts_with("//"))
        .map(|line| {
            let (contract, marker) = line.split_once(" => ").unwrap();
            let marker = marker
                .strip_prefix("#[bloodlust_check::v2(")
                .and_then(|marker| marker.strip_suffix(")]"))
                .unwrap();
            (contract.to_owned(), marker.to_owned())
        })
        .collect();
    assert_eq!(cases.len(), MARKER_CASES);

    cases
}

/// Builds a program that prints the marker of each golden contract in order, one per line
fn marked_program() -> String {
    let cases = golden_markers();
    let functions: String = cases
        .iter()
        .enumerate()
        .map(|(index, (contract, _))| {
            format!("#[bloodlust::contract({contract})]\nfn case_{index}() {{}}\n\n")
        })
        .collect();
    let statements: String = (0..cases.len())
        .map(|index| {
            format!("    let _: fn() = case_{index};\n    println!(\"{{}}\", CASE_{index}.replace('\\n', \" \"));\n")
        })
        .collect();

    format!("{functions}fn main() {{\n{statements}}}\n")
}
