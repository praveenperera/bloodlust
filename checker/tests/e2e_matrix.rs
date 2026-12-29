//! Runs the real command and driver against every consumer in `fixtures/`, in dev and release
//!
//! One test owns the whole matrix, because only then can it notice a control that did not run.
//! [`EXPECTED`] states how many controls each area must have per profile
//!
//! It needs the pinned toolchain in `BLOODLUST_PIN_HOME`, or in `_scratch/rustup-pin`, and a
//! stable toolchain in the default rustup home. A missing one is a failure, never a skip

// without the driver there is nothing to run, and the pinned gate always enables it
#![cfg(feature = "rustc-driver")]

use std::{
    collections::{BTreeMap, BTreeSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Mutex,
    thread,
};

use crate::{
    controls::{Area, CASES},
    harness::Profile,
};

#[path = "e2e_matrix/controls.rs"]
mod controls;
#[path = "e2e_matrix/duties.rs"]
mod duties;
#[path = "e2e_matrix/executable.rs"]
mod executable;
#[path = "e2e_matrix/harness.rs"]
mod harness;
#[path = "e2e_matrix/integration.rs"]
mod integration;

/// Number of controls per area and profile, counted by hand from the acceptance plan
const EXPECTED: [(Area, usize); 20] = [
    (Area::Downstream, 28),
    (Area::Positive, 13),
    (Area::ServiceFamily, 8),
    (Area::CallForm, 17),
    (Area::Destructor, 2),
    (Area::Recursion, 1),
    (Area::Composition, 2),
    (Area::Deception, 5),
    (Area::Incomplete, 11),
    (Area::Allocator, 17),
    (Area::Scratch, 7),
    (Area::Integration, 30),
    (Area::Features, 23),
    (Area::Rust101, 33),
    (Area::Maps, 63),
    (Area::Variation, 334),
    (Area::Waiting, 93),
    (Area::Duties, 412),
    (Area::Generic, 27),
    (Area::Stack, 52),
];

/// Cargo builds that run at the same time
const WORKERS: usize = 4;

/// Identity of a control that ran and held
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Control {
    profile: Profile,
    area: Area,
    name: String,
}

/// Part of the matrix that shares one check or one temporary copy
struct Job {
    name: String,
    run: Box<dyn FnOnce() -> Vec<Control> + Send>,
}

#[test]
fn every_control_runs_and_holds() {
    let mut jobs = Vec::new();
    for profile in [Profile::Dev, Profile::Release] {
        for case in CASES {
            jobs.push(Job {
                name: format!("{} {profile:?}", case.name()),
                run: Box::new(move || case.run(profile)),
            });
        }
        for (name, run) in integration::JOBS.into_iter().chain(executable::JOBS) {
            jobs.push(Job {
                name: format!("{name} {profile:?}"),
                run: Box::new(move || run(profile)),
            });
        }
    }

    let (controls, failed) = run_all(jobs);
    let mut unique = BTreeSet::new();
    for control in &controls {
        assert!(unique.insert(control), "{control:?} ran twice");
    }

    let mut counts = BTreeMap::<_, usize>::new();
    for control in &unique {
        *counts.entry((control.profile, control.area)).or_default() += 1;
    }
    println!("{:<8} {:<14} expected  ran", "profile", "area");
    let mut is_complete = true;
    for profile in [Profile::Dev, Profile::Release] {
        for (area, expected) in EXPECTED {
            let ran = counts.remove(&(profile, area)).unwrap_or(0);
            is_complete &= ran == expected;
            println!(
                "{:<8} {:<14} {expected:>8} {ran:>4}",
                format!("{profile:?}"),
                format!("{area:?}")
            );
        }
    }
    let expected = 2 * EXPECTED.iter().map(|(_, count)| count).sum::<usize>();
    println!("total: expected {expected}, ran {}", unique.len());

    assert!(failed.is_empty(), "failed: {failed:#?}");
    assert!(
        counts.is_empty(),
        "areas without an expectation: {counts:?}"
    );
    assert!(is_complete, "the matrix is incomplete");
}

/// Runs every job even after a failure, and returns the controls that held and the failed jobs
fn run_all(jobs: Vec<Job>) -> (Vec<Control>, Vec<String>) {
    let jobs = Mutex::new(jobs.into_iter());
    let results = Mutex::new((Vec::new(), Vec::new()));
    thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                loop {
                    let Some(Job { name, run }) = jobs.lock().unwrap().next() else {
                        return;
                    };
                    let result = catch_unwind(AssertUnwindSafe(run));
                    let (controls, failed) = &mut *results.lock().unwrap();
                    match result {
                        Ok(ran) => controls.extend(ran),
                        // the panic hook already printed the reason
                        Err(_) => failed.push(name),
                    }
                }
            });
        }
    });

    results.into_inner().unwrap()
}

#[path = "e2e_matrix/quantities.rs"]
mod quantities;

#[test]
fn facts_of_one_target_need_no_contract_or_review() {
    use bloodlust_checker::{
        facts::{FactsReport, GapReason},
        report::CheckReport,
    };
    use std::fs;
    let consumer = harness::Consumer::new("facts");
    consumer.write(
        "clock-control/src/lib.rs",
        r#"
        fn leaf(x: &[u8]) -> Vec<u8> { x.to_vec() }
        fn middle() { leaf(b"bytes"); }
        pub fn top() { std::time::Instant::now(); middle(); }
        pub async fn future() {}
    "#,
    );
    let json = consumer.path("facts.json");
    let run = |args: &[&str]| {
        consumer
            .command()
            .current_dir(consumer.fixtures())
            .env("BLOODLUST_CACHE_DIR", consumer.path("cache"))
            .args(["facts", "--package", "clock-control", "--lib"])
            .args(args)
            .arg("--json")
            .arg(&json)
            .output()
            .unwrap()
    };
    let mut previous = None;
    for _ in 0..2 {
        let out = run(&["--function", "crate::top"]);
        assert!(out.status.success(), "{out:?}");
        let report: FactsReport = serde_json::from_slice(&fs::read(&json).unwrap()).unwrap();
        assert_eq!(report.build().package.as_str(), "clock-control");
        assert_eq!(report.bodies().len(), 3);
        assert_eq!(report.gaps()[0].reason, GapReason::Async);
        assert_ne!(previous.as_ref(), Some(report.run_id()));
        previous = Some(report.run_id().clone());
        let text = String::from_utf8(out.stdout).unwrap();
        let top = text.split_once("crate::top").unwrap().1;
        assert!(
            top.contains("services: clock   allocations: at most 1   copies: at most 1"),
            "{text}"
        );
        assert!(
            top.find("clock from").unwrap()
                < top.find("allocation, copy from crate::middle").unwrap()
        );
        assert!(text.contains("3 functions, 1 gap\n"), "{text}");
    }
    for args in [["--bin", "extra"], ["-p", "extra"], ["--expect", "unused"]] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(2));
        assert!(matches!(
            serde_json::from_slice::<CheckReport>(&fs::read(&json).unwrap()).unwrap(),
            CheckReport::ToolFailure { .. }
        ));
    }
}

#[path = "e2e_matrix/function_facts.rs"]
mod function_facts;
