//! Exports to a real directory through the public functions only

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use bl::linear::{Abort, Outcome};
use exporter::{ExportError, Receipt, export_records};

const RECORDS: [&[u8]; 3] = [b"one", b"two", b"three"];

/// Empty directory of one test
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        // both profiles can run at the same time
        let profile = if cfg!(debug_assertions) {
            "dev"
        } else {
            "release"
        };
        let path =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("exporter-{profile}-{name}"));
        if path.exists() {
            fs::remove_dir_all(&path).unwrap();
        }
        fs::create_dir_all(&path).unwrap();

        Self(path)
    }

    fn destination(&self) -> PathBuf {
        self.0.join("records.txt")
    }

    fn names(&self) -> Vec<String> {
        fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

#[test]
fn three_records_reach_the_destination() {
    let directory = Directory::new("success");
    let outcome = export_records(&directory.destination(), &RECORDS, None).unwrap();
    assert!(
        matches!(outcome, Outcome::Finished(Ok(Receipt { records: 3 }))),
        "{outcome:?}"
    );
    assert_eq!(
        fs::read(directory.destination()).unwrap(),
        b"one\ntwo\nthree\n"
    );
    assert_eq!(directory.names(), ["records.txt"]);
}

#[test]
fn cancelling_after_one_record_leaves_no_file() {
    let directory = Directory::new("cancelled");
    let outcome = export_records(&directory.destination(), &RECORDS, Some(1)).unwrap();
    assert!(
        matches!(
            outcome,
            Outcome::Aborted {
                cause: Abort::Cancelled,
                cleanup: Ok(())
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(directory.names(), Vec::<String>::new());
}

#[test]
fn a_failed_finish_removes_the_partial_file() {
    let directory = Directory::new("finish");
    // a file cannot replace a directory
    fs::create_dir(directory.destination()).unwrap();
    let outcome = export_records(&directory.destination(), &RECORDS, None).unwrap();
    assert!(
        matches!(outcome, Outcome::Finished(Err(ExportError::Finish(_)))),
        "{outcome:?}"
    );
    assert_eq!(directory.names(), ["records.txt"]);
}

#[test]
fn an_export_that_never_opened_has_no_outcome() {
    let directory = Directory::new("unopened");
    let partial = directory.0.join("records.txt.partial");
    fs::write(&partial, "from another export").unwrap();
    export_records(&directory.destination(), &RECORDS, None).unwrap_err();
    assert_eq!(fs::read(&partial).unwrap(), b"from another export");
}

#[test]
fn the_program_exports_its_arguments() {
    let directory = Directory::new("program");
    let output = Command::new(env!("CARGO_BIN_EXE_exporter"))
        .arg(directory.destination())
        .args(["a", "b"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"exported 2 records\n");
    assert_eq!(fs::read(directory.destination()).unwrap(), b"a\nb\n");
}
