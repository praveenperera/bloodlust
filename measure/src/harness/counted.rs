//! Paired timing and Callgrind instruction counts for storage and work budgets

use std::{fs::File, path::Path, process::Command};

use bloodlust_measure::{
    stats::{self, Spread},
    steps::Charge,
    storage::{Kind, Load},
    worker::{Job, Request},
};
use color_eyre::eyre::{OptionExt, Result, WrapErr, ensure};
use serde::Serialize;

use super::{
    host::{Host, quiet_cpus},
    runtime::{Effort, Layout, Matchup, MatchupResult, Programs, Variant, append, run_matchups},
};

/// The ordinary layout only shows whether a result depends on the address of a loop
const LAYOUTS: &[Layout] = &[Layout::Aligned, Layout::Default];

/// Processes for each count of instructions, which differ a little by the addresses they get
const COUNTS: usize = 3;

/// Every program and storage that is compared with the first one
const CANDIDATES: [(Variant, Kind); 7] = [
    (Variant::Plain, Kind::Fresh),
    (Variant::System, Kind::Fresh),
    (Variant::Plain, Kind::FreshTry),
    (Variant::Plain, Kind::Reused),
    (Variant::Plain, Kind::FixedOrdinary),
    (Variant::Plain, Kind::FixedTry),
    (Variant::Plain, Kind::BumpScope),
];

/// Vectors that every operation uses again, compared with those on the heap
const RETAINED: [Kind; 4] = [
    Kind::RetainedHeap,
    Kind::RetainedHeapTry,
    Kind::RetainedFixed,
    Kind::RetainedFixedTry,
];

/// Instructions of one operation
#[derive(Debug, Serialize)]
pub struct Instructions {
    /// Program and workload
    pub candidate: (Variant, Job),
    /// Spread over the processes
    pub count: Spread,
}

/// Timings and instruction counts of one part
#[derive(Debug, Serialize)]
pub struct CountedResults {
    /// All matchups in the order they ran
    pub matchups: Vec<MatchupResult>,
    /// Empty in a quick run
    pub instructions: Vec<Instructions>,
    /// Hash of each worker program
    pub programs_sha256: String,
}

/// Compares the same scan with a tick per byte, per word or no tick
pub fn steps(host: &Host, effort: Effort, out: &Path) -> Result<CountedResults> {
    let mut matchups = Vec::new();
    for &layout in LAYOUTS {
        matchups.extend(
            [Charge::Plain, Charge::Byte, Charge::Word].map(|charge| Matchup {
                baseline: (Variant::Plain, Job::Steps(Charge::Plain)),
                candidate: (Variant::Plain, Job::Steps(charge)),
                workers: 1,
                layout,
            }),
        );
    }
    run(host, effort, &out.join("steps.jsonl"), matchups)
}

/// Compares lists of unknown length in every kind of storage
pub fn storage(host: &Host, effort: Effort, out: &Path) -> Result<CountedResults> {
    let mut matchups = Vec::new();
    for layout in LAYOUTS {
        for (load, workers) in [
            (Load::Keys, 1),
            (Load::Keys, 4),
            (Load::List, 1),
            (Load::Known, 1),
            (Load::Groups, 1),
        ] {
            matchups.extend(CANDIDATES.map(|(variant, kind)| Matchup {
                baseline: (Variant::Plain, Job::Storage(load, Kind::Fresh)),
                candidate: (variant, Job::Storage(load, kind)),
                workers,
                layout: *layout,
            }));
            matchups.extend(RETAINED.map(|kind| Matchup {
                baseline: (Variant::Plain, Job::Storage(load, Kind::RetainedHeap)),
                candidate: (Variant::Plain, Job::Storage(load, kind)),
                workers,
                layout: *layout,
            }));
        }
    }
    run(host, effort, &out.join("storage.jsonl"), matchups)
}

fn run(
    host: &Host,
    effort: Effort,
    path: &Path,
    mut matchups: Vec<Matchup>,
) -> Result<CountedResults> {
    let programs = Programs::build(host, LAYOUTS)?;
    let mut raw = File::create(path)?;
    // a missing tool fails here instead of after the timed part
    if effort == Effort::Full {
        let version = Command::new("valgrind").arg("--version").output();
        let version = version.wrap_err("counting instructions needs valgrind")?;
        ensure!(version.status.success(), "valgrind does not work");
    }
    if effort == Effort::Quick {
        matchups.retain(|matchup| matchup.workers == 1 && matchup.layout == Layout::Aligned);
    }
    let matchups = run_matchups(&programs, matchups, effort, &mut raw)?;

    let mut instructions = Vec::new();
    if effort == Effort::Full {
        for result in &matchups {
            if result.matchup.workers == 1 && result.matchup.layout == Layout::Aligned {
                let (variant, job) = result.matchup.candidate;
                let counts = (0..COUNTS)
                    .map(|_| count(&programs, variant, job))
                    .collect::<Result<Vec<_>>>()?;
                append(
                    &mut raw,
                    &serde_json::json!({
                        "instructions": counts, "variant": variant, "job": job,
                    }),
                )?;
                instructions.push(Instructions {
                    candidate: (variant, job),
                    count: stats::spread(counts).ok_or_eyre("nothing was counted")?,
                });
            }
        }
    }

    Ok(CountedResults {
        matchups,
        instructions,
        programs_sha256: programs.hashes()?,
    })
}

/// Counts what two more passes add to a process, so that its start and its checks cancel out
fn count(programs: &Programs, variant: Variant, job: Job) -> Result<f64> {
    let instructions = |passes| {
        let request = serde_json::to_string(&Request::Repeat { job, passes })?;
        let cpu = quiet_cpus(1)?[0].to_string();
        let output = Command::new("taskset")
            .args(["--cpu-list", &cpu, "valgrind"])
            .args(["--tool=callgrind", "--callgrind-out-file=/dev/null"])
            .arg(programs.program(Layout::Aligned, variant))
            .arg(request)
            .output()?;
        let report = String::from_utf8(output.stderr)?;
        ensure!(output.status.success(), "{variant:?} {job:?}: {report}");

        let (_, count) = report
            .split_once("Collected : ")
            .ok_or_eyre("valgrind reported no count")?;
        let completed = String::from_utf8(output.stdout)?.trim().parse::<u64>()?;
        let count = count
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .parse::<u64>()?;
        Ok((completed, count))
    };
    let (one, three) = (instructions(1)?, instructions(3)?);
    ensure!(one.0 > 0 && three.0 == 3 * one.0, "a pass was left out");
    ensure!(three.1 > one.1, "extra passes added no instructions");

    Ok((three.1 - one.1) as f64 / (three.0 - one.0) as f64)
}
