//! Runs the real worker programs and checks that a wrong output or setup cannot pass

use std::process::{Command, Output};

use bloodlust_measure::{
    frame::{FRAME_BYTES, FRAMES, reference, sample, verify_frame},
    stats::compare,
    worker::Measured,
};

const PLAIN: &str = env!("CARGO_BIN_EXE_plain");
const EFFECTS: &str = env!("CARGO_BIN_EXE_effects");
const IDLE: &str = env!("CARGO_BIN_EXE_idle");
const ZERO: &str = env!("CARGO_BIN_EXE_zero");
const BUDGET: &str = env!("CARGO_BIN_EXE_budget");
const NESTED: &str = env!("CARGO_BIN_EXE_nested");
const SYSTEM: &str = env!("CARGO_BIN_EXE_system");

/// Asks for a job, which is given as JSON
fn ask(program: &str, job: &str, workers: u32) -> Output {
    let plan = format!(r#"{{"workers":{workers},"warmup":1,"chunks":2,"passes":1}}"#);
    let request = format!(r#"{{"kind":"measure","job":{job},"plan":{plan}}}"#);

    Command::new(program).arg(request).output().unwrap()
}

/// Every worker compares its full output before it answers, so an answer means a verified output
#[track_caller]
fn assert_completes(program: &str, job: &str, workers: u32, operations: u64) {
    let output = ask(program, job, workers);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{program} {job}: {error}");

    let measured = serde_json::from_slice::<Measured>(&output.stdout).unwrap();
    assert_eq!(measured.operations_per_chunk, operations);
    assert_eq!(measured.completed, operations * 2 * u64::from(workers));
    assert_eq!(measured.workers.len(), workers as usize);
    for times in measured.workers {
        assert_eq!((times.cpu_ns.len(), times.wall_ns.len()), (2, 2));
    }
}

#[test]
fn every_variant_draws_the_reference_frames() {
    for program in [PLAIN, EFFECTS, IDLE, ZERO, BUDGET, NESTED] {
        assert_completes(program, r#""frame""#, 1, 512);
        assert_completes(program, r#""frame-inline""#, 1, 512);
    }
    assert_completes(NESTED, r#""frame""#, 4, 512);
}

#[test]
fn every_variant_copies_and_counts_exactly() {
    for program in [PLAIN, IDLE, BUDGET, NESTED] {
        assert_completes(program, r#""copy""#, 1, 4096);
    }
    assert_completes(NESTED, r#""copy""#, 4, 4096);
}

#[test]
fn both_protocols_export_the_reference_bytes_and_outcomes() {
    for job in [r#""export-direct""#, r#""export-scoped""#] {
        assert_completes(PLAIN, job, 1, 256);
    }
}

#[test]
fn every_storage_holds_the_reference_lists() {
    for program in [PLAIN, SYSTEM] {
        for (load, operations) in [
            ("keys", 1024),
            ("list", 256),
            ("known", 256),
            ("groups", 256),
        ] {
            for kind in [
                "fresh",
                "reused",
                "fixed-ordinary",
                "fixed-try",
                "bump-scope",
                "retained-heap",
                "retained-fixed",
                "retained-fixed-try",
            ] {
                let job = format!(r#"{{"storage":["{load}","{kind}"]}}"#);
                assert_completes(program, &job, 1, operations);
            }
        }
    }
}

#[test]
fn word_scans_check_the_prefix_and_exact_step_count() {
    for charge in ["plain", "byte", "word"] {
        let job = format!(r#"{{"steps":"{charge}"}}"#);
        assert_completes(PLAIN, &job, 1, 256);
    }
}

#[test]
fn a_repeated_job_counts_every_pass() {
    let request = r#"{"kind":"repeat","job":{"storage":["list","fixed-try"]},"passes":3}"#;
    let output = Command::new(PLAIN).arg(request).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"768\n");
}

#[test]
fn a_variant_refuses_work_that_it_does_not_have() {
    // a copy under a limit of zero could only be measured by weakening the contract
    let output = ask(ZERO, r#""copy""#, 1);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn one_changed_pixel_fails_the_comparison() {
    for frame in [0, 1, FRAMES - 1] {
        let mut pixels = reference(sample(frame));
        assert_eq!(pixels.len(), FRAME_BYTES);
        verify_frame(frame, &pixels).unwrap();

        for pixel in [0, 2048, 4095] {
            pixels[pixel * 4 + 1] ^= 1;
            let error = verify_frame(frame, &pixels).unwrap_err().to_string();
            assert_eq!(
                error,
                format!("frame {frame} differs from its reference at pixel {pixel}")
            );
            pixels[pixel * 4 + 1] ^= 1;
        }
        assert!(verify_frame(frame, &pixels[4..]).is_err());
        // the neighbor differs, so an output of the wrong frame cannot pass either
        assert!(verify_frame(frame ^ 1, &pixels).is_err());
    }
}

#[test]
fn the_frame_input_is_frozen() {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for frame in (0..FRAMES).step_by(64) {
        for byte in reference(sample(frame)) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    assert_eq!(hash, 18_383_286_985_177_524_531);
}

#[test]
fn a_comparison_uses_ratios_within_each_pair() {
    // the host is three times slower during the last pair, and the overhead stays 10%
    let result = compare(&[(100.0, 110.0), (200.0, 220.0), (300.0, 330.0)]).unwrap();
    assert_eq!(result.pairs, 3);
    assert_eq!(result.baseline.median, 200.0);
    assert_eq!((result.candidate.min, result.candidate.max), (110.0, 330.0));
    for percent in [
        result.overhead_percent.low,
        result.overhead_percent.median,
        result.overhead_percent.high,
    ] {
        assert!((percent - 10.0).abs() < 1e-9, "{percent}");
    }
    assert_eq!(result.difference.median, 20.0);

    // one outlier among ten pairs widens the range of the candidate, not the interval
    let mut pairs = vec![(100.0, 101.0); 9];
    pairs.push((100.0, 200.0));
    let result = compare(&pairs).unwrap();
    assert_eq!(result.candidate.max, 200.0);
    assert!((result.overhead_percent.high - 1.0).abs() < 1e-9);

    assert_eq!(compare(&[]), None);
}
