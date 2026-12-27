//! Starts the real binaries in a controlled environment and reads what they report

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command, Output},
    sync::atomic::{AtomicU32, Ordering},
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
}

impl Consumer {
    pub fn new(name: &str) -> Self {
        let root = TempDir::new(name);
        for part in CONSUMER_PARTS {
            copy(&repository().join(part), &root.path("consumer").join(part));
        }

        Self { root }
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
        let tools = self.root.path("tools");
        let unrelated = self.root.path("unrelated");
        if !tools.exists() {
            fs::create_dir(&tools).unwrap();
            fs::create_dir(&unrelated).unwrap();
            for binary in [COMMAND, DRIVER] {
                let binary = Path::new(binary);
                fs::copy(binary, tools.join(binary.file_name().unwrap())).unwrap();
            }
        }
        let names = fs::read_dir(&tools).unwrap().count();
        assert_eq!(names, 2, "only the two binaries are installed");

        let mut command = clean_command(&pinned_cargo());
        command
            .arg("bloodlust")
            .current_dir(&unrelated)
            .env(MARKERS, "1")
            .env("PATH", format!("{}:/usr/bin:/bin", tools.display()));
        let result = self.root.path("result.json");
        let checked = check(command, &self.fixtures(), selection, profile, &result);
        assert_eq!(
            fs::read_dir(&unrelated).unwrap().count(),
            0,
            "the check wrote into the working directory"
        );

        checked
    }
}

/// Checks a fixture in place with the built binaries
pub fn check_fixture(selection: Selection, profile: Profile) -> Checked {
    let root = TempDir::new(selection.package);
    let mut command = clean_command(Path::new(COMMAND));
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
    let command = clean_command(Path::new(COMMAND));
    let result = root.path("result.json");
    let output = start(command, &fixtures(), selection, profile, &result);
    let stderr = String::from_utf8(output.stderr).unwrap();
    let text = fs::read_to_string(result).unwrap_or_else(|error| panic!("{error}\n{stderr}"));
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
        .env("BLOODLUST_PIN_HOME", pin_home());
    if let Some(home) = env::var_os("CARGO_HOME") {
        command.env("CARGO_HOME", home);
    }

    command
}

/// Starts Cargo of the ordinary stable toolchain, which has never heard of the checker
pub fn stable_cargo(target: &Path) -> Command {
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
    let pin = serde_json::from_str::<Value>(PIN).unwrap();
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
