//! Starts the real binaries in a controlled environment and reads what they report

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command, Output},
    sync::{
        Once,
        atomic::{AtomicU32, Ordering},
    },
};

use bloodlust_checker::{policy, report::CheckReport};
use serde_json::Value;

const COMMAND: &str = env!("CARGO_BIN_EXE_cargo-bloodlust");
const DRIVER: &str = env!("CARGO_BIN_EXE_bloodlust-driver");
const PIN: &str = include_str!("../../toolchain-pin.json");

/// Request for markers, which only the driver may decide, whatever a caller has set
const MARKERS: &str = "BLOODLUST_EMIT_MARKERS";

/// Everything a consumer of the published crates needs, and nothing of the checker
const CONSUMER_PARTS: [&str; 6] = [
    "Cargo.toml",
    "Cargo.lock",
    "src",
    // the manifest names each example with the features that it needs
    "examples",
    "bloodlust-macros",
    "fixtures",
];

/// Cargo profile of a run
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Profile {
    Dev,
    Release,
}

impl Profile {
    /// Returns the Cargo option of the profile
    pub fn args(self) -> &'static [&'static str] {
        match self {
            Self::Dev => &[],
            Self::Release => &["--release"],
        }
    }

    /// Returns the directory of the built binaries below the target directory
    pub fn directory(self) -> &'static str {
        match self {
            Self::Dev => "debug",
            Self::Release => "release",
        }
    }

    fn policy(self) -> policy::Profile {
        match self {
            Self::Dev => policy::Profile::Dev,
            Self::Release => policy::Profile::Release,
        }
    }
}

/// Target of a check
#[derive(Debug, Clone, Copy)]
pub enum Target {
    /// Library of the package
    Lib,
    /// Binary with the name of the package
    Bin,
}

/// Selection of one check
#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub package: &'static str,
    pub target: Target,
    pub features: &'static str,
    /// Expectation file below `fixtures/`
    pub expect: &'static str,
}

/// Finished check with its parsed result file
pub struct Checked {
    pub status: Option<i32>,
    pub result: Value,
    pub stderr: String,
}

/// Check that judged nothing
pub struct Refused {
    pub status: Option<i32>,
    /// Explanation in the result file
    pub message: String,
    pub stderr: String,
}

/// Directory outside of the repository, removed when its test is done
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);

        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("matrix-{name}-{}-{id}", process::id()));
        assert!(!path.starts_with(repository()), "{path:?} is not unrelated");
        fs::create_dir(&path).unwrap();

        Self(path)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Copy of the public crates and the consumers that a control may change
pub struct Consumer {
    root: TempDir,
    installed: Once,
}

impl Consumer {
    pub fn new(name: &str) -> Self {
        let root = TempDir::new(name);
        for part in CONSUMER_PARTS {
            copy(&repository().join(part), &root.path("consumer").join(part));
        }

        Self {
            root,
            installed: Once::new(),
        }
    }

    pub fn fixtures(&self) -> PathBuf {
        self.root.path("consumer/fixtures")
    }

    /// Replaces the only occurrence of `from` in one file, and returns its old content
    pub fn edit(&self, file: &str, from: &str, to: &str) -> String {
        let path = self.fixtures().join(file);
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches(from).count(), 1, "{from} in {file}");
        fs::write(&path, text.replace(from, to)).unwrap();

        text
    }

    pub fn write(&self, file: &str, text: &str) {
        fs::write(self.fixtures().join(file), text).unwrap();
    }

    /// Runs `cargo bloodlust check` from an empty directory
    ///
    /// Only a directory with the two binaries is added to the path of the system
    pub fn check(&self, selection: Selection, profile: Profile) -> Checked {
        self.check_with_env(selection, profile, &[])
    }

    /// Checks that an invalid copy of a fixture gets no verdict
    pub fn refuse(&self, selection: Selection, profile: Profile) -> Refused {
        refuse(
            self.command(),
            &self.fixtures(),
            selection,
            profile,
            &self.path("failure.json"),
        )
    }

    pub fn check_with_env(
        &self,
        selection: Selection,
        profile: Profile,
        vars: &[(&str, &str)],
    ) -> Checked {
        let mut command = self.command();
        command.envs(vars.iter().copied());
        let result = self.root.path("result.json");
        let checked = check(command, &self.fixtures(), selection, profile, &result);
        let unrelated = self.root.path("unrelated");
        assert_eq!(
            fs::read_dir(&unrelated).unwrap().count(),
            0,
            "the check wrote into the working directory"
        );

        checked
    }

    /// Path in the directory of this copy, for files that are no part of the workspace
    pub fn path(&self, name: &str) -> PathBuf {
        self.root.path(name)
    }

    /// Starts `cargo bloodlust` like a person who installed it, in an empty directory
    pub fn command(&self) -> Command {
        let tools = self.root.path("tools");
        let unrelated = self.root.path("unrelated");
        // two threads can start the command of one copy
        self.installed.call_once(|| {
            fs::create_dir(&tools).unwrap();
            fs::create_dir(&unrelated).unwrap();
            // another test can fork while an executable is open for writing and make
            // exec return ETXTBSY. Only the copy process may hold those descriptors
            let copied = clean_command(Path::new("/bin/cp"))
                .args([binary(COMMAND), binary(DRIVER)])
                .arg(&tools)
                .output()
                .unwrap();
            assert!(copied.status.success(), "{copied:?}");
        });
        let names = fs::read_dir(&tools).unwrap().count();
        assert_eq!(names, 2, "only the two binaries are installed");

        let mut command = clean_command(&pinned_cargo());
        command
            .arg("bloodlust")
            .current_dir(&unrelated)
            .env(MARKERS, "1")
            .env("PATH", format!("{}:/usr/bin:/bin", tools.display()));

        command
    }
}

/// Checks a fixture in place with the built binaries
pub fn check_fixture(selection: Selection, profile: Profile) -> Checked {
    let root = TempDir::new(selection.package);
    let mut command = clean_command(&binary(COMMAND));
    command.env(MARKERS, "0");

    check(
        command,
        &fixtures(),
        selection,
        profile,
        &root.path("result.json"),
    )
}

/// Checks a fixture that must not be judged
pub fn refuse_fixture(selection: Selection, profile: Profile) -> Refused {
    let root = TempDir::new(selection.package);
    let command = clean_command(&binary(COMMAND));
    let result = root.path("result.json");
    refuse(command, &fixtures(), selection, profile, &result)
}

fn refuse(
    command: Command,
    fixtures: &Path,
    selection: Selection,
    profile: Profile,
    result: &Path,
) -> Refused {
    let output = start(command, fixtures, selection, profile, result);
    let stderr = String::from_utf8(output.stderr).unwrap();
    let text = fs::read_to_string(result).unwrap_or_else(|error| panic!("{error}\n{stderr}"));
    capture(&text);
    let CheckReport::ToolFailure { message, .. } = serde_json::from_str(&text).unwrap() else {
        panic!("the check judged {selection:?}\n{stderr}");
    };

    Refused {
        status: output.status.code(),
        message,
        stderr,
    }
}

fn check(
    command: Command,
    fixtures: &Path,
    selection: Selection,
    profile: Profile,
    result: &Path,
) -> Checked {
    let Output { status, stderr, .. } = start(command, fixtures, selection, profile, result);
    let package = selection.package;
    let stderr = String::from_utf8(stderr).unwrap();
    let text = fs::read_to_string(result).unwrap_or_else(|error| panic!("{error}\n{stderr}"));
    capture(&text);

    // the typed form rejects a report that contradicts itself
    let report = match serde_json::from_str::<CheckReport>(&text).unwrap() {
        CheckReport::Complete { report, .. } | CheckReport::InventoryMismatch { report, .. } => {
            report
        }
        CheckReport::ToolFailure { message, .. } => panic!("{message}\n{stderr}"),
    };
    assert_eq!(report.build().package.as_str(), package);
    assert_eq!(report.build().profile, profile.policy());

    Checked {
        status: status.code(),
        result: serde_json::from_str(&text).unwrap(),
        stderr,
    }
}

/// Runs `cargo bloodlust check` to its end
fn start(
    mut command: Command,
    fixtures: &Path,
    selection: Selection,
    profile: Profile,
    result: &Path,
) -> Output {
    let Selection {
        package,
        target,
        features,
        expect,
    } = selection;
    command
        .env(
            "BLOODLUST_CACHE_DIR",
            result.parent().unwrap().join("cache"),
        )
        .args(["check", "--package", package])
        .arg("--manifest-path")
        .arg(fixtures.join("Cargo.toml"))
        .arg("--expect")
        .arg(fixtures.join(expect))
        .arg("--json")
        .arg(result)
        .args(profile.args());
    match target {
        Target::Lib => command.arg("--lib"),
        Target::Bin => command.args(["--bin", package]),
    };
    if !features.is_empty() {
        command.args(["--features", features]);
    }

    command.output().unwrap()
}

/// Starts a program with nothing from the environment of this test
///
/// `cargo test` sets library paths and a toolchain that would hide a missing setup
pub(super) fn clean_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", env::var_os("HOME").unwrap())
        .env("TMPDIR", env::temp_dir())
        .env("CARGO_FUTURE_INCOMPAT_REPORT_FREQUENCY", "always")
        .env("CARGO_TERM_COLOR", "never")
        .env("BLOODLUST_PIN_HOME", pin_home());
    if let Some(home) = env::var_os("CARGO_HOME") {
        command.env("CARGO_HOME", home);
    }

    command
}

/// Starts Cargo of the ordinary stable toolchain, which has never heard of the checker
pub fn stable_cargo(target: &Path) -> Command {
    if env::var_os("BLOODLUST_TEST_CONSUMER").is_some() {
        let cargo = pinned_cargo();
        let mut command = clean_command(&cargo);
        command
            .env("RUSTC", cargo.with_file_name("rustc"))
            .env_remove("BLOODLUST_PIN_HOME")
            .env("CARGO_TARGET_DIR", target)
            .env("CARGO_BUILD_BUILD_DIR", target);
        return command;
    }
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let cargo_home = env::var_os("CARGO_HOME").map_or_else(|| home.join(".cargo"), PathBuf::from);
    let mut command = clean_command(&cargo_home.join("bin/cargo"));
    command
        .arg("+stable")
        .env_remove("BLOODLUST_PIN_HOME")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_BUILD_BUILD_DIR", target)
        .env("RUSTC_WRAPPER", "");

    command
}

pub fn repository() -> PathBuf {
    if let Some(root) = env::var_os("BLOODLUST_TEST_CONSUMER") {
        return root.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned()
}

pub fn fixtures() -> PathBuf {
    repository().join("fixtures")
}

fn pin_home() -> PathBuf {
    let home = env::var_os("BLOODLUST_PIN_HOME")
        .map_or_else(|| repository().join("_scratch/rustup-pin"), PathBuf::from);
    assert!(
        home.join("toolchains").is_dir(),
        "no pinned toolchain in {home:?}, set BLOODLUST_PIN_HOME"
    );

    home
}

pub(super) fn pinned_cargo() -> PathBuf {
    let pins = serde_json::from_str::<Value>(PIN).unwrap();
    let pin = match env::var("BLOODLUST_TEST_COMMIT") {
        Ok(commit) if pins["commit"] != commit => pins["additional"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["commit"] == commit)
            .unwrap(),
        _ => &pins,
    };
    let text = |field: &str| pin[field].as_str().unwrap().to_owned();
    let toolchain = format!("{}-{}", text("channel"), text("host"));

    pin_home()
        .join("toolchains")
        .join(toolchain)
        .join("bin/cargo")
}

/// Copies a file or directory without build output
fn copy(from: &Path, to: &Path) {
    if from.is_file() {
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(from, to).unwrap();
        return;
    }
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let name = entry.unwrap().file_name();
        if name != "target" {
            copy(&from.join(&name), &to.join(&name));
        }
    }
}

/// Runs a pristine build with the same Cargo, compiler, target and profile as the checker
pub fn plain_library_build(package: &str, profile: Profile) -> String {
    let output = build_library(&fixtures(), package, profile);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    stderr
}

/// Builds a copy of a consumer with the same compiler as the checker
pub(super) fn build_library(directory: &Path, package: &str, profile: Profile) -> Output {
    let root = TempDir::new("plain");
    let cargo = pinned_cargo();
    let rustc = cargo.with_file_name("rustc");
    let pin: Value = serde_json::from_str(PIN).unwrap();
    clean_command(&cargo)
        .env("RUSTC", rustc)
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env("CARGO_TARGET_DIR", root.path("target"))
        .env("CARGO_BUILD_BUILD_DIR", root.path("build"))
        .env("CARGO_INCREMENTAL", "0")
        .args(["build", "--locked", "--lib", "-p", package])
        .args(["--config", "build.rustc-workspace-wrapper=\"\""])
        .args(["--target", pin["host"].as_str().unwrap()])
        .arg("--manifest-path")
        .arg(directory.join("Cargo.toml"))
        .args(profile.args())
        .output()
        .unwrap()
}

#[test]
fn driver_preserves_crate_syntax_in_members_and_dependencies() {
    use bloodlust_checker::report::{DriverReport, REQUEST_ENV};
    use serde_json::json;

    let sysroot = pinned_cargo()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    let rustc = sysroot.join("bin/rustc");
    let host = serde_json::from_str::<Value>(PIN).unwrap()["host"]
        .as_str()
        .unwrap()
        .to_owned();
    let cases = [
        (
            "collision",
            r#"
            pub mod bloodlust_check { pub use core::prelude::rust_2021::derive; }
            #[bloodlust_check::derive(Debug)]
            pub struct Demo;
        "#,
        ),
        (
            "shadow",
            "#![no_std]\nextern crate std;\nextern crate std as core;",
        ),
        (
            "path",
            "#[macro_export] macro_rules! direct { () => { 1 } }\npub fn f() -> i32 { crate::direct!() }",
        ),
        (
            "tools",
            r#"
            #![feature(register_tool, custom_inner_attributes)]
            #![register_tool(own, bloodlust_check)]
            #![own::crate_option]
            #![bloodlust_check::package("bloodlust")]
            #[own::option] pub fn f() {}
        "#,
        ),
    ];
    for (name, source) in cases {
        for selected in [false, true] {
            let dir = TempDir::new(name);
            let request = dir.path("request.json");
            let report = dir.path("report.json");
            let input = dir.path("lib.rs");
            fs::write(&input, source).unwrap();
            fs::write(
                &request,
                json!({
                    "schema": 5, "run_id": "driver-test", "report_path": report,
                    "package": name, "target": {"kind": "lib", "name": name},
                    "host": host, "profile": "dev"
                })
                .to_string(),
            )
            .unwrap();
            let mut driver = clean_command(&binary(DRIVER));
            driver
                .env("LD_LIBRARY_PATH", sysroot.join("lib"))
                .env("SYSROOT", &sysroot)
                .env("CARGO_PKG_NAME", name)
                .env(REQUEST_ENV, request)
                .arg(&rustc)
                .args([
                    "--target",
                    &host,
                    "--crate-name",
                    name,
                    "--crate-type=lib",
                    "--edition=2021",
                    "--deny=warnings",
                    "--out-dir",
                ])
                .arg(dir.path(""))
                .arg(input);
            if selected {
                driver.env("CARGO_PRIMARY_PACKAGE", "1");
            }
            let output = driver.output().unwrap();
            let stderr = String::from_utf8(output.stderr).unwrap();
            if name == "tools" {
                assert!(
                    !output.status.success() && stderr.contains("E0554"),
                    "{stderr}"
                );
                assert!(!report.exists());
                continue;
            }
            assert!(
                output.status.success() && stderr.is_empty(),
                "{name} selected={selected}\n{stderr}"
            );
            assert!(dir.path(&format!("lib{name}.rlib")).is_file());
            assert_eq!(report.exists(), selected);
            if selected {
                let report: DriverReport =
                    serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
                assert_eq!(report.build().package.as_str(), name);
            }
        }
    }
}

/// Use the unpacked pair when testing a binary distribution outside the build tree
fn binary(built: &str) -> PathBuf {
    if built == DRIVER
        && let Ok(commit) = env::var("BLOODLUST_TEST_COMMIT")
    {
        return repository()
            .join("bin")
            .join(format!("bloodlust-driver-{commit}"));
    }
    let path = Path::new(built);
    match env::var_os("BLOODLUST_TEST_CONSUMER") {
        Some(_) => repository().join("bin").join(path.file_name().unwrap()),
        None => path.to_owned(),
    }
}

/// Keep the full records for a cross-compiler comparison, including refusals
fn capture(text: &str) {
    static NEXT_REPORT: AtomicU32 = AtomicU32::new(0);
    if let Some(dir) = env::var_os("BLOODLUST_TEST_REPORTS") {
        let id = NEXT_REPORT.fetch_add(1, Ordering::Relaxed);
        fs::write(PathBuf::from(dir).join(format!("{id}.json")), text).unwrap();
    }
}

#[test]
fn a_bad_constant_reached_from_a_contract_is_a_build_error() {
    let project = Consumer::new("instance");
    project.edit(
        "frame-renderer/src/main.rs",
        "    scene::paint(sample, texture, pixels);",
        "    fn require<const N: usize>() { const { assert!(N > 0) } }
    require::<0>();
    scene::paint(sample, texture, pixels);",
    );
    let result = project.root.path("failed.json");
    let output = clean_command(&binary(COMMAND))
        .env("BLOODLUST_CACHE_DIR", project.root.path("cache"))
        .args(["check", "--manifest-path"])
        .arg(project.fixtures().join("Cargo.toml"))
        .args([
            "-p",
            "frame-renderer",
            "--bin",
            "frame-renderer",
            "--expect",
        ])
        .arg(project.fixtures().join("frame-renderer/expect.json"))
        .arg("--json")
        .arg(&result)
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("E0080") && stderr.contains("N > 0"),
        "{stderr}"
    );
    let text = fs::read_to_string(result).unwrap();
    capture(&text);
    let result: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(result["result"], "tool-failure");
}

#[test]
fn simultaneous_checks_share_dependencies_and_keep_their_own_reports() {
    let project = Consumer::new("concurrent");
    let barrier = std::sync::Barrier::new(2);
    let run = |out: &str| {
        barrier.wait();
        check(
            clean_command(&binary(COMMAND)),
            &project.fixtures(),
            crate::controls::RENDERER.selection,
            Profile::Dev,
            &project.root.path(out),
        )
    };
    let results = std::thread::scope(|scope| {
        let first = scope.spawn(|| run("first.json"));
        let second = run("second.json");
        [first.join().unwrap(), second]
    });
    for result in &results {
        assert_eq!(result.status, Some(0), "{}", result.stderr);
        assert!(result.stderr.contains("Checking frame-renderer"));
    }
    assert_ne!(
        results[0].result["report"]["run_id"],
        results[1].result["report"]["run_id"]
    );
    assert_eq!(
        results
            .iter()
            .filter(|run| run.stderr.contains("Checking palette"))
            .count(),
        1
    );
}

#[test]
fn runtime_records_do_not_survive_manifest_or_dependency_edits() {
    use std::os::unix::fs::MetadataExt;

    fn record(dir: &Path) -> Option<fs::File> {
        fs::read_dir(dir).unwrap().find_map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                record(&path)
            } else if path.extension().is_some_and(|ext| ext == "bloodlust") {
                Some(fs::File::open(path).unwrap())
            } else {
                None
            }
        })
    }

    let project = Consumer::new("reviewed");
    let check = || {
        let result = project.check(crate::controls::RENDERER.selection, Profile::Dev);
        assert_eq!(result.status, Some(0), "{}", result.stderr);
        record(&project.root.path("cache")).unwrap()
    };
    let first = check();
    assert_eq!(
        first.metadata().unwrap().ino(),
        check().metadata().unwrap().ino()
    );
    for input in ["../Cargo.toml", "../bloodlust-macros/src/lib.rs"] {
        let old = record(&project.root.path("cache")).unwrap();
        let text = fs::read_to_string(project.fixtures().join(input)).unwrap();
        project.write(input, &format!("{text}\n"));
        let new = check();
        assert_eq!(old.metadata().unwrap().nlink(), 0, "{input}");
        assert_ne!(new.metadata().unwrap().len(), 0);
    }
}

#[test]
fn a_new_session_reuses_dependencies_unless_they_read_the_changed_id() {
    let project = Consumer::new("terminal");
    project.edit(
        "scene/src/lib.rs",
        "pixel[2] = sample;",
        "let _ = env!(\"CI_JOB_ID\"); pixel[2] = sample;",
    );
    let run = |job: &str, new_session: bool| {
        let mut command = clean_command(&binary(COMMAND));
        command
            .current_dir(project.root.path("consumer"))
            .env("CI_JOB_ID", job);
        if new_session {
            command.envs([
                ("PATH", "/bin:/usr/bin"),
                ("TERM", "xterm"),
                ("LANG", "C"),
                ("CLAUDE_CODE_SESSION_ID", "second"),
                ("T3CODE_THREAD_ID", "other"),
                ("INVOCATION_ID", "another"),
                ("HOMEBASED_TASK_ID", "new-task"),
            ]);
        }
        let result = check(
            command,
            &project.fixtures(),
            crate::controls::RENDERER.selection,
            Profile::Dev,
            &project.root.path("result.json"),
        );
        assert_eq!(result.status, Some(0), "{}", result.stderr);
        let mut built = result
            .stderr
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                matches!(words.next(), Some("Checking" | "Compiling"))
                    .then(|| words.next().unwrap().to_owned())
            })
            .collect::<Vec<_>>();
        built.sort();
        built
    };
    assert!(run("123", false).contains(&"scene".to_owned()));
    assert_eq!(run("123", true), ["frame-renderer"]);
    assert_eq!(run("456", true), ["frame-renderer", "scene"]);
    // ambient RUSTFLAGS is rejected, but Cargo configuration flags must invalidate a warm build
    let config = project.root.path("consumer/.cargo");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        "[build]\nrustflags = ['--cfg', 'changed']\n",
    )
    .unwrap();
    assert!(run("456", true).contains(&"scene".to_owned()));
}

#[test]
fn build_errors_have_source_locations_and_count_omissions() {
    let project = Consumer::new("compile-errors");
    let mut source = "fn main() {\n".to_owned();
    for _ in 0..7 {
        source.push_str("    let _: u32 = true;\n");
    }
    source.push_str("}\n");
    project.write("frame-renderer/src/main.rs", &source);
    let result = project.root.path("errors.json");
    let output = start(
        clean_command(&binary(COMMAND)),
        &project.fixtures(),
        crate::controls::RENDERER.selection,
        Profile::Dev,
        &result,
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("error[E0308]"), "{stderr}");
    let report: Value = serde_json::from_slice(&fs::read(result).unwrap()).unwrap();
    assert_eq!(report["result"], "tool-failure");
    let diagnostics = &report["diagnostics"];
    assert_eq!(diagnostics["remaining"], 2, "{report}");
    let errors = diagnostics["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 5);
    for (i, error) in errors.iter().enumerate() {
        assert_eq!(error["code"], "E0308");
        assert_eq!(error["message"], "mismatched types");
        let at = &error["location"];
        assert!(
            at["file"]
                .as_str()
                .unwrap()
                .ends_with("frame-renderer/src/main.rs")
        );
        assert_eq!(at["line"], i + 2);
        assert_eq!(at["column"], 18);
    }
}

#[path = "harness/reuse.rs"]
mod reuse;

#[test]
fn batch_inventory_covers_every_target_and_builds_shared_crates_once() {
    let project = Consumer::new("batch");
    let root = project.root.path("consumer/batch");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver='3'\nmembers=['one','two','shared','derive']\n",
    )
    .unwrap();
    for package in ["one", "two", "shared"] {
        let dir = root.join(package);
        fs::create_dir_all(dir.join("src")).unwrap();
        let dependencies = if package == "shared" {
            ""
        } else {
            "[dependencies]\nbloodlust={path='../..'}\nshared={path='../shared'}\n"
        };
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname='{package}'\nversion='1.0.0'\nedition='2024'\n{dependencies}"),
        )
        .unwrap();
    }
    fs::create_dir_all(root.join("derive/src")).unwrap();
    fs::write(
        root.join("derive/Cargo.toml"),
        "[package]\nname='derive'\nversion='1.0.0'\nedition='2024'\n[lib]\nproc-macro=true\n",
    )
    .unwrap();
    fs::write(root.join("derive/src/lib.rs"), "").unwrap();
    fs::write(root.join("shared/src/lib.rs"), "pub fn read() -> u8 { 7 }").unwrap();
    fs::write(
        root.join("one/src/lib.rs"),
        "#[bloodlust::contract(effects())] pub fn read() -> u8 { shared::read() }",
    )
    .unwrap();
    fs::write(
        root.join("one/src/main.rs"),
        "#[bloodlust::contract(effects())] fn main() { let _ = one::read(); }",
    )
    .unwrap();
    fs::write(
        root.join("two/src/main.rs"),
        "#[bloodlust::contract(effects())] fn main() { let _ = std::time::Instant::now(); }",
    )
    .unwrap();

    reuse::cargo(&root, &["generate-lockfile"]);
    let invoke = |action: &str, selection: &[&str], expected| {
        batch_command(&root, action, selection, expected)
    };
    let packages = [
        "-p", "one", "-p", "two", "--lib", "--lib", "--bin", "one", "--bin", "two",
    ];
    let (entries, cold) = invoke("inventory", &packages, 0);
    assert_eq!(entries["targets"].as_array().unwrap().len(), 3);
    assert_eq!(cold.matches("Checking shared ").count(), 1, "{cold}");
    let (result, warm) = invoke("check", &packages, 1);
    assert!(!warm.contains("Checking shared "), "{warm}");
    let targets = result["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 3);
    assert_eq!(
        targets
            .iter()
            .filter(|t| t["outcome"]["report"]["verdict"] == "pass")
            .count(),
        2
    );
    assert_eq!(targets[2]["outcome"]["report"]["verdict"], "fail");
    assert_eq!(targets[2]["package"], "two");
    let (_, missing) = invoke("check", &["-p", "one", "-p", "two", "-p", "shared"], 2);
    assert!(missing.contains("missing package `shared`"), "{missing}");

    let (mut all, _) = invoke("inventory", &["--workspace"], 0);
    let (result, text) = invoke("check", &["--workspace"], 1);
    assert!(text.contains("has no contracts"), "{text}");
    let targets = result["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 5);
    assert_eq!(all["targets"].as_array().unwrap().len(), 5);
    let unsupported = targets
        .iter()
        .find(|target| target["package"] == "derive")
        .unwrap();
    assert_eq!(unsupported["outcome"]["result"], "no-contracts");
    assert_eq!(
        text.lines().last(),
        Some(
            "total: targets judged 3, without contracts 2, with errors 0, contracts passed 2, failed 1"
        )
    );
    let empty = targets
        .iter()
        .find(|target| target["package"] == "shared")
        .unwrap();
    assert_eq!(empty["outcome"]["result"], "no-contracts");
    assert!(empty["outcome"].get("report").is_none());
    assert!(
        targets
            .iter()
            .any(|target| target["outcome"]["report"]["verdict"] == "fail")
    );
    let targets = all["targets"].as_array_mut().unwrap();
    targets.push(targets[0].clone());
    fs::write(root.join("review.json"), serde_json::to_vec(&all).unwrap()).unwrap();
    let (_, extra) = invoke("check", &["--workspace"], 2);
    assert!(extra.contains("duplicate target"), "{extra}");
    invoke(
        "inventory",
        &["--workspace", "--bin", "one", "--bin", "two"],
        0,
    );
    let (only, _) = invoke("check", &["--workspace", "--bin", "one", "--bin", "two"], 1);
    assert_eq!(only["targets"].as_array().unwrap().len(), 2);
    fs::write(
        root.join("two/src/main.rs"),
        "#[bloodlust::contract(effects())] fn main() { let _ = shared::read(); }",
    )
    .unwrap();
    let bins = ["--workspace", "--bin", "one", "--bin", "two"];
    let (passing, _) = invoke("check", &bins, 0);
    assert!(
        passing["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|target| target["outcome"]["report"]["verdict"] == "pass")
    );
    fs::write(
        root.join("two/src/main.rs"),
        "fn main() { let _: u8 = false; }",
    )
    .unwrap();
    let (failed, text) = invoke("check", &bins, 2);
    assert!(
        text.ends_with("with errors 2, no contracts were judged\n"),
        "{text}"
    );
    let errors = failed["targets"].as_array().unwrap();
    assert_eq!(errors.len(), 2);
    for entry in errors {
        assert_eq!(entry["outcome"]["result"], "tool-failure");
        assert_eq!(
            entry["outcome"]["diagnostics"]["errors"][0]["code"],
            "E0308"
        );
    }
}

fn batch_command(root: &Path, action: &str, selection: &[&str], expected: i32) -> (Value, String) {
    let mut cmd = clean_command(&binary(COMMAND));
    cmd.current_dir(root)
        .env("BLOODLUST_CACHE_DIR", root.parent().unwrap().join("cache"))
        .arg(action)
        .args(["--manifest-path", "Cargo.toml"])
        .args(selection);
    let path = if action == "inventory" {
        let _ = fs::remove_file(root.join("review.json"));
        cmd.args(["--out", "review.json"]);
        "review.json"
    } else {
        cmd.args(["--expect", "review.json", "--json", "results.json"]);
        "results.json"
    };
    let output = cmd.output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(expected), "{stderr}");
    let json: Value = serde_json::from_slice(&fs::read(root.join(path)).unwrap()).unwrap();
    (json, stderr)
}

/// A target that left the workspace and a new one are both differences
fn review_updates_a_shared_file(root: &Path, inventory: &Value) {
    let gone = serde_json::json!({
        "schema": 1, "package": "gone", "target": {"kind": "lib", "name": "gone"}, "features": [],
        "roots": [{"path": "crate::read", "effects": [], "allocation": {"kind": "none"}, "copies": 0}],
    });
    let mut reviewed = inventory.clone();
    let package = reviewed["targets"][0]["package"].clone();
    reviewed["targets"][0] = gone;
    let file = root.join("review.json");
    fs::write(&file, reviewed.to_string()).unwrap();
    let review = |accept: &[&str], expected: i32| {
        let output = clean_command(&binary(COMMAND))
            .current_dir(root)
            .env("BLOODLUST_CACHE_DIR", root.parent().unwrap().join("cache"))
            .args(["review", "--manifest-path", "Cargo.toml", "--workspace"])
            .args(["--expect", "review.json"])
            .args(accept)
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(expected), "{stderr}");
        let written = serde_json::from_slice::<Value>(&fs::read(&file).unwrap()).unwrap();
        (String::from_utf8(output.stdout).unwrap(), written)
    };

    let (shown, unchanged) = review(&[], 2);
    assert_eq!(unchanged, reviewed);
    assert!(
        shown.contains(&format!("+ package `{}`, lib ", package.as_str().unwrap()))
            && shown.ends_with(
                "- package `gone`, lib `gone`\n  - crate::read: effects(), no_alloc(runtime), no_copy\n"
            ),
        "{shown}"
    );
    let (again, accepted) = review(&["--accept"], 0);
    assert_eq!(again, shown);
    assert_eq!(&accepted, inventory);
    let (_, same) = review(&[], 0);
    assert_eq!(&same, inventory);
}

#[test]
fn workspace_requires_a_judgment_even_for_the_runtime_and_its_macro() {
    let project = Consumer::new("empty-workspace");
    let root = project.root.path("consumer");
    let (inventory, _) = batch_command(&root, "inventory", &["--workspace"], 0);
    let entries = inventory["targets"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .all(|entry| entry["roots"] == serde_json::json!([])),
        "{entries:?}"
    );
    let (result, text) = batch_command(&root, "check", &["--workspace"], 2);
    let targets = result["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2);
    review_updates_a_shared_file(&root, &inventory);
    assert!(
        targets
            .iter()
            .all(|t| t["outcome"]["result"] == "no-contracts"),
        "{targets:?}"
    );
    assert!(text.contains("package `bloodlust-macros`"), "{text}");
    assert!(text.ends_with("no contracts were judged\n"), "{text}");
}

#[test]
fn workspace_counts_crates_that_must_finish_their_values() {
    let project = Consumer::new("duties");
    let root = project.root.path("consumer/duties");
    for name in ["kept", "lost", "plain"] {
        fs::create_dir_all(root.join(name).join("src")).unwrap();
        fs::write(
            root.join(name).join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nbloodlust={{path='../..'}}\n"),
        )
        .unwrap();
    }
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver='3'\nmembers=['kept','lost','plain']\n",
    )
    .unwrap();
    let write = |name: &str, text: &str| {
        fs::write(root.join(name).join("src/lib.rs"), text).unwrap();
    };
    let finishes = "pub fn end(duty: bloodlust::linear::Duty) { duty.fulfil() }";
    write("kept", finishes);
    write("lost", "pub fn end(_: bloodlust::linear::Duty) {}");
    write("plain", "pub fn nothing() {}");
    reuse::cargo(&root, &["generate-lockfile"]);

    // no function has a contract, and the crates with a duty are judged anyway
    let workspace = ["--workspace"];
    let (inventory, _) = batch_command(&root, "inventory", &workspace, 0);
    for entry in inventory["targets"].as_array().unwrap() {
        assert_eq!(entry["roots"], serde_json::json!([]));
        let requested = match entry["package"].as_str().unwrap() {
            "plain" => Value::Null,
            _ => serde_json::json!(["bloodlust::linear::Duty"]),
        };
        assert_eq!(entry["must_finish"], requested);
    }
    let (_, text) = batch_command(&root, "check", &workspace, 1);
    assert_eq!(
        text.lines().last(),
        Some(
            "total: targets judged 2, without contracts 1, with errors 0, no contracts were judged, crate-wide checks passed 1, failed 1"
        )
    );
    write("lost", finishes);
    batch_command(&root, "check", &workspace, 0);

    // the last duty of a crate cannot disappear unnoticed, and neither can a first one appear
    for (changed, text, restored) in [
        ("kept", "pub fn end() {}", finishes),
        ("plain", finishes, "pub fn nothing() {}"),
    ] {
        write(changed, text);
        let (_, text) = batch_command(&root, "check", &workspace, 2);
        assert!(text.contains("BL304"), "{changed}: {text}");
        write(changed, restored);
    }
}

#[test]
fn workspace_empty_targets_are_neutral_only_when_reviewed_and_contract_free() {
    let project = Consumer::new("mixed");
    let root = project.root.path("consumer/mixed");
    for name in ["corelib", "plain", "derive"] {
        fs::create_dir_all(root.join(name).join("src")).unwrap();
        fs::write(root.join(name).join("src/lib.rs"), "").unwrap();
        let options = if name == "derive" {
            "[lib]\nproc-macro=true\n[dependencies]\nreader={package='corelib',path='../corelib',optional=true}\n[dev-dependencies]\nbloodlust={path='../..'}"
        } else {
            "[dependencies]\nbloodlust={path='../..'}"
        };
        fs::write(
            root.join(name).join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='1.0.0'\nedition='2024'\n{options}\n"),
        )
        .unwrap();
    }
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver='3'\nmembers=['corelib','plain','derive']\n",
    )
    .unwrap();
    let contract = "#[bloodlust::contract(effects())] pub fn read() {}";
    fs::write(root.join("corelib/src/lib.rs"), contract).unwrap();
    reuse::cargo(&root, &["generate-lockfile"]);
    let workspace = ["--workspace"];
    let (inventory, _) = batch_command(&root, "inventory", &workspace, 0);
    let entries = inventory["targets"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    for name in ["derive", "plain"] {
        let entry = entries.iter().find(|e| e["package"] == name).unwrap();
        assert_eq!(entry["roots"], serde_json::json!([]));
    }
    let (checked, text) = batch_command(&root, "check", &workspace, 0);
    let targets = checked["targets"].as_array().unwrap();
    assert_eq!(
        targets
            .iter()
            .filter(|t| t["outcome"]["result"] == "no-contracts")
            .count(),
        2
    );
    assert_eq!(
        text.lines().last(),
        Some(
            "total: targets judged 1, without contracts 2, with errors 0, contracts passed 1, failed 0"
        )
    );

    fs::write(root.join("plain/src/lib.rs"), contract).unwrap();
    let (added, text) = batch_command(&root, "check", &workspace, 2);
    assert!(
        added["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["package"] == "plain" && t["outcome"]["result"] == "inventory-mismatch")
    );
    assert!(
        text.ends_with("with errors 1, contracts passed 1, failed 0\n"),
        "{text}"
    );
    fs::write(root.join("plain/src/lib.rs"), "").unwrap();
    fs::write(
        root.join("corelib/src/lib.rs"),
        contract.replace("{}", "{ let _ = std::time::Instant::now(); }"),
    )
    .unwrap();
    let (_, text) = batch_command(&root, "check", &workspace, 1);
    assert!(text.ends_with("contracts passed 0, failed 1\n"), "{text}");

    // the optional edge through an alias now reaches bloodlust transitively
    let enabled = ["--workspace", "--all-features"];
    let (unknown, text) = batch_command(&root, "check", &enabled, 2);
    assert!(
        text.contains("Add the `rlib` crate type") && text.contains("`-p`"),
        "{text}"
    );
    assert!(
        unknown["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["package"] == "derive" && t["outcome"]["result"] == "tool-failure")
    );
    let (inventory, _) = batch_command(&root, "inventory", &enabled, 0);
    let entry = inventory["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["package"] == "derive")
        .unwrap();
    assert_eq!(entry.get("roots"), Some(&Value::Null));
    let (_, text) = batch_command(&root, "check", &enabled, 2);
    assert!(
        text.ends_with("with errors 1, contracts passed 0, failed 1\n"),
        "{text}"
    );

    // a renamed macro package alone is enough to make a cdylib unsafe to skip
    fs::write(root.join("derive/Cargo.toml"), "[package]\nname='derive'\nversion='1.0.0'\nedition='2024'\n[lib]\ncrate-type=['cdylib']\n[dependencies]\nattr={package='bloodlust-macros',path='../../bloodlust-macros'}\n").unwrap();
    reuse::cargo(&root, &["generate-lockfile"]);
    batch_command(&root, "inventory", &workspace, 0);
    let (_, text) = batch_command(&root, "check", &workspace, 2);
    assert!(
        text.contains("cannot check the library of `derive`"),
        "{text}"
    );
}

#[path = "harness/gates.rs"]
mod gates;

#[test]
fn a_selected_runtime_still_has_to_earn_its_meter_rules() {
    let project = Consumer::new("selected-runtime");
    let root = project.root.path("consumer");
    project.edit(
        "../Cargo.toml",
        "members = [\"bloodlust-macros\"]",
        "members = [\"bloodlust-macros\", \"user\"]",
    );
    fs::create_dir_all(root.join("user/src")).unwrap();
    fs::write(root.join("user/Cargo.toml"), "[package]\nname='user'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nbloodlust={path='..'}\n").unwrap();
    fs::write(
        root.join("user/src/lib.rs"),
        "#[bloodlust::contract(effects(), no_alloc(runtime))] pub fn fine(x: u8) -> u8 { x }",
    )
    .unwrap();
    reuse::cargo(&root, &["generate-lockfile"]);
    let single = ["-p", "user", "--lib"];
    batch_command(&root, "inventory", &single, 0);
    let (reference, _) = batch_command(&root, "check", &single, 0);
    assert_eq!(reference["report"]["verdict"], "pass");
    let workspace = ["--workspace"];
    batch_command(&root, "inventory", &workspace, 0);
    let check = |status| {
        let (result, _) = batch_command(&root, "check", &workspace, status);
        let targets = result["targets"].as_array().unwrap();
        assert!(
            targets
                .iter()
                .any(|t| t["package"] == "bloodlust" && t["outcome"]["result"] == "no-contracts")
        );
        targets.iter().find(|t| t["package"] == "user").unwrap()["outcome"]["report"].clone()
    };
    for _ in 0..2 {
        let report = check(0);
        assert_eq!(report["roots"], reference["report"]["roots"]);
        assert_eq!(report["assumptions"], reference["report"]["assumptions"]);
    }
    // a reused exemption would hide the clock read in the changed guard
    let source = project.edit(
        "../src/meter.rs",
        "match open_scope() {",
        "let _ = std::time::Instant::now(); match open_scope() {",
    );
    let edited = check(1);
    assert_eq!(edited["verdict"], "fail");
    for rule in ["meter::enter-budget", "meter::budget-guard-drop"] {
        assert!(
            reference["report"]["roots"][0]["rule_hits"][rule]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(
            edited["roots"][0]["rule_hits"].get(rule).is_none(),
            "{edited:#}"
        );
    }
    assert!(
        edited["roots"][0]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "BL101" && f["violation"]["service"] == "clock"),
        "{edited:#}"
    );
    project.write("../src/meter.rs", &source);
    assert_eq!(check(0)["roots"], reference["report"]["roots"]);
}

#[test]
fn batch_errors_name_the_entry_and_keep_the_policy_error() {
    let project = Consumer::new("batch-policy");
    let root = project.root.path("consumer");
    let workspace = ["--workspace"];
    let (mut review, _) = batch_command(&root, "inventory", &workspace, 0);
    let index = review["targets"].as_array().unwrap().len() - 1;
    assert_eq!(review["targets"][index]["package"], "bloodlust-macros");
    let check = |review: &Value| {
        let text = format!("\n\n{}", serde_json::to_string_pretty(review).unwrap());
        fs::write(root.join("review.json"), text).unwrap();
        batch_command(&root, "check", &workspace, 2).0
    };
    review["targets"][index]["schema"] = 2.into();
    let empty = check(&review);
    assert_eq!(
        empty["targets"][index]["outcome"]["result"], "no-contracts",
        "{empty}"
    );

    review["targets"][index]["schema"] = 1.into();
    let wrong = check(&review);
    assert!(
        wrong["message"].as_str().unwrap().contains("schema 1"),
        "{wrong}"
    );

    review["targets"][index]["schema"] = 2.into();
    review["targets"][index]["roots"] = serde_json::json!([{
        "path":"crate::read", "effects":["clok"], "allocation":{"kind":"unlimited"}, "clauses":[]
    }]);
    let assert_error = |review: &Value, mistake: &str| {
        let typo = check(review);
        let message = typo["message"].as_str().unwrap();
        let file = fs::read_to_string(root.join("review.json")).unwrap();
        let line = file
            .lines()
            .position(|line| line.contains(mistake))
            .unwrap()
            + 1;
        assert!(
            message.contains("package `bloodlust-macros`, lib `bloodlust_macros`")
                && message.contains(mistake)
                && message.contains(&format!("at line {line} column ")),
            "{message}, expected line {line}"
        );
    };
    assert_error(&review, "clok");
    let entry = review["targets"][index].as_object_mut().unwrap();
    let roots = entry.remove("roots").unwrap();
    entry.insert("rootz".into(), roots);
    assert_error(&review, "rootz");
}

/// A dependency uses the runtime, but the only local loss is a standard handle
#[test]
fn received_duty_does_not_hide_a_lost_handle() {
    let project = Consumer::new("received-handle");
    let root = project.fixtures().join("static-matrix/received");
    project.edit(
        "static-matrix/received/Cargo.toml",
        "[lints]",
        "[package.metadata.bloodlust]\nmust-finish=['std::thread::JoinHandle']\n[lints]",
    );
    let selected = ["-p", "matrix-received", "--bin", "matrix-received"];
    let (inventory, _) = batch_command(&root, "inventory", &selected, 0);
    let handle = "std::thread::JoinHandle";
    assert_eq!(inventory["must_finish"], serde_json::json!([handle]));
    project.write(
        "static-matrix/received/src/main.rs",
        "use matrix_helper as _; fn main() { std::thread::spawn(|| 1); }",
    );
    let (result, text) = batch_command(&root, "check", &selected, 1);
    let losses = result["report"]["obligations"]["findings"]
        .as_array()
        .unwrap();
    assert_eq!(losses.len(), 1, "{text}");
    assert_eq!(losses[0]["subject"], handle);
    assert_eq!(losses[0]["code"], "BL103");
    assert!(text.contains("nobody joined"), "{text}");

    // a gap at a call that receives only a handle belongs to the handle check
    project.write(
        "static-matrix/received/src/main.rs",
        r#"use matrix_helper as _;
        unsafe extern "C" { fn give(h: Box<std::thread::JoinHandle<()>>); }
        fn main() { unsafe { give(Box::new(std::thread::spawn(|| ()))) } }"#,
    );
    let (result, text) = batch_command(&root, "check", &selected, 1);
    let gap = &result["report"]["obligations"]["findings"][0];
    assert_eq!(gap["subject"], handle, "{text}");
    assert_eq!(gap["code"], "BL201");
}

/// A binary links the library of its package, which no dependency list shows
#[test]
fn received_duty_from_the_library_of_the_same_package_is_judged() {
    let project = Consumer::new("own-library");
    let root = project.path("app");
    fs::create_dir_all(root.join("src")).unwrap();
    let write = |name: &str, body: &str| fs::write(root.join(name), body).unwrap();
    write(
        "Cargo.toml",
        "[workspace]\n[package]\nname='app'\nversion='0.0.1'\nedition='2024'\n\
        [dependencies]\nbloodlust={path='../consumer'}\n",
    );
    write(
        "src/lib.rs",
        r#"
        pub struct Token(bloodlust::linear::Duty);
        impl Token { pub fn end(self) { self.0.fulfil() } }
        pub trait Sink { fn take<T>(&self, value: T, end: fn(T)); }
        pub fn feed(sink: &impl Sink) {
            sink.take(Token(bloodlust::linear::Duty::new()), Token::end)
        }
    "#,
    );
    // the binary names neither the token nor a duty
    let program = |body: &str| {
        format!(
            "struct Eat;
            impl app::Sink for Eat {{ fn take<T>(&self, value: T, end: fn(T)) {{ {body} }} }}
            fn main() {{ app::feed(&Eat) }}"
        )
    };
    write("src/main.rs", &program("let _ = (value, end);"));
    reuse::cargo(&root, &["generate-lockfile"]);
    let selected = ["-p", "app", "--bin", "app"];
    batch_command(&root, "inventory", &selected, 0);
    let (result, text) = batch_command(&root, "check", &selected, 1);
    let losses = result["report"]["obligations"]["findings"]
        .as_array()
        .unwrap();
    assert_eq!(losses.len(), 1, "{text}");
    assert_eq!(losses[0]["code"], "BL103", "{text}");
    assert_eq!(losses[0]["subject"], "bloodlust::linear::Duty");
}

/// A second runtime supplies a different type to an implementation that accepts every type
#[test]
fn received_duty_from_another_runtime_is_never_silent() {
    let project = Consumer::new("two-runtimes");
    let root = project.path("app");
    let write = |name: &str, package: &str, body: &str| {
        let path = project.path(name);
        fs::create_dir_all(path.join("src")).unwrap();
        fs::write(
            path.join("Cargo.toml"),
            format!("[workspace]\n[package]\nedition='2024'\nversion='0.0.1'\n{package}\n"),
        )
        .unwrap();
        fs::write(path.join("src/lib.rs"), body).unwrap();
    };
    write(
        "other",
        "name='bloodlust'",
        r#"
        pub mod linear {
            pub struct Duty;
            impl Drop for Duty { fn drop(&mut self) { panic!() } }
        }
    "#,
    );
    write(
        "bridge",
        "name='bridge'\n[dependencies]\nbloodlust={path='../other'}",
        r#"
        use bloodlust::linear::Duty;
        pub trait Takes<T> { fn take(&self, value: T); }
        pub fn give(sink: &impl Takes<Duty>) { sink.take(Duty) }
    "#,
    );
    write(
        "app",
        "name='app'\n[dependencies]\nbloodlust={path='../consumer'}\nbridge={path='../bridge'}",
        r#"
        pub fn finish() { bloodlust::linear::Duty::new().fulfil() }
        struct Discard;
        impl<T> bridge::Takes<T> for Discard { fn take(&self, _: T) {} }
        pub fn receive() { bridge::give(&Discard) }
    "#,
    );
    reuse::cargo(&root, &["generate-lockfile"]);
    let selected = ["-p", "app", "--lib"];
    let (inventory, _) = batch_command(&root, "inventory", &selected, 0);
    let duty = "bloodlust::linear::Duty";
    assert_eq!(inventory["must_finish"], serde_json::json!([duty]));
    let (result, text) = batch_command(&root, "check", &selected, 1);
    let findings = result["report"]["obligations"]["findings"]
        .as_array()
        .unwrap();
    for code in ["BL103", "BL201"] {
        assert!(
            findings
                .iter()
                .any(|lost| lost["code"] == code && lost["subject"] == duty),
            "{text}"
        );
    }
    assert!(text.contains("unreviewed build"), "{text}");

    // the unreviewed runtime is still present when the crate never names a duty
    fs::write(root.join("src/lib.rs"), "use bridge as _;").unwrap();
    let (_, text) = batch_command(&root, "check", &selected, 1);
    assert!(text.contains("unreviewed build"), "{text}");
    // removing the bridge from the loaded code leaves only the reviewed definition
    fs::write(
        root.join("src/lib.rs"),
        "pub fn finish() { bloodlust::linear::Duty::new().fulfil() }",
    )
    .unwrap();
    let (result, _) = batch_command(&root, "check", &selected, 0);
    assert_eq!(result["report"]["obligations"]["outcome"], "pass");

    // a compatibility release can export the exact same definition as the current runtime
    write(
        "other",
        "name='bloodlust'\n[dependencies]\nreal={package='bloodlust',path='../consumer'}",
        "pub use real::linear;",
    );
    write(
        "bridge",
        "name='bridge'\n[dependencies]\nbloodlust={path='../other'}",
        "pub fn give() -> bloodlust::linear::Duty { bloodlust::linear::Duty::new() }",
    );
    fs::write(
        root.join("src/lib.rs"),
        "pub fn once() { drop(bloodlust::linear::Duty::new()) }
         pub fn two() { bridge::give().fulfil() }",
    )
    .unwrap();
    reuse::cargo(&root, &["generate-lockfile"]);
    let (result, text) = batch_command(&root, "check", &selected, 1);
    let findings = result["report"]["obligations"]["findings"]
        .as_array()
        .unwrap();
    assert_eq!(findings.len(), 1, "{text}");
    assert_eq!(findings[0]["code"], "BL103");
    assert_eq!(findings[0]["function"], "app::once");
    assert_eq!(findings[0]["subject"], duty);
}

#[test]
fn one_place_can_lose_two_types() {
    let project = Consumer::new("two-types");
    let root = project.fixtures().join("static-matrix/handles");
    project.write(
        "static-matrix/handles/src/lib.rs",
        r#"
        use std::{io::BufWriter, thread::JoinHandle};
        pub fn lose(pair: (JoinHandle<()>, BufWriter<Vec<u8>>)) { drop(pair) }
    "#,
    );
    let selected = ["-p", "matrix-handles", "--lib"];
    let (inventory, _) = batch_command(&root, "inventory", &selected, 0);
    let (report, text) = batch_command(&root, "check", &selected, 1);
    let result = &report["report"]["obligations"];
    assert_eq!(result["owners"], 1, "{text}");
    let subjects: Vec<_> = result["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|loss| &loss["subject"])
        .collect();
    assert_eq!(
        serde_json::json!(subjects),
        inventory["must_finish"],
        "{text}"
    );
}

/// Runs either source command with the same installed binaries and pin
pub(super) fn source_command() -> Command {
    clean_command(&binary(COMMAND))
}
