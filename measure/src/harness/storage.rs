//! Lists of unknown length in every kind of storage

use std::{fs::File, path::Path, process::Command};

use bloodlust_measure::{
    stats::{self, Spread},
    storage::{Kind, Load, OPERATIONS, REQUESTS},
    worker::{Job, Plan, Request},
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
pub const CANDIDATES: [(Variant, Kind); 6] = [
    (Variant::Plain, Kind::Fresh),
    (Variant::System, Kind::Fresh),
    (Variant::Plain, Kind::Reused),
    (Variant::Plain, Kind::FixedOrdinary),
    (Variant::Plain, Kind::FixedTry),
    (Variant::Plain, Kind::BumpScope),
];

/// Instructions of one operation
#[derive(Debug, Serialize)]
pub struct Instructions {
    /// Program and workload
    pub candidate: (Variant, Job),
    /// Spread over the processes
    pub count: Spread,
}

/// Outcome of the storage part
#[derive(Debug, Serialize)]
pub struct StorageResults {
    /// All matchups in the order they ran
    pub matchups: Vec<MatchupResult>,
    /// Empty in a quick run
    pub instructions: Vec<Instructions>,
    /// Hash of each worker program
    pub programs_sha256: String,
}

/// Measures every matchup, then counts instructions, and keeps each process in `storage.jsonl`
pub fn run(host: &Host, effort: Effort, out: &Path) -> Result<StorageResults> {
    let programs = Programs::build(host, LAYOUTS)?;
    let mut raw = File::create(out.join("storage.jsonl"))?;
    // a missing tool fails here instead of after the timed part
    if effort == Effort::Full {
        let version = Command::new("valgrind").arg("--version").output();
        let version = version.wrap_err("counting instructions needs valgrind")?;
        ensure!(version.status.success(), "valgrind does not work");
    }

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
        }
    }
    if effort == Effort::Quick {
        matchups.retain(|matchup| matchup.workers == 1 && matchup.layout == Layout::Aligned);
    }
    let matchups = run_matchups(&programs, matchups, effort, &mut raw)?;

    let mut instructions = Vec::new();
    if effort == Effort::Full {
        for load in [Load::Keys, Load::List, Load::Known, Load::Groups] {
            for (variant, kind) in CANDIDATES {
                let job = Job::Storage(load, kind);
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

    Ok(StorageResults {
        matchups,
        instructions,
        programs_sha256: programs.hashes()?,
    })
}

/// Counts what two more passes add to a process, so that its start and its checks cancel out
fn count(programs: &Programs, variant: Variant, job: Job) -> Result<f64> {
    let instructions = |passes| {
        let plan = Plan {
            workers: 1,
            warmup: 0,
            chunks: 1,
            passes,
        };
        let request = serde_json::to_string(&Request::Measure { job, plan })?;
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
        Ok(count
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .parse::<u64>()?)
    };
    let operations = match job {
        Job::Storage(Load::Keys, _) => REQUESTS,
        _ => OPERATIONS,
    };
    let (one, three) = (instructions(1)?, instructions(3)?);

    Ok(three.saturating_sub(one) as f64 / (2 * operations) as f64)
}
