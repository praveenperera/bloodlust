//! Checks what a separate executable does when a guard refuses, fails or meets a panic
//!
//! The consumer is a package of its own, built once with unwinding and once with
//! `-C panic=abort`. It uses the profile of this test, so a release run also covers release builds

// its consumers use the default features, whatever this package is tested with
#![cfg(feature = "default")]

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::LazyLock,
    thread,
};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panics {
    Unwind,
    Abort,
}

impl Panics {
    /// How a process ends after an uncaught panic
    fn end(self) -> End {
        match self {
            Self::Unwind => End::Unwound,
            Self::Abort => End::Aborted,
        }
    }
}

/// Binary directories of both builds
struct Consumer {
    unwind: PathBuf,
    abort: PathBuf,
}

// the builds share no directory, so they can run at the same time
static CONSUMER: LazyLock<Consumer> = LazyLock::new(|| {
    thread::scope(|scope| {
        let abort = scope.spawn(|| build(Panics::Abort));

        Consumer {
            unwind: build(Panics::Unwind),
            abort: abort.join().unwrap(),
        }
    })
});

/// Writes the consumer package and a second copy of the runtime, then returns the binary directory
fn build(panics: Panics) -> PathBuf {
    let name = match panics {
        Panics::Unwind => "unwind",
        Panics::Abort => "abort",
    };
    let profile = if cfg!(debug_assertions) {
        "dev"
    } else {
        "release"
    };
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("meter-{profile}-{name}"));
    let copy = directory.join("copy");
    fs::create_dir_all(&copy).unwrap();

    // cargo identifies packages by name and version, so the second copy needs another version
    write(
        &copy.join("Cargo.toml"),
        &format!(
            r#"[package]
name = "bloodlust"
version = "0.0.0"
edition = "2024"
publish = false

[lib]
path = '{ROOT}/src/lib.rs'

[features]
default = ["contract", "budget", "linear", "scratch"]
contract = []
budget = []
linear = []
scratch = []

[dependencies]
bloodlust-macros = {{ path = '{ROOT}/bloodlust-macros' }}
"#
        ),
    );
    write(
        &directory.join("Cargo.toml"),
        &format!(
            r#"[package]
name = "meter-consumer"
version = "0.0.0"
edition = "2024"
publish = false

[[bin]]
name = "guard"
path = '{ROOT}/tests/meter_subproc/guard.rs'

[[bin]]
name = "other_copy"
path = '{ROOT}/tests/meter_subproc/other_copy.rs'

[dependencies]
bloodlust = {{ path = '{ROOT}' }}
other_bloodlust = {{ package = "bloodlust", path = "copy" }}

[workspace]
"#
        ),
    );
    // start from the reviewed versions, cargo then only adds the two new packages
    fs::copy(
        Path::new(ROOT).join("Cargo.lock"),
        directory.join("Cargo.lock"),
    )
    .unwrap();

    let target = directory.join("target");
    let mut cargo = Command::new(env::var_os("CARGO").expect("cargo runs this test"));
    cargo
        .args(["build", "--offline", "--profile", profile, "--target-dir"])
        .arg(&target)
        .current_dir(&directory)
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS");
    if panics == Panics::Abort {
        cargo.env("RUSTFLAGS", "-C panic=abort");
    }
    let output = cargo.output().unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));

    target.join(if profile == "dev" { "debug" } else { profile })
}

/// Leaves an unchanged file alone so that cargo can reuse its last build
fn write(path: &Path, content: &str) {
    if fs::read_to_string(path).is_ok_and(|current| current == content) {
        return;
    }

    fs::write(path, content).unwrap();
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(panics: Panics, binary: &str, case: &str) -> Output {
    let directory = match panics {
        Panics::Unwind => &CONSUMER.unwind,
        Panics::Abort => &CONSUMER.abort,
    };

    Command::new(directory.join(binary))
        .arg(case)
        .env("RUST_BACKTRACE", "0")
        .output()
        .unwrap()
}

#[derive(Debug, PartialEq, Eq)]
enum End {
    Success,
    /// The main thread ended by unwinding
    Unwound,
    Aborted,
}

fn end(output: &Output) -> End {
    #[cfg(unix)]
    let aborted = {
        use std::os::unix::process::ExitStatusExt;

        const SIGABRT: i32 = 6;
        output.status.signal() == Some(SIGABRT)
    };
    #[cfg(not(unix))]
    let aborted = !matches!(output.status.code(), Some(0 | 101));

    match output.status.code() {
        _ if aborted => End::Aborted,
        Some(0) => End::Success,
        Some(101) => End::Unwound,
        _ => panic!("unexpected status {}", output.status),
    }
}

/// Runs one case of the guard binary and compares its standard output and end
fn guard(panics: Panics, case: &str, expected: End, progress: &str) -> String {
    let output = run(panics, "guard", case);
    let stderr = text(&output.stderr);

    assert_eq!(end(&output), expected, "{panics:?} {case}: {stderr}");
    assert_eq!(text(&output.stdout), progress, "{panics:?} {case}");

    stderr
}

#[test]
fn guards_that_hold_return_normally() {
    for panics in [Panics::Unwind, Panics::Abort] {
        for (case, progress) in [
            ("within", "start\nbody\nreturned\n"),
            ("decision", "start\nreturned\n"),
        ] {
            assert_eq!(guard(panics, case, End::Success, progress), "");
        }
    }
}

#[test]
fn failed_assertions_name_the_function_and_the_cause() {
    let cases = [
        (
            "unprepared",
            "start\n",
            "bloodlust: contract setup failed in `consumer::guarded`: this thread is not \
             prepared, call bloodlust::prepare_counting first\n",
        ),
        (
            "requests",
            "start\nbody\n",
            "bloodlust: contract budget exceeded in `consumer::guarded`: \
             1 of 0 allowed requests\n",
        ),
        (
            "bytes",
            "start\nbody\n",
            "bloodlust: contract budget exceeded in `consumer::guarded`: \
             32 of 31 allowed bytes\n",
        ),
        (
            "both",
            "start\nbody\n",
            "bloodlust: contract budget exceeded in `consumer::guarded`: \
             1 of 0 allowed requests and 32 of 0 allowed bytes\n",
        ),
        (
            "incomplete",
            "start\nbody\n",
            "bloodlust: contract accounting incomplete in `consumer::guarded`: \
             measured scopes closed out of order\n",
        ),
    ];

    for panics in [Panics::Unwind, Panics::Abort] {
        for (case, progress, diagnostic) in cases {
            let stderr = guard(panics, case, panics.end(), progress);

            assert!(stderr.contains(diagnostic), "{panics:?} {case}: {stderr}");
            assert_eq!(stderr.matches("panicked at").count(), 1, "{stderr}");
        }
    }
}

#[test]
fn a_panic_from_the_body_is_the_only_report() {
    for panics in [Panics::Unwind, Panics::Abort] {
        let stderr = guard(panics, "body-panic", panics.end(), "start\nbody\n");

        assert!(stderr.contains("body failed"), "{stderr}");
        // the body also went over its budget, which must not become a second panic
        assert!(!stderr.contains("bloodlust:"), "{stderr}");
    }
}

#[test]
fn a_guard_refuses_to_start_while_unwinding() {
    // a panic inside a destructor that runs during unwinding always aborts
    let stderr = guard(Panics::Unwind, "unwinding", End::Aborted, "start\n");
    assert!(stderr.contains("first failure"), "{stderr}");
    assert!(
        stderr.contains(
            "bloodlust: contract setup failed in `consumer::guarded`: a measured call cannot \
             start while the thread is unwinding"
        ),
        "{stderr}"
    );
}

#[test]
fn a_wrapper_from_another_copy_of_the_runtime_is_refused() {
    for panics in [Panics::Unwind, Panics::Abort] {
        let output = run(panics, "other_copy", "");

        assert_eq!(end(&output), End::Success, "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout), "copies are separate\n");
    }
}
