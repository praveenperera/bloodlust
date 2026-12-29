//! Build and check costs in fresh, private directories

use std::{
    collections::BTreeSet,
    env,
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{self, Command},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use bloodlust_measure::stats::{self, Comparison, Spread};
use color_eyre::eyre::{OptionExt, Result, WrapErr, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    host::{Host, Pinned, Toolchain, load, text},
    runtime::append,
};

const PAIRS: usize = 5;

/// Edits behind one sample, because a single one takes little more than the resolution of GNU time
const EDITS: u8 = 4;

/// Parallel jobs of every Cargo run, small enough to leave room for the other work on the host
const JOBS: &str = "4";

const CONSUMER: &str = "frame-renderer";

/// Packages that depend on the edited helper, and must be rebuilt after every edit
const EDITED: [&str; 3] = ["palette", "scene", CONSUMER];

const TRIPLE: &str = "x86_64-unknown-linux-gnu";

/// Cargo subcommand and profile
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Task {
    /// `cargo check`
    DevCheck,
    /// `cargo build`
    DevBuild,
    /// `cargo build --release`
    ReleaseBuild,
}

impl Task {
    const ALL: [Self; 3] = [Self::DevCheck, Self::DevBuild, Self::ReleaseBuild];

    /// Returns the command as a user would type it
    pub const fn label(self) -> &'static str {
        match self {
            Self::DevCheck => "cargo check",
            Self::DevBuild => "cargo build",
            Self::ReleaseBuild => "cargo build --release",
        }
    }

    const fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::DevCheck => &["check"],
            Self::DevBuild => &["build"],
            Self::ReleaseBuild => &["build", "--release"],
        }
    }

    /// Returns the directory of the executable, for tasks that link one
    const fn directory(self) -> Option<&'static str> {
        match self {
            Self::DevCheck => None,
            Self::DevBuild => Some("debug"),
            Self::ReleaseBuild => Some("release"),
        }
    }
}

/// Resources of one process tree
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Cost {
    /// Elapsed seconds
    pub wall_s: f64,
    /// User and system seconds of every process that was waited for
    pub cpu_s: f64,
    /// Resident memory of the largest single process, not of the whole tree
    pub peak_rss_mib: f64,
}

impl Cost {
    /// Averages the times of several runs, and keeps their largest process
    fn average(costs: &[Self]) -> Self {
        let mean =
            |metric: fn(&Self) -> f64| costs.iter().map(metric).sum::<f64>() / costs.len() as f64;

        Self {
            wall_s: mean(|cost| cost.wall_s),
            cpu_s: mean(|cost| cost.cpu_s),
            peak_rss_mib: costs
                .iter()
                .map(|cost| cost.peak_rss_mib)
                .fold(0.0, f64::max),
        }
    }
}

/// Costs of one kind of build over paired runs
#[derive(Debug, Serialize)]
pub struct CostComparison {
    /// What the pairs answer
    pub name: String,
    /// CPU seconds
    pub cpu_s: Comparison,
    /// Elapsed seconds
    pub wall_s: Comparison,
    /// Largest process in MiB
    pub peak_rss_mib: Comparison,
}

/// Costs of one kind of build without a counterpart
#[derive(Debug, Serialize)]
pub struct CostSpread {
    /// What was built
    pub name: String,
    /// CPU seconds
    pub cpu_s: Spread,
    /// Elapsed seconds
    pub wall_s: Spread,
    /// Largest process in MiB
    pub peak_rss_mib: Spread,
}

/// Size of a directory or file
#[derive(Debug, Serialize)]
pub struct Size {
    /// What was measured
    pub name: String,
    /// Bytes on disk for directories, file length for programs
    pub bytes: u64,
}

/// What the checker found in one profile
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Graph {
    /// Cargo profile of the check
    pub profile: String,
    /// Functions in the graph
    pub nodes: u64,
    /// Calls and drops in the graph
    pub edges: u64,
    /// Contracts that were judged without any unknown
    pub known_roots: usize,
    /// Contracts with at least one unknown
    pub unknown_roots: usize,
}

/// Outcome of the build part
#[derive(Debug, Serialize)]
pub struct BuildResults {
    /// Paired costs in the order they ran
    pub comparisons: Vec<CostComparison>,
    /// Costs of the checker itself
    pub checker: Vec<CostSpread>,
    /// Sizes of build directories
    pub disk: Vec<Size>,
    /// Sizes of programs
    pub programs: Vec<Size>,
    /// One entry for each checked profile
    pub graphs: Vec<Graph>,
}

/// Private directory for all sources and build output of one study
struct Workspace(PathBuf);

impl Workspace {
    fn create() -> Result<Self> {
        let path = env::temp_dir().join(format!("bloodlust-measure-{}", process::id()));
        fs::create_dir(&path)?;

        Ok(Self(path))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("warning: cannot remove {:?}: {error}", self.0);
        }
    }
}

/// Copy of the consumer workspace that the study may edit
struct Consumer {
    name: &'static str,
    root: PathBuf,
}

impl Consumer {
    /// Copies the consumer as it is, with every contract
    fn contracted(host: &Host, workspace: &Workspace) -> Result<Self> {
        Self::copied(host, workspace, "contracts")
    }

    fn copied(host: &Host, workspace: &Workspace, name: &'static str) -> Result<Self> {
        let root = workspace.path("consumers").join(name);
        for part in [
            "Cargo.toml",
            "Cargo.lock",
            "src",
            "examples",
            "bloodlust-macros",
            "fixtures",
        ] {
            copy(&host.repository.join(part), &root.join(part))?;
        }

        Ok(Self { name, root })
    }

    /// Copies the consumer and removes the crate, its wrapper and every contract
    fn plain(host: &Host, workspace: &Workspace) -> Result<Self> {
        let consumer = Self::copied(host, workspace, "plain")?;
        let source = consumer.file("frame-renderer/src/main.rs");
        replace_once(
            &source,
            "use bl::{Counting, contract, prepare_counting};\n",
            "",
        )?;
        replace_once(
            &source,
            "static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);",
            "static HEAP: MiMalloc = MiMalloc;",
        )?;
        replace_once(&source, "    prepare_counting()?;\n\n", "")?;
        let contracts = fs::read_to_string(&source)?;
        let lines = contracts
            .lines()
            .filter(|line| !line.starts_with("#[contract("))
            .collect::<Vec<_>>();
        ensure!(
            contracts.lines().count() - lines.len() == 3,
            "the consumer no longer has three contracts"
        );
        fs::write(&source, lines.join("\n") + "\n")?;
        let manifest = consumer.file("frame-renderer/Cargo.toml");
        replace_once(
            &manifest,
            "bl = { package = \"bloodlust\", path = \"../..\" }\n",
            "",
        )?;

        // the lockfile loses one edge, and later runs insist on it with --locked
        let mut metadata = clean_command(&host.stable, "cargo");
        metadata
            .args([
                "metadata",
                "--offline",
                "--format-version=1",
                "--manifest-path",
            ])
            .arg(consumer.file("Cargo.toml"));
        text(&mut metadata)?;

        Ok(consumer)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.join("fixtures").join(name)
    }

    /// Changes what the shared color helper computes, so that no build can reuse it
    fn edit_helper(&self, from: u8, to: u8) -> Result<()> {
        let source = self.file("palette/src/lib.rs");
        replace_once(&source, &helper(from), &helper(to))
    }
}

/// Returns the body of the helper after edit number `edit`, where zero is the committed source
fn helper(edit: u8) -> String {
    match edit {
        0 => "\n    sample ^ texel\n}".to_owned(),
        _ => format!("\n    (sample ^ texel).wrapping_add({edit})\n}}"),
    }
}

/// Lines that the consumer prints after edit number `edit`, computed without it
fn expected_output(edit: u8) -> String {
    [0_u8, 2, 255]
        .map(|sample| {
            let pixels = [0x55_u8, 0x0f, 0xf0, 0x01]
                .iter()
                .flat_map(|texel| {
                    let shaded = (sample ^ texel).wrapping_add(edit);
                    [shaded, *texel, sample, 255]
                })
                .collect::<Vec<_>>();
            format!("{sample} {pixels:?}")
        })
        .join("\n")
}

/// Cargo message about one compiled or reused target
#[derive(Debug, Deserialize)]
struct Artifact {
    reason: String,
    fresh: Option<bool>,
    target: Option<ArtifactTarget>,
}

#[derive(Debug, Deserialize)]
struct ArtifactTarget {
    name: String,
}

/// Which targets Cargo had to compile
#[derive(Debug, Clone, Copy)]
enum Expected {
    /// Every target, because the directories are new
    Everything,
    /// Exactly the edited helper and the packages above it
    EditedHelper,
}

impl Expected {
    /// Fails when Cargo reused a target that this run claims to have compiled
    fn verify(self, messages: &str) -> Result<()> {
        let mut compiled = BTreeSet::new();
        let mut reused = BTreeSet::new();
        for line in messages.lines() {
            let artifact = serde_json::from_str::<Artifact>(line)?;
            if let ("compiler-artifact", Some(fresh), Some(target)) =
                (artifact.reason.as_str(), artifact.fresh, artifact.target)
            {
                let group = if fresh { &mut reused } else { &mut compiled };
                group.insert(target.name);
            }
        }
        match self {
            Self::Everything => ensure!(
                reused.is_empty() && compiled.contains(CONSUMER),
                "a clean build reused {reused:?}"
            ),
            Self::EditedHelper => ensure!(
                compiled == EDITED.map(str::to_owned).into(),
                "an edit compiled {compiled:?}"
            ),
        }

        Ok(())
    }
}

/// Everything a scenario needs to start programs and to record them
struct Study<'a> {
    host: &'a Host,
    pinned: &'a Pinned,
    workspace: &'a Workspace,
    raw: File,
}

/// Measures every scenario and appends each run to `builds.jsonl` as soon as it ends
pub fn run(host: &Host, out: &Path) -> Result<BuildResults> {
    let pinned = host
        .pinned
        .as_ref()
        .ok_or_eyre("the pinned toolchain was not inspected")?;
    let workspace = Workspace::create()?;
    let contracted = Consumer::contracted(host, &workspace)?;
    let plain = Consumer::plain(host, &workspace)?;
    let mut study = Study {
        host,
        pinned,
        workspace: &workspace,
        raw: File::create(out.join("builds.jsonl"))?,
    };

    let mut disk = Vec::new();
    let mut programs = Vec::new();
    let checker = study.checker(&mut disk, &mut programs)?;
    let mut comparisons = study.stable(&plain, &contracted, &mut disk, &mut programs)?;
    let (analysis, graphs) = study.analysis(&contracted, &mut disk)?;
    comparisons.extend(analysis);

    Ok(BuildResults {
        comparisons,
        checker,
        disk,
        programs,
        graphs,
    })
}

impl Study<'_> {
    /// Times one command under GNU time and records it
    fn time(&mut self, name: &str, command: &Command) -> Result<(Cost, String)> {
        let report = self.workspace.path("time.txt");
        let mut timed = Command::new("/usr/bin/time");
        timed
            .args(["--quiet", "--format", "%e %U %S %M", "--output"])
            .arg(&report)
            .arg(command.get_program())
            .args(command.get_args())
            // no Cargo configuration of the repository applies from here
            .current_dir(&self.workspace.0)
            .env_clear();
        for (name, value) in command.get_envs() {
            if let Some(value) = value {
                timed.env(name, value);
            }
        }
        let before = load()?;
        let output = text(&mut timed).wrap_err_with(|| format!("{name} failed"))?;
        let report = fs::read_to_string(report)?;
        let fields = report
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<f64>, _>>()?;
        let [wall_s, user_s, system_s, peak_kib] = fields[..] else {
            bail!("unexpected report {report:?}");
        };
        let cost = Cost {
            wall_s,
            cpu_s: user_s + system_s,
            peak_rss_mib: peak_kib / 1024.0,
        };
        append(
            &mut self.raw,
            &serde_json::json!({
                "name": name, "wall_s": wall_s, "user_s": user_s, "system_s": system_s,
                "peak_rss_kib": peak_kib, "load_before": before, "load_after": load()?,
            }),
        )?;
        eprintln!("{name}: {wall_s:.2} s elapsed, {:.2} s CPU", cost.cpu_s);

        Ok((cost, output))
    }

    /// Times one Cargo run on the consumer and proves that it compiled what it claims
    fn cargo(
        &mut self,
        name: &str,
        toolchain: &Toolchain,
        consumer: &Consumer,
        task: Task,
        build: &BuildDirectory,
        expected: Expected,
    ) -> Result<Cost> {
        let mut command = clean_command(toolchain, "cargo");
        command
            .args(task.arguments())
            .args([
                "--locked",
                "--offline",
                "--message-format=json",
                "-p",
                CONSUMER,
            ])
            .args(["--bin", CONSUMER, "--manifest-path"])
            .arg(consumer.file("Cargo.toml"));
        build.apply(&mut command);
        let (cost, messages) = self.time(name, &command)?;
        expected
            .verify(&messages)
            .wrap_err_with(|| name.to_owned())?;

        Ok(cost)
    }

    /// Builds the checker from nothing, after an edit and without any change
    fn checker(
        &mut self,
        disk: &mut Vec<Size>,
        programs: &mut Vec<Size>,
    ) -> Result<Vec<CostSpread>> {
        let source = self.workspace.path("checker");
        copy(&self.host.repository.join("checker"), &source)?;
        let edited = source.join("src/lib.rs");
        let original = fs::read_to_string(&edited)?;
        let tools = self.tools();

        let (mut cold, mut warm, mut unchanged) = (Vec::new(), Vec::new(), Vec::new());
        for round in 0..PAIRS {
            tools.clear()?;
            fs::write(&edited, &original)?;
            cold.push(self.build_checker("checker, cold", &source, &tools)?);
            if round == 0 {
                disk.push(tools.size("Checker, release")?);
                for name in ["cargo-bloodlust", "bloodlust-driver"] {
                    programs.push(file_size(name, &tools.target.join("release").join(name))?);
                }
            }
            fs::write(&edited, format!("{original}\nconst _: usize = {round};\n"))?;
            warm.push(self.build_checker("checker, one edit", &source, &tools)?);
            unchanged.push(self.build_checker("checker, unchanged", &source, &tools)?);
        }

        // the analysis below must use the committed checker, not the last edit
        fs::write(&edited, &original)?;
        self.build_checker("checker, restored", &source, &tools)?;

        [
            ("Cold", cold),
            ("After one edit in its library", warm),
            ("Unchanged, nothing compiled", unchanged),
        ]
        .map(|(name, costs)| CostSpread::of(name, &costs))
        .into_iter()
        .collect()
    }

    fn tools(&self) -> BuildDirectory {
        BuildDirectory::new(self.workspace.path("tools"))
    }

    fn build_checker(&mut self, name: &str, source: &Path, build: &BuildDirectory) -> Result<Cost> {
        let mut command = clean_command(&self.pinned.toolchain, "cargo");
        command
            .args([
                "build",
                "--release",
                "--all-features",
                "--locked",
                "--offline",
            ])
            .arg("--manifest-path")
            .arg(source.join("Cargo.toml"));
        build.apply(&mut command);

        Ok(self.time(name, &command)?.0)
    }

    /// Compares the consumer with its copy without contracts on the stable toolchain
    fn stable(
        &mut self,
        plain: &Consumer,
        contracted: &Consumer,
        disk: &mut Vec<Size>,
        programs: &mut Vec<Size>,
    ) -> Result<Vec<CostComparison>> {
        let toolchain = self.host.stable.clone();
        let mut comparisons = Vec::new();
        for task in Task::ALL {
            let label = task.label();
            let (mut clean, mut edits) = (Vec::new(), Vec::new());
            for pair in 0..PAIRS {
                let edit = pair as u8 * EDITS;
                let mut costs = Vec::new();
                for consumer in alternate(pair, plain, contracted) {
                    let build = self.fresh(consumer.name);
                    build.clear()?;
                    let name = format!("stable {label}, clean, {}", consumer.name);
                    let cost = self.cargo(
                        &name,
                        &toolchain,
                        consumer,
                        task,
                        &build,
                        Expected::Everything,
                    )?;
                    verify_program(&build, task, edit)?;
                    if pair == 0 {
                        let name = format!("{label}, {}", consumer.name);
                        disk.push(build.size(&name)?);
                        if let Some(program) = build.program(task) {
                            programs.push(file_size(&name, &program)?);
                        }
                    }
                    costs.push(cost);
                }
                clean.push(restore(pair, costs)?);

                let mut costs = Vec::new();
                for consumer in alternate(pair, plain, contracted) {
                    let build = self.fresh(consumer.name);
                    let name = format!("stable {label}, helper edit, {}", consumer.name);
                    let mut sample = Vec::new();
                    for edit in edit..edit + EDITS {
                        consumer.edit_helper(edit, edit + 1)?;
                        sample.push(self.cargo(
                            &name,
                            &toolchain,
                            consumer,
                            task,
                            &build,
                            Expected::EditedHelper,
                        )?);
                        verify_program(&build, task, edit + 1)?;
                    }
                    costs.push(Cost::average(&sample));
                }
                edits.push(restore(pair, costs)?);
            }
            for consumer in [plain, contracted] {
                consumer.edit_helper(PAIRS as u8 * EDITS, 0)?;
            }
            comparisons.push(CostComparison::of(format!("{label}, clean"), &clean)?);
            comparisons.push(CostComparison::of(
                format!("{label}, one helper edit"),
                &edits,
            )?);
        }

        Ok(comparisons)
    }

    fn fresh(&self, name: &str) -> BuildDirectory {
        BuildDirectory::new(self.workspace.path("builds").join(name))
    }

    /// Compares `cargo bloodlust check` with a plain build by the same compiler
    fn analysis(
        &mut self,
        consumer: &Consumer,
        disk: &mut Vec<Size>,
    ) -> Result<(Vec<CostComparison>, Vec<Graph>)> {
        let mut control = Vec::new();
        for pair in 0..PAIRS {
            let first = self.pinned_build(consumer, Task::ReleaseBuild)?;
            let second = self.pinned_build(consumer, Task::ReleaseBuild)?;
            control.push(if pair.is_multiple_of(2) {
                (first, second)
            } else {
                (second, first)
            });
        }
        let mut comparisons = vec![CostComparison::of(
            "pinned release build against itself".to_owned(),
            &control,
        )?];

        let mut graphs = Vec::new();
        for (task, profile) in [(Task::DevBuild, "dev"), (Task::ReleaseBuild, "release")] {
            let mut pairs = Vec::new();
            let mut graph = None;
            for pair in 0..PAIRS {
                let mut costs = Vec::new();
                for checks in alternate(pair, &false, &true) {
                    costs.push(if *checks {
                        let (cost, found) = self.check(consumer, profile)?;
                        ensure!(
                            graph.get_or_insert_with(|| found.clone()) == &found,
                            "two checks of the same source found different graphs"
                        );
                        cost
                    } else {
                        self.pinned_build(consumer, task)?
                    });
                }
                pairs.push(restore(pair, costs)?);
            }
            comparisons.push(CostComparison::of(
                format!("cargo bloodlust check, {profile}, against a pinned build"),
                &pairs,
            )?);
            graphs.extend(graph);
            let build = self.fresh("pinned");
            disk.push(build.size(&format!("Pinned build, {profile}"))?);
            disk.push(Size {
                name: format!("cargo bloodlust check, {profile}, largest size seen"),
                bytes: self.check_disk_use(consumer, profile)?,
            });
        }

        Ok((comparisons, graphs))
    }

    fn pinned_build(&mut self, consumer: &Consumer, task: Task) -> Result<Cost> {
        let toolchain = self.pinned.toolchain.clone();
        let mut build = self.fresh("pinned");
        // the command also names its target and turns incremental builds off
        build.matches_check = true;
        build.clear()?;
        let name = format!("pinned {}, clean", task.label());
        self.cargo(
            &name,
            &toolchain,
            consumer,
            task,
            &build,
            Expected::Everything,
        )
    }

    fn check_command(&self, consumer: &Consumer, profile: &str) -> Result<(Command, PathBuf)> {
        let temporary = self.workspace.path("check");
        if temporary.exists() {
            fs::remove_dir_all(&temporary)?;
        }
        fs::create_dir(&temporary)?;
        let result = self.workspace.path("check.json");
        let program = self.tools().target.join("release/cargo-bloodlust");
        let mut command = Command::new(program);
        apply_environment(&mut command);
        command
            .env("BLOODLUST_PIN_HOME", &self.pinned.home)
            .env("TMPDIR", &temporary)
            // a kept build would turn the next clean check into a warm one
            .env("BLOODLUST_CACHE_DIR", temporary.join("cache"))
            .args([
                "check",
                "-p",
                CONSUMER,
                "--bin",
                CONSUMER,
                "--manifest-path",
            ])
            .arg(consumer.file("Cargo.toml"))
            .arg("--expect")
            .arg(consumer.file("frame-renderer/expect.json"))
            .arg("--json")
            .arg(&result);
        if profile == "release" {
            command.arg("--release");
        }

        Ok((command, result))
    }

    fn check(&mut self, consumer: &Consumer, profile: &str) -> Result<(Cost, Graph)> {
        let (command, result) = self.check_command(consumer, profile)?;
        // the command itself fails with status 2 when Cargo reused the target
        let (cost, _) = self.time(&format!("cargo bloodlust check, {profile}"), &command)?;
        let result = serde_json::from_str::<Value>(&fs::read_to_string(result)?)?;
        let graph = Graph::parse(&result, profile)?;
        append(
            &mut self.raw,
            &serde_json::json!({"graph": graph, "result": result}),
        )?;

        Ok((cost, graph))
    }

    /// Runs one untimed check and samples the size of its private directory
    fn check_disk_use(&self, consumer: &Consumer, profile: &str) -> Result<u64> {
        let (mut command, _) = self.check_command(consumer, profile)?;
        let directory = self.workspace.path("check");
        let is_done = AtomicBool::new(false);

        thread::scope(|scope| {
            let sampler = scope.spawn(|| {
                let mut largest = 0;
                while !is_done.load(Ordering::Relaxed) {
                    // files can vanish while the directory is read
                    largest = largest.max(disk_use(&directory).unwrap_or_default());
                    thread::sleep(Duration::from_millis(20));
                }
                largest
            });
            let finished = text(&mut command);
            is_done.store(true, Ordering::Relaxed);
            let largest = sampler.join();
            finished?;

            largest
                .ok()
                .filter(|bytes| *bytes > 0)
                .ok_or_eyre("no build directory was seen")
        })
    }
}

/// Fails unless the linked program prints what the edited source must compute
fn verify_program(build: &BuildDirectory, task: Task, edit: u8) -> Result<()> {
    let Some(program) = build.program(task) else {
        return Ok(());
    };
    let output = text(&mut Command::new(program))?;
    ensure!(
        output == expected_output(edit),
        "edit {edit} printed {output}"
    );

    Ok(())
}

/// Returns the baseline first in even pairs and the candidate first in odd ones
fn alternate<'a, T>(pair: usize, baseline: &'a T, candidate: &'a T) -> [&'a T; 2] {
    if pair.is_multiple_of(2) {
        [baseline, candidate]
    } else {
        [candidate, baseline]
    }
}

/// Undoes [`alternate`] for the two costs of a pair
fn restore(pair: usize, costs: Vec<Cost>) -> Result<(Cost, Cost)> {
    let [first, second] = costs[..] else {
        bail!("a pair has {} costs", costs.len());
    };

    Ok(if pair.is_multiple_of(2) {
        (first, second)
    } else {
        (second, first)
    })
}

impl CostComparison {
    fn of(name: String, pairs: &[(Cost, Cost)]) -> Result<Self> {
        let compare = |metric: fn(&Cost) -> f64| {
            let pairs = pairs
                .iter()
                .map(|(baseline, candidate)| (metric(baseline), metric(candidate)))
                .collect::<Vec<_>>();
            stats::compare(&pairs).ok_or_eyre("no pairs ran")
        };

        Ok(Self {
            name,
            cpu_s: compare(|cost| cost.cpu_s)?,
            wall_s: compare(|cost| cost.wall_s)?,
            peak_rss_mib: compare(|cost| cost.peak_rss_mib)?,
        })
    }
}

impl CostSpread {
    fn of(name: &str, costs: &[Cost]) -> Result<Self> {
        let spread = |metric: fn(&Cost) -> f64| {
            stats::spread(costs.iter().map(metric).collect()).ok_or_eyre("nothing ran")
        };

        Ok(Self {
            name: name.to_owned(),
            cpu_s: spread(|cost| cost.cpu_s)?,
            wall_s: spread(|cost| cost.wall_s)?,
            peak_rss_mib: spread(|cost| cost.peak_rss_mib)?,
        })
    }
}

impl Graph {
    /// Reads a passing result, and rejects any other one
    fn parse(result: &Value, profile: &str) -> Result<Self> {
        ensure!(result["result"] == "complete", "the check is not complete");
        let report = &result["report"];
        ensure!(
            report["verdict"] == "pass" && report["profile"] == profile,
            "the check judged something else"
        );
        let count = |name: &str| {
            report["stats"][name]
                .as_u64()
                .ok_or_eyre("missing statistics")
        };
        let roots = report["roots"].as_array().ok_or_eyre("missing roots")?;
        let unknown_roots = roots
            .iter()
            .map(|root| {
                root["inferred"]["unknowns"]
                    .as_array()
                    .ok_or_eyre("missing unknowns")
            })
            .filter(|unknowns| !matches!(unknowns, Ok(unknowns) if unknowns.is_empty()))
            .collect::<Result<Vec<_>>>()?
            .len();
        ensure!(
            count("roots")? == roots.len() as u64,
            "the statistics miss a root"
        );

        Ok(Self {
            profile: profile.to_owned(),
            nodes: count("instances")?,
            edges: count("edges")?,
            known_roots: roots.len() - unknown_roots,
            unknown_roots,
        })
    }
}

/// Target and build directory of one Cargo run
struct BuildDirectory {
    root: PathBuf,
    target: PathBuf,
    matches_check: bool,
}

impl BuildDirectory {
    fn new(root: PathBuf) -> Self {
        Self {
            target: root.join("target"),
            root,
            matches_check: false,
        }
    }

    fn clear(&self) -> Result<()> {
        if self.root.exists() {
            fs::remove_dir_all(&self.root)?;
        }

        Ok(fs::create_dir_all(&self.root)?)
    }

    fn apply(&self, command: &mut Command) {
        command
            .env("CARGO_TARGET_DIR", &self.target)
            .env("CARGO_BUILD_BUILD_DIR", self.root.join("build"));
        if self.matches_check {
            command
                .args(["--target", TRIPLE])
                .env("CARGO_INCREMENTAL", "0");
        }
    }

    fn program(&self, task: Task) -> Option<PathBuf> {
        Some(self.target.join(task.directory()?).join(CONSUMER))
    }

    fn size(&self, name: &str) -> Result<Size> {
        Ok(Size {
            name: name.to_owned(),
            bytes: disk_use(&self.root)?,
        })
    }
}

/// Starts a program of a toolchain with a small, known environment
fn clean_command(toolchain: &Toolchain, program: &str) -> Command {
    let mut command = Command::new(toolchain.program(program));
    apply_environment(&mut command);
    command.env("RUSTC", toolchain.program("rustc"));

    command
}

fn apply_environment(command: &mut Command) {
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("CARGO_BUILD_JOBS", JOBS)
        .env("CARGO_NET_OFFLINE", "true")
        .env("RUSTUP_AUTO_INSTALL", "0")
        // an empty value turns off a compiler cache from the user configuration
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "");
    for name in ["HOME", "CARGO_HOME", "TMPDIR"] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
}

fn file_size(name: &str, path: &Path) -> Result<Size> {
    Ok(Size {
        name: name.to_owned(),
        bytes: fs::metadata(path)?.len(),
    })
}

/// Sums the blocks below `path`, counting files with several names once
fn disk_use(path: &Path) -> Result<u64> {
    fn visit(path: &Path, seen: &mut BTreeSet<u64>) -> Result<u64> {
        let metadata = fs::symlink_metadata(path)?;
        if !seen.insert(metadata.ino()) {
            return Ok(0);
        }
        let mut bytes = metadata.blocks() * 512;
        if metadata.is_dir() {
            for entry in fs::read_dir(path)? {
                bytes += visit(&entry?.path(), seen)?;
            }
        }

        Ok(bytes)
    }

    visit(path, &mut BTreeSet::new())
}

fn replace_once(path: &Path, from: &str, to: &str) -> Result<()> {
    let source = fs::read_to_string(path)?;
    ensure!(
        source.matches(from).count() == 1,
        "{path:?} does not contain {from:?} exactly once"
    );

    Ok(fs::write(path, source.replace(from, to))?)
}

/// Copies a file or directory without build output
fn copy(from: &Path, to: &Path) -> Result<()> {
    if from.is_file() {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(from, to)?;
        return Ok(());
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let name = entry?.file_name();
        if name != "target" {
            copy(&from.join(&name), &to.join(&name))?;
        }
    }

    Ok(())
}
