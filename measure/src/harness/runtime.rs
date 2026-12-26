//! Balanced pairs of worker processes

use std::{
    env,
    ffi::OsStr,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

use bloodlust_measure::{
    stats::{self, Comparison, Spread},
    storage::Load,
    worker::{ChunkTimes, Job, Measured, Plan, Request},
};
use color_eyre::eyre::{OptionExt, Result, WrapErr, ensure};
use serde::Serialize;

use super::host::{Host, load, quiet_cpus, text};

/// Amount of work in one run of the study
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    /// One short pair that only shows that everything works
    Quick,
    /// Ten pairs of full length
    Full,
}

impl Effort {
    const fn pairs(self) -> usize {
        match self {
            Self::Quick => 1,
            Self::Full => 10,
        }
    }

    /// A quick run keeps every program, workload and layout, but not every combination of them
    fn covers(self, matchup: &Matchup) -> bool {
        let (variant, job) = matchup.candidate;

        self == Self::Full
            || variant == Variant::Nested
            || (matchup.workers == 1 && job != Job::FrameInline)
    }

    const fn starts(self) -> usize {
        match self {
            Self::Quick => 2,
            Self::Full => 40,
        }
    }

    const fn plan(self, job: Job, workers: u32) -> Plan {
        // a chunk takes about a millisecond, so some chunks find the rest of their core idle
        let (chunks, passes) = match job {
            Job::Frame | Job::FrameInline => (192, 1),
            Job::Copy => (192, 8),
            Job::ExportDirect | Job::ExportScoped => (192, 128),
            Job::Empty => (96, 64),
            Job::Storage(Load::Keys, _) | Job::Steps(_) => (192, 1),
            Job::Storage(Load::List | Load::Groups, _) => (192, 4),
            Job::Storage(Load::Known, _) => (192, 16),
        };

        match self {
            Self::Quick => Plan {
                workers,
                warmup: 0,
                chunks: 8,
                passes: 1,
            },
            Self::Full => Plan {
                workers,
                warmup: chunks / 8,
                chunks,
                passes,
            },
        }
    }
}

/// Worker program, one for each allocator and set of contracts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Variant {
    /// No wrapper and no contracts
    Plain,
    /// Only a declaration of services
    Effects,
    /// Wrapper without any measured call
    Idle,
    /// Limit of zero
    Zero,
    /// Positive limits
    Budget,
    /// Two guards around each other
    Nested,
    /// No wrapper and no contracts, on the allocator of the operating system
    System,
}

impl Variant {
    const ALL: [Self; 7] = [
        Self::Plain,
        Self::Effects,
        Self::Idle,
        Self::Zero,
        Self::Budget,
        Self::Nested,
        Self::System,
    ];

    /// Returns the name of its program
    pub const fn name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Effects => "effects",
            Self::Idle => "idle",
            Self::Zero => "zero",
            Self::Budget => "budget",
            Self::Nested => "nested",
            Self::System => "system",
        }
    }
}

/// Question that ten pairs answer
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Matchup {
    /// Program and workload of the baseline
    pub baseline: (Variant, Job),
    /// Program and workload of the candidate
    pub candidate: (Variant, Job),
    /// Threads in each process
    pub workers: u32,
    /// Placement of the functions in both programs
    pub layout: Layout,
}

/// Placement of functions in the worker programs
///
/// The speed of a small loop depends on its offset in a cache line. A guard in front of the loop
/// moves it, so a comparison can measure the new offset instead of the guard
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    /// Every function compiled by this study starts at a multiple of 64 bytes, but a loop inside of
    /// it can start anywhere
    Aligned,
    /// Every basic block starts at a multiple of 64 bytes, so a loop has the same offset in both
    /// programs
    AlignedLoops,
    /// Whatever the ordinary release profile gives
    Default,
}

impl Layout {
    pub const ALL: [Self; 3] = [Self::Aligned, Self::AlignedLoops, Self::Default];

    const fn flags(self) -> &'static str {
        match self {
            // the value is a power of two
            Self::Aligned => "-Cllvm-args=-align-all-functions=6",
            Self::AlignedLoops => "-Cllvm-args=-align-all-blocks=6",
            Self::Default => "",
        }
    }

    const fn directory(self) -> &'static str {
        match self {
            Self::Aligned => "aligned",
            Self::AlignedLoops => "aligned-loops",
            Self::Default => "default",
        }
    }
}

/// Returns every comparison, with the baseline against itself first in each group
fn matchups() -> Vec<Matchup> {
    use Job::{Copy, Empty, ExportDirect, ExportScoped, Frame, FrameInline};
    use Variant::{Budget, Effects, Idle, Nested, Plain, Zero};

    let against_plain = |job: Job, workers: u32, variants: &[Variant]| {
        variants
            .iter()
            .map(|variant| Matchup {
                baseline: (Plain, job),
                candidate: (*variant, job),
                workers,
                layout: Layout::Aligned,
            })
            .collect::<Vec<_>>()
    };
    let mut all = Vec::new();
    for workers in [1, 4] {
        all.extend(against_plain(
            Frame,
            workers,
            &[Plain, Effects, Idle, Zero, Budget, Nested],
        ));
        all.extend(against_plain(Copy, workers, &[Plain, Idle, Budget, Nested]));
        all.extend([ExportDirect, ExportScoped].map(|job| Matchup {
            baseline: (Plain, ExportDirect),
            candidate: (Plain, job),
            workers,
            layout: Layout::Aligned,
        }));
    }
    all.extend(against_plain(Empty, 1, &[Plain, Zero, Nested]));
    for layout in Layout::ALL {
        let inlined = against_plain(
            FrameInline,
            1,
            &[Plain, Effects, Idle, Zero, Budget, Nested],
        );
        all.extend(
            inlined
                .into_iter()
                .map(|matchup| Matchup { layout, ..matchup }),
        );
    }

    all
}

/// One process, kept with everything needed to judge it later
#[derive(Debug, Serialize)]
struct Sample {
    matchup: Matchup,
    pair: usize,
    position: usize,
    side: &'static str,
    cpus: Vec<usize>,
    load: Vec<f64>,
    plan: Plan,
    measured: Measured,
}

/// Values of one process that enter the statistics
struct Values {
    cpu_ns: f64,
    typical_cpu_ns: f64,
    wall_ns: f64,
    per_second: f64,
}

impl Values {
    /// Reduces a process to one value for each metric, since its chunks are not independent
    fn of(measured: &Measured) -> Result<Self> {
        let operations = measured.operations_per_chunk as f64;
        let spreads = |times: fn(&ChunkTimes) -> &Vec<u64>| {
            measured
                .workers
                .iter()
                .map(|worker| {
                    stats::spread(times(worker).iter().map(|time| *time as f64).collect())
                        .ok_or_eyre("a worker has no chunks")
                })
                .collect::<Result<Vec<_>>>()
        };
        let mean = |spreads: &[Spread], metric: fn(&Spread) -> f64| {
            spreads.iter().map(metric).sum::<f64>() / spreads.len() as f64 / operations
        };
        let cpu = spreads(|times| &times.cpu_ns)?;
        let wall = spreads(|times| &times.wall_ns)?;

        Ok(Self {
            // another program on the same core can only add time, so the fastest chunk is closest
            // to the cost of the code itself
            cpu_ns: mean(&cpu, |spread| spread.min),
            typical_cpu_ns: mean(&cpu, |spread| spread.median),
            wall_ns: mean(&wall, |spread| spread.min),
            per_second: measured.completed as f64 / (measured.elapsed_ns as f64 / 1e9),
        })
    }
}

/// Outcome of one matchup
#[derive(Debug, Serialize)]
pub struct MatchupResult {
    /// What was compared
    pub matchup: Matchup,
    /// CPU nanoseconds for each operation in the fastest chunk, the main metric on a shared host
    pub cpu_ns: Comparison,
    /// CPU nanoseconds for each operation in the median chunk
    pub typical_cpu_ns: Comparison,
    /// Elapsed nanoseconds for each operation in the fastest chunk
    pub wall_ns: Comparison,
    /// Operations of all threads for each second between the first start and the last end
    pub per_second: Comparison,
}

/// Outcome of the runtime part
#[derive(Debug, Serialize)]
pub struct RuntimeResults {
    /// All matchups in the order they ran
    pub matchups: Vec<MatchupResult>,
    /// Milliseconds from start to exit without work, plain against itself
    pub startup_control_ms: Comparison,
    /// Milliseconds from start to exit without work, plain against a prepared thread
    pub startup_ms: Comparison,
    /// Nanoseconds of the first preparation on a fresh thread
    pub prepare_ns: Spread,
    /// Hash of each worker program
    pub programs_sha256: String,
}

/// Measures every matchup and appends each process to `runtime.jsonl` as soon as it ends
pub fn run(host: &Host, effort: Effort, out: &Path) -> Result<RuntimeResults> {
    let programs = Programs::build(host, &Layout::ALL)?;
    let mut raw = File::create(out.join("runtime.jsonl"))?;

    let matchups = matchups()
        .into_iter()
        .filter(|matchup| effort.covers(matchup));
    let results = run_matchups(&programs, matchups, effort, &mut raw)?;
    let startup_control_ms = compare_startup(&programs, Variant::Plain, effort, &mut raw)?;
    let startup_ms = compare_startup(&programs, Variant::Zero, effort, &mut raw)?;
    let prepare_ns = measure_preparation(&programs, effort, &mut raw)?;

    Ok(RuntimeResults {
        matchups: results,
        startup_control_ms,
        startup_ms,
        prepare_ns,
        programs_sha256: programs.hashes()?,
    })
}

/// Runs one matchup after another and shows each result as soon as it is known
pub fn run_matchups(
    programs: &Programs,
    matchups: impl IntoIterator<Item = Matchup>,
    effort: Effort,
    raw: &mut File,
) -> Result<Vec<MatchupResult>> {
    matchups
        .into_iter()
        .map(|matchup| {
            let result = run_matchup(programs, matchup, effort, raw)
                .wrap_err_with(|| format!("{matchup:?} failed"))?;
            eprintln!(
                "{:?} {:?} with {} workers, {:?}: {:+.2}% [{:+.2}, {:+.2}]",
                matchup.candidate.0,
                matchup.candidate.1,
                matchup.workers,
                matchup.layout,
                result.cpu_ns.overhead_percent.median,
                result.cpu_ns.overhead_percent.low,
                result.cpu_ns.overhead_percent.high,
            );
            Ok(result)
        })
        .collect()
}

/// Runs AB, BA, AB, BA and so on, so that drift hits both sides equally often
fn in_pairs<T>(
    pairs: usize,
    mut run: impl FnMut(usize, usize, Side) -> Result<T>,
) -> Result<Vec<(T, T)>> {
    (0..pairs)
        .map(|pair| {
            if pair.is_multiple_of(2) {
                let baseline = run(pair, 0, Side::Baseline)?;
                Ok((baseline, run(pair, 1, Side::Candidate)?))
            } else {
                let candidate = run(pair, 0, Side::Candidate)?;
                Ok((run(pair, 1, Side::Baseline)?, candidate))
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
enum Side {
    Baseline,
    Candidate,
}

impl Side {
    const fn name(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Candidate => "candidate",
        }
    }
}

/// Runs all pairs of one matchup and appends each process to `raw`
fn run_matchup(
    programs: &Programs,
    matchup: Matchup,
    effort: Effort,
    raw: &mut File,
) -> Result<MatchupResult> {
    let mut cpus = Vec::new();
    let pairs = in_pairs(effort.pairs(), |pair, position, side| {
        // both runs of a pair use the same cores, chosen before either of them starts
        if position == 0 {
            cpus = quiet_cpus(matchup.workers as usize)?;
        }
        let (variant, job) = match side {
            Side::Baseline => matchup.baseline,
            Side::Candidate => matchup.candidate,
        };
        let plan = effort.plan(job, matchup.workers);
        let answer = programs.ask(
            matchup.layout,
            variant,
            &cpus,
            &Request::Measure { job, plan },
        )?;
        let measured = serde_json::from_str::<Measured>(&answer)?;
        let values = Values::of(&measured)?;
        append(
            raw,
            &Sample {
                matchup,
                pair,
                position,
                side: side.name(),
                cpus: cpus.clone(),
                load: load()?,
                plan,
                measured,
            },
        )?;

        Ok(values)
    })?;
    let compare = |metric: fn(&Values) -> f64| {
        let pairs = pairs
            .iter()
            .map(|(baseline, candidate)| (metric(baseline), metric(candidate)))
            .collect::<Vec<_>>();
        stats::compare(&pairs).ok_or_eyre("no pairs ran")
    };

    Ok(MatchupResult {
        matchup,
        cpu_ns: compare(|values| values.cpu_ns)?,
        typical_cpu_ns: compare(|values| values.typical_cpu_ns)?,
        wall_ns: compare(|values| values.wall_ns)?,
        per_second: compare(|values| values.per_second)?,
    })
}

/// Compares whole processes that exit without work, where one value is the median of many starts
fn compare_startup(
    programs: &Programs,
    candidate: Variant,
    effort: Effort,
    raw: &mut File,
) -> Result<Comparison> {
    let mut cpus = Vec::new();
    let pairs = in_pairs(effort.pairs(), |pair, position, side| {
        if position == 0 {
            cpus = quiet_cpus(1)?;
        }
        let variant = match side {
            Side::Baseline => Variant::Plain,
            Side::Candidate => candidate,
        };
        let starts = (0..effort.starts())
            .map(|_| {
                let mut command =
                    programs.command(Layout::Aligned, variant, &cpus, &Request::Startup)?;
                let start = Instant::now();
                let status = command.stdout(Stdio::null()).status()?;
                let elapsed = start.elapsed();
                ensure!(status.success(), "{variant:?} failed to start");
                Ok(elapsed.as_secs_f64() * 1e3)
            })
            .collect::<Result<Vec<_>>>()?;
        append(
            raw,
            &serde_json::json!({
                "startup": variant, "pair": pair, "position": position, "side": side.name(),
                "cpus": cpus, "load": load()?, "milliseconds": starts,
            }),
        )?;

        stats::median(starts).ok_or_eyre("no process started")
    })?;

    stats::compare(&pairs).ok_or_eyre("no pairs ran")
}

/// Times the first preparation of fresh threads, one median for each process
fn measure_preparation(programs: &Programs, effort: Effort, raw: &mut File) -> Result<Spread> {
    let medians = (0..effort.pairs())
        .map(|process| {
            let request = Request::Prepare { threads: 200 };
            let answer = programs.ask(Layout::Aligned, Variant::Zero, &quiet_cpus(1)?, &request)?;
            let times = serde_json::from_str::<Vec<u64>>(&answer)?;
            append(
                raw,
                &serde_json::json!({"prepare_ns": times, "process": process}),
            )?;
            stats::median(times.into_iter().map(|time| time as f64).collect())
                .ok_or_eyre("no thread was prepared")
        })
        .collect::<Result<Vec<_>>>()?;

    stats::spread(medians).ok_or_eyre("no process ran")
}

/// Worker programs of this revision
pub struct Programs {
    /// Parent of one directory for each layout
    directory: PathBuf,
    layouts: &'static [Layout],
}

impl Programs {
    /// Builds all workers in some layouts with the release profile
    pub fn build(host: &Host, layouts: &'static [Layout]) -> Result<Self> {
        let programs = Self {
            directory: host.repository.join("measure/target/workers"),
            layouts,
        };
        for layout in layouts {
            let directory = programs.directory.join(layout.directory());
            let status = Command::new(host.stable.program("cargo"))
                .args([
                    "build",
                    "--release",
                    "--locked",
                    "--bins",
                    "--manifest-path",
                ])
                .arg(host.repository.join("measure/Cargo.toml"))
                .env("RUSTC", host.stable.program("rustc"))
                .env("RUSTFLAGS", layout.flags())
                .env("CARGO_TARGET_DIR", &directory)
                .env("CARGO_BUILD_BUILD_DIR", &directory)
                .status()?;
            ensure!(status.success(), "the workers did not build");
        }

        Ok(programs)
    }

    /// Returns the path of one program
    pub fn program(&self, layout: Layout, variant: Variant) -> PathBuf {
        self.directory
            .join(layout.directory())
            .join("release")
            .join(variant.name())
    }

    fn command(
        &self,
        layout: Layout,
        variant: Variant,
        cpus: &[usize],
        request: &Request,
    ) -> Result<Command> {
        let cpus = cpus.iter().map(usize::to_string).collect::<Vec<_>>();
        let mut command = Command::new("taskset");
        command
            .arg("--cpu-list")
            .arg(cpus.join(","))
            .arg(self.program(layout, variant))
            .arg(serde_json::to_string(request)?)
            // cargo sets library paths that a normal start does not have
            .env_clear()
            .env(
                "PATH",
                env::var_os("PATH")
                    .as_deref()
                    .unwrap_or(OsStr::new("/usr/bin")),
            );

        Ok(command)
    }

    fn ask(
        &self,
        layout: Layout,
        variant: Variant,
        cpus: &[usize],
        request: &Request,
    ) -> Result<String> {
        text(&mut self.command(layout, variant, cpus, request)?)
    }

    /// Returns the hash of each program
    pub fn hashes(&self) -> Result<String> {
        let programs = self
            .layouts
            .iter()
            .flat_map(|layout| Variant::ALL.map(|variant| self.program(*layout, variant)));

        text(Command::new("sha256sum").args(programs))
    }
}

/// Appends one line of JSON, so that an interrupted study keeps its finished processes
pub fn append(file: &mut File, sample: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(sample)?;
    line.push(b'\n');
    file.write_all(&line)?;

    Ok(())
}
