//! Builds programs through the driver and compares their bounds with what they do

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command, Output},
    sync::atomic::{AtomicU32, Ordering},
};

use bloodlust_checker::machine::{
    Artifact, EntryPanic, EntryStack, MACHINE_REQUEST_ENV, MachineRequest, PanicAnswer, StackBound,
    UnitRecord,
};
use object::{Object, ObjectSegment};
use serde_json::{Value, json};

pub const DRIVER: &str = env!("CARGO_BIN_EXE_bloodlust-driver");
const PIN: &str = include_str!("../../toolchain-pin.json");

/// Directory of one test, removed when the test is done
pub struct Workspace(PathBuf);

impl Workspace {
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);

        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("machine-{name}-{}-{id}", process::id()));
        fs::create_dir(&path).unwrap();
        let output = clean(&mut Command::new(toolchain().join("bin/rustc")))
            .arg(source("measure.rs"))
            .args(["--crate-type", "rlib", "--edition", "2024", "-O", "-o"])
            .arg(path.join("libmeasure.rlib"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        Self(path)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Writes a request for these units, given as package, kind and directory
    pub fn request(&self, name: &str, units: &[(&str, &str, &str)]) -> (PathBuf, MachineRequest) {
        let records = self.path(&format!("{name}-records"));
        fs::create_dir(&records).unwrap();
        let units = units
            .iter()
            .map(|(package, kind, directory)| {
                json!({
                    "package": package,
                    "target": { "kind": kind, "name": package },
                    "directory": self.path(directory),
                })
            })
            .collect::<Vec<_>>();
        let request = json!({ "records": records, "units": units });
        let path = self.path(&format!("{name}-request.json"));
        fs::write(&path, request.to_string()).unwrap();

        (path, serde_json::from_value(request).unwrap())
    }

    /// Compiles one file as the package `app`
    pub fn compile(&self, name: &str, source: &Path, flags: &[&str]) -> Built {
        let (output, request) = self.run(name, source, flags);
        assert!(output.status.success(), "{name} {flags:?} {output:?}");
        let program = self.path(name);

        Built {
            bytes: fs::read(&program).unwrap(),
            records: request.read_records().unwrap(),
            program,
        }
    }

    /// Runs the driver on one file, whether or not it accepts the file
    pub fn run(&self, name: &str, source: &Path, flags: &[&str]) -> (Output, MachineRequest) {
        let (path, request) = self.request(name, &[("app", "bin", "")]);
        // a file in another directory would show up in the names of symbols and panics
        let marked = self.path(source.file_name().unwrap().to_str().unwrap());
        mark(source, &marked);
        let output = clean(&mut Command::new(DRIVER))
            .arg(toolchain().join("bin/rustc"))
            .arg(marked)
            .args([
                "--crate-name",
                "app",
                "--crate-type",
                "bin",
                "--edition",
                "2024",
            ])
            .args(["--target", "x86_64-unknown-linux-gnu", "-Awarnings"])
            .args(flags)
            .arg("--extern")
            .arg(format!(
                "measure={}",
                self.path("libmeasure.rlib").display()
            ))
            .arg("-o")
            .arg(self.path(name))
            .env(MACHINE_REQUEST_ENV, path)
            .env("CARGO_PKG_NAME", "app")
            .env("CARGO_MANIFEST_DIR", self.path(""))
            .output()
            .unwrap();

        (output, request)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Copies a source file and gives each function with `#[entry]` a stack limit and `no_panic`
pub fn mark(from: &Path, to: &Path) {
    const LIMIT: &str = "#[bloodlust_check_build::v2(schema = 2, effects(), alloc = \"unlimited\", clauses(stack = 7, no_panic))]";

    let text = fs::read_to_string(from).unwrap();
    // several threads can compile the same file, so none of them may see a part of it
    let text = text.replace("#[entry]", LIMIT);
    if fs::read_to_string(to).is_ok_and(|present| present == text) {
        return;
    }
    fs::write(to, text).unwrap();
}

/// Removes everything that the environment of this test could change
pub fn clean(command: &mut Command) -> &mut Command {
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", env::var_os("HOME").unwrap())
        .env("TMPDIR", env::temp_dir())
        .env("LD_LIBRARY_PATH", toolchain().join("lib"))
}

pub fn toolchain() -> PathBuf {
    let home = env::var_os("BLOODLUST_PIN_HOME").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../_scratch/rustup-pin"),
        PathBuf::from,
    );
    let pin = serde_json::from_str::<Value>(PIN).unwrap();
    let text = |field: &str| pin[field].as_str().unwrap().to_owned();
    let path = home
        .join("toolchains")
        .join(format!("{}-{}", text("channel"), text("host")));
    assert!(
        path.is_dir(),
        "no pinned toolchain in {path:?}, set BLOODLUST_PIN_HOME"
    );

    path
}

/// Path of a program or library of these tests
pub fn source(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/machine")
        .join(name)
}

/// Finished executable with the records of its build
pub struct Built {
    pub program: PathBuf,
    pub bytes: Vec<u8>,
    pub records: Vec<UnitRecord>,
}

/// What a program did when it ran
#[derive(Debug)]
pub struct Measured {
    pub depth: u64,
    /// Whether code of another file ran
    pub left_file: bool,
    pub code: BTreeSet<u64>,
}

impl Built {
    /// Returns the stack of each entry by its path below the crate root
    pub fn stacks(&self) -> BTreeMap<String, EntryStack> {
        let artifact = Artifact::open(&self.bytes, &self.records)
            .unwrap_or_else(|error| panic!("{}: {error}", self.program.display()));

        artifact
            .stacks()
            .into_iter()
            .map(|stack| {
                let name = stack.entry.as_str().trim_start_matches("crate::");
                (name.to_owned(), stack)
            })
            .collect()
    }

    /// Returns the answer about panics of each entry by its path below the crate root
    pub fn panics(&self) -> BTreeMap<String, EntryPanic> {
        let artifact = Artifact::open(&self.bytes, &self.records)
            .unwrap_or_else(|error| panic!("{}: {error}", self.program.display()));

        artifact
            .panics()
            .into_iter()
            .map(|panic| {
                let name = panic.entry.as_str().trim_start_matches("crate::");
                (name.to_owned(), panic)
            })
            .collect()
    }

    /// Runs the program and returns what each measured function did
    pub fn measure(&self) -> BTreeMap<String, Measured> {
        let output = clean(&mut Command::new(&self.program)).output().unwrap();
        assert!(output.status.success(), "{:?} {output:?}", self.program);
        let base = object::File::parse(&*self.bytes)
            .unwrap()
            .segments()
            .map(|segment| segment.address())
            .min()
            .unwrap();

        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| {
                let mut words = line.split(' ');
                let mut next = || words.next().unwrap();
                let name = next().to_owned();
                let depth = next().parse().unwrap();
                let left_file = next().parse().unwrap();
                let code = next()
                    .split(',')
                    .map(|address| base + u64::from_str_radix(address, 16).unwrap());
                let measured = Measured {
                    depth,
                    left_file,
                    code: code.collect(),
                };
                (name, measured)
            })
            .collect()
    }

    /// Runs the program and requires that no bound is too small and no executed code was missed,
    /// neither under a bound nor under an answer without a panic
    ///
    /// A bound that only leaves out a read below the stack pointer passes, because the measurement
    /// does not see it. The controls have their exact bounds for that
    ///
    /// Returns each bound with the measured use, without the entries that have no bound
    pub fn compare(&self) -> BTreeMap<String, (u64, u64)> {
        let stacks = self.stacks();
        let measured = self.measure();
        for (name, EntryPanic { answer, code, .. }) in self.panics() {
            let missed = measured[&name].code.difference(&code).collect::<Vec<_>>();
            assert!(
                answer != PanicAnswer::Absent || missed.is_empty(),
                "{name} in {:?}: missed {missed:x?}",
                self.program
            );
        }
        let mut bounded = BTreeMap::new();
        for (name, stack) in &stacks {
            let Measured {
                depth,
                left_file,
                code,
            } = &measured[name];
            let StackBound::Within { bytes, path } = &stack.stack else {
                continue;
            };
            let context = format!("{name} in {:?}", self.program);
            assert!(bytes >= depth, "{context}: bound {bytes}, used {depth}");
            assert!(!left_file, "{context}: left the file");
            let missed = code.difference(&stack.code).collect::<Vec<_>>();
            assert!(missed.is_empty(), "{context}: missed {missed:x?}");
            let sum = path.iter().map(|frame| frame.bytes).sum::<u64>();
            assert_eq!(sum, *bytes, "{context}: {path:?}");
            bounded.insert(name.clone(), (*bytes, *depth));
        }

        bounded
    }
}
