//! The `cargo bloodlust` command
//!
//! ```text
//! cargo bloodlust check --manifest-path <path> (--workspace | -p <package>...) [--lib] [--bin <name>...]
//!     [--release] [--features <list>] [--no-default-features] [--all-features]
//!     --expect <path> [--json <path>] [--timeout <seconds>]
//! cargo bloodlust facts [--manifest-path <path>] -p <package> (--lib | --bin <name>)
//!     [--release] [--features <list>] [--no-default-features] [--all-features]
//!     [--function <path>...] [--suggest] [--against <path> [--require <path>]] [--json <path>] [--timeout <seconds>]
//! cargo bloodlust inventory --manifest-path <path> (--workspace | -p <package>...) [--lib] [--bin <name>...]
//!     [--release] [--features <list>] [--no-default-features] [--all-features]
//!     [--out <path>] [--timeout <seconds>]
//! cargo bloodlust review --manifest-path <path> (--workspace | -p <package>...) [--lib] [--bin <name>...]
//!     [--release] [--features <list>] [--no-default-features] [--all-features]
//!     --expect <path> [--accept] [--timeout <seconds>]
//! cargo bloodlust build --manifest-path <path> -p <package> --bin <name>
//!     [--release | --profile <name>] [--features <list>] [--no-default-features] [--all-features]
//!     --expect <path> --json <path> [--timeout <seconds>]
//! cargo bloodlust verify --artifact <path> --report <path>
//! cargo bloodlust --version
//! ```

mod analysis;
mod arguments;
mod automatic;
pub mod unit;

/// Maximum number of places shown for one finding in compiler diagnostics
pub const DISPLAY_PLACES: usize = 8;
mod batch;
mod cache;
mod config;
mod diagnostics;
mod environment;
mod executable;
mod facts;
mod launcher;
mod messages;
mod obligations;
mod output;
mod process;
mod review;
mod run_directory;
mod selection;
mod sources;
mod summary;
mod toolchain;

use std::{
    collections::BTreeMap,
    error::Error,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use thiserror::Error;

use self::{
    analysis::{describe_features, describe_target},
    arguments::{CheckArguments, HELP, InventoryArguments, Invocation, Rejected, Selection},
    process::Deadline,
    run_directory::RunDirectory,
    selection::{BuildPlan, Linked},
    toolchain::Toolchain,
};
use crate::{
    machine::{EvidenceError, VerifyError},
    policy::{
        Contract, ExpectationError, ExpectationFile, ExpectedRoot, FeatureSet, RootPath, Watch,
    },
    report::{
        CheckReport, DriverReport, InventoryMismatch, InventoryMismatches, ObligationOutcome,
        Obligations, ReportSchema, Verdict, Witness,
    },
};

/// Explains why a standard hash table needs file access in this build
pub fn hash_seed_help(witness: &Witness) -> Option<&'static str> {
    witness.rule.as_ref().filter(|rule| rule.as_str() == "fs::hash-seed").map(|_| {
        "RandomState can read /dev/urandom to seed a map or set. A fixed hasher avoids this file access. Use one only for trusted keys."
    })
}

pub use self::{
    analysis::AnalysisError,
    arguments::UsageError,
    environment::EnvironmentError,
    obligations::{Loss, describe_loss},
    process::ProcessError,
    run_directory::RunDirectoryError,
    selection::{FeatureListError, SelectionError},
    toolchain::ToolchainError,
};

/// Exit status of the command, separate from the status of any compiler it runs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    /// Everything expected was judged and passed, or a request other than `check` succeeded
    Pass,
    /// A contract or the crate-wide check failed, or a selected fact was lost
    Findings,
    /// The run had an error, differed from review or judged nothing
    ToolFailure,
}

impl CheckStatus {
    /// Returns the process exit code
    pub const fn code(self) -> u8 {
        match self {
            Self::Pass => 0,
            Self::Findings => 1,
            Self::ToolFailure => 2,
        }
    }
}

impl From<&CheckReport> for CheckStatus {
    fn from(report: &CheckReport) -> Self {
        match report {
            // a crate that only asks for the crate-wide check and has nothing to check judged nothing
            CheckReport::Complete { report, .. }
                if report.roots().is_empty()
                    && report
                        .obligations()
                        .is_none_or(|result| result.outcome() == ObligationOutcome::NoOwner) =>
            {
                Self::ToolFailure
            }
            CheckReport::Complete { report, .. } => match report.verdict() {
                Verdict::RunTimeOnly => Self::ToolFailure,
                Verdict::Pass => Self::Pass,
                Verdict::Fail => Self::Findings,
            },
            CheckReport::InventoryMismatch { .. } | CheckReport::ToolFailure { .. } => {
                Self::ToolFailure
            }
        }
    }
}

/// Failure that ends the command with [`CheckStatus::ToolFailure`]
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CommandError {
    /// Cargo could not start the verified driver for this unit
    #[error("cannot launch bloodlust-driver: {0}")]
    Launcher(io::Error),
    /// Automatic checks cannot be configured or run
    #[error("automatic check: {0}")]
    Automatic(String),
    /// The reviewed file does not cover exactly the selected targets
    #[error("the expectation file does not match the selected targets: {0}")]
    Coverage(String),
    /// A requested path matches no function or gap
    #[error("no function or gap matches `{0}` in this target")]
    NoFunction(RootPath),
    /// Saved facts cannot be used as a baseline
    #[error("invalid baseline `{}`", path.display())]
    InvalidBaseline {
        /// File given by `--against`
        path: PathBuf,
        /// Cause
        source: serde_json::Error,
    },
    /// The baseline and this build use different settings
    #[error(transparent)]
    JudgeAgain(#[from] crate::facts::compare::JudgeAgain),
    /// The selection does not name established baseline facts
    #[error("invalid fact selection `{}`", path.display())]
    InvalidFactSelection {
        /// File given by `--require`
        path: PathBuf,
        /// Cause
        source: crate::facts::selection::SelectionError,
    },
    /// The command line does not select one build
    #[error("invalid arguments, see `cargo bloodlust --help`")]
    Usage(#[from] UsageError),
    /// The environment asks for another wrapper or for compiler flags
    #[error(transparent)]
    Environment(#[from] EnvironmentError),
    /// The expectation file cannot be read
    #[error("cannot read the expectation file `{}`", path.display())]
    ReadExpectation {
        /// File given by `--expect`
        path: PathBuf,
        /// Cause
        source: io::Error,
    },
    /// The expectation file is malformed
    #[error("the expectation file `{}` is invalid", path.display())]
    InvalidExpectation {
        /// File given by `--expect`
        path: PathBuf,
        /// Cause
        source: serde_json::Error,
    },
    /// The expectation file describes another build
    #[error(
        "the expectation file is for another build: it has {field} {reviewed}, but {selected} is selected"
    )]
    ForeignExpectation {
        /// Property that differs
        field: &'static str,
        /// Value in the file
        reviewed: String,
        /// Value of this build
        selected: String,
    },
    /// The private directory could not be created
    #[error(transparent)]
    RunDirectory(#[from] RunDirectoryError),
    /// The pinned toolchain or the driver is unusable
    #[error(transparent)]
    Toolchain(#[from] ToolchainError),
    /// Cargo cannot resolve the selected target
    #[error(transparent)]
    Selection(#[from] SelectionError),
    /// The build produced no trustworthy evidence
    #[error(transparent)]
    Analysis(#[from] AnalysisError),
    /// The judged program and another file of the run would have one place
    #[error("`{option}` names the file of the judged program, `{}`. Use another path", path.display())]
    ProgramReplacesFile {
        /// Option with the same path
        option: &'static str,
        /// Where the program goes
        path: PathBuf,
    },
    /// The executable has nothing that `build` can judge
    #[error(
        "no function in {0} has a stack limit or `no_panic`. Add `budget(stack = <bytes>)` or `no_panic` to a contract, or use `cargo build`"
    )]
    NoExecutableClause(String),
    /// The records of the driver do not describe the finished executable
    #[error("the contracts about the finished executable cannot be judged")]
    Evidence(#[from] EvidenceError),
    /// The report of `build` does not describe the file next to it
    #[error("the report does not match the executable")]
    Verify(#[from] VerifyError),
    /// An input report cannot be read
    #[error("cannot read `{}`", path.display())]
    ReadEvidence {
        /// Path supplied by the user
        path: PathBuf,
        /// Cause
        source: io::Error,
    },
    /// The file of `--report` is not a complete result of `build`
    #[error("`{}` is no complete report of `cargo bloodlust build`", path.display())]
    InvalidReport {
        /// File given by `--report`
        path: PathBuf,
        /// Cause
        source: serde_json::Error,
    },
    /// The target has no contracts to list
    #[error("{0} has no contracts to list")]
    NothingToList(String, #[source] ExpectationError),
    /// The inventory could not be encoded
    #[error("cannot encode the output")]
    Encode(#[source] serde_json::Error),
    /// The file of `--out` exists, and it could be a reviewed expectation file
    #[error("`{}` already exists and is never overwritten. Choose another file and compare the two", .0.display())]
    InventoryExists(PathBuf),
    /// Output could not be written
    #[error("cannot write `{}`", path.display())]
    Write {
        /// Requested file, or `standard output`
        path: PathBuf,
        /// Cause
        source: io::Error,
    },
    /// The command failed and could not record that in the result file either
    #[error("no result was recorded ({unrecorded})")]
    Unrecorded {
        /// Why the result file could not be written
        unrecorded: String,
        /// Why the command failed
        source: Box<Self>,
    },
}

/// Runs the command with the process arguments after the program name
///
/// Cargo passes the subcommand name `bloodlust` as the first argument, which is optional here
///
/// # Errors
///
/// Fails when no judgment could be made. A `check` also records the failure in its result file
pub fn run(args: impl IntoIterator<Item = OsString>) -> Result<CheckStatus, CommandError> {
    if let Some(path) = launcher::path() {
        return Err(CommandError::Launcher(launcher::exec(&path, args)));
    }
    match arguments::parse(args) {
        Ok(Invocation::Enable(expect)) => automatic::enable(expect),
        Ok(Invocation::Disable) => automatic::disable(),
        Ok(Invocation::Compiler(compiler, args)) => automatic::wrap(compiler, args),
        Ok(Invocation::Help) => {
            print_output(HELP.as_bytes())?;

            Ok(CheckStatus::Pass)
        }
        Ok(Invocation::Version) => {
            let version = env!("CARGO_PKG_VERSION");
            let toolchain = toolchain::primary_channel()?;
            print_output(format!("bloodlust-checker {version} ({toolchain})\n").as_bytes())?;

            Ok(CheckStatus::Pass)
        }
        Ok(Invocation::Check(arguments)) => run_check(&arguments),
        Ok(Invocation::Facts(arguments)) => facts::run(&arguments),
        Ok(Invocation::Inventory(arguments)) => run_inventory(&arguments),
        Ok(Invocation::Review(arguments)) => review::run(&arguments),
        Ok(Invocation::Build(arguments)) => executable::build(&arguments),
        Ok(Invocation::Verify(arguments)) => executable::verify(&arguments),
        Err(Rejected { error, json }) => match json {
            Some(json) => Err(record_failure(&json, error.into())),
            None => Err(error.into()),
        },
    }
}

fn run_check(arguments: &CheckArguments) -> Result<CheckStatus, CommandError> {
    // if this process is killed, an older result must not look like the result of this run
    if let Some(json) = &arguments.json {
        output::discard(json).map_err(write_error(json))?;
    }
    let failure = |error| match &arguments.json {
        Some(json) => record_failure(json, error),
        None => error,
    };
    if arguments.selection.is_batch() {
        return batch::check(arguments).map_err(failure);
    }

    let report = check(arguments).map_err(failure)?;
    arguments.save(&report)?;
    print_error(&summary::describe(&report));

    Ok(CheckStatus::from(&report))
}

impl CheckArguments {
    fn save(&self, report: &impl serde::Serialize) -> Result<(), CommandError> {
        if let Some(json) = &self.json {
            write_result(json, report)?;
        }
        Ok(())
    }
}

fn check(arguments: &CheckArguments) -> Result<CheckReport, CommandError> {
    let reviewed = read_expectation(&arguments.expect, ExpectationFile::parse)?;
    let session = Session::open(&arguments.selection)?;

    judge(&session, &reviewed, None)
}

fn judge(
    session: &Session<'_>,
    reviewed: &ExpectationFile,
    outer: Option<&automatic::OuterUnit>,
) -> Result<CheckReport, CommandError> {
    let unit = &session.plan.units[0];
    require_same(
        "package",
        reviewed.package().to_string(),
        unit.package.to_string(),
    )?;
    require_same(
        "target",
        describe_target(reviewed.target()),
        describe_target(&unit.target),
    )?;
    // Cargo resolves more features here than it builds, so only a missing one is certain yet
    let resolved = &unit.resolved_features;
    let is_possible = reviewed
        .features()
        .iter()
        .all(|feature| resolved.iter().any(|resolved| resolved == feature));
    if !is_possible {
        return Err(foreign_features(
            reviewed.features(),
            describe_features(resolved),
        ));
    }

    let report = session.analyze_for(outer)?.reports.remove(0);
    let built = &report.build().features;
    if reviewed.features() != built {
        return Err(foreign_features(
            reviewed.features(),
            describe_features(built),
        ));
    }

    Ok(reconcile(reviewed.roots(), reviewed.must_finish(), report))
}

fn run_inventory(arguments: &InventoryArguments) -> Result<CheckStatus, CommandError> {
    // refuse before the build, and again when the file is created
    if let Some(out) = &arguments.out
        && fs::symlink_metadata(out).is_ok()
    {
        return Err(CommandError::InventoryExists(out.clone()));
    }

    let (content, count) = list_contracts(&arguments.selection)?;
    match &arguments.out {
        Some(out) => output::create(out, &content).map_err(|source| {
            if source.kind() == io::ErrorKind::AlreadyExists {
                CommandError::InventoryExists(out.clone())
            } else {
                write_error(out)(source)
            }
        })?,
        None => print_output(&content)?,
    }
    print_error(&format!(
        "bloodlust: listed {count} contracts without judging them. Review the list before `check` relies on it\n"
    ));

    Ok(CheckStatus::Pass)
}

/// Builds the selection, and returns its expectation file and the number of contracts in it
///
/// A target that is only listed for its crate-wide check adds no contract
fn list_contracts(selection: &Selection) -> Result<(Vec<u8>, usize), CommandError> {
    let session = Session::open(selection)?;
    let reports = session.analyze()?.reports;
    let count = reports.iter().map(|report| report.roots().len()).sum();
    let content = if selection.is_batch() {
        batch::list(&reports, session.plan.unsupported)?
    } else {
        encode(&inventory(&reports[0])?)?
    };

    Ok((content, count))
}

/// Everything that is verified before the selected target is built
struct Session<'a> {
    selection: &'a Selection,
    deadline: Deadline,
    run: RunDirectory,
    toolchain: Toolchain,
    plan: BuildPlan,
}

impl<'a> Session<'a> {
    fn open(selection: &'a Selection) -> Result<Self, CommandError> {
        environment::reject_flags()?;
        Self::open_for(selection, None, Linked::Normal)
    }

    fn open_for(
        selection: &'a Selection,
        compiler: Option<&Path>,
        linked: Linked,
    ) -> Result<Self, CommandError> {
        let environment = match compiler {
            Some(_) => environment::CargoEnvironment::parent().map_err(|error| {
                CommandError::Automatic(format!(
                    "cannot read the parent Cargo environment from /proc: {error}. Run cargo bloodlust check directly"
                ))
            })?,
            None => environment::CargoEnvironment::current(),
        };
        environment.reject_wrappers()?;
        let deadline = Deadline::after(selection.timeout);
        let run = RunDirectory::create(&environment)?;
        let toolchain = Toolchain::discover(&run, deadline, compiler, environment)?;
        let plan = BuildPlan::resolve(selection, &toolchain, &run, deadline, linked)?;

        Ok(Self {
            selection,
            deadline,
            run,
            toolchain,
            plan,
        })
    }

    /// Run one Cargo build with one driver report per selected target
    fn analyze(&self) -> Result<analysis::Analysis, AnalysisError> {
        self.analyze_for(None)
    }

    fn analyze_for(
        &self,
        outer: Option<&automatic::OuterUnit>,
    ) -> Result<analysis::Analysis, AnalysisError> {
        if self.plan.units.is_empty() {
            return Ok(analysis::Analysis::default());
        }
        analysis::analyze(self, outer)
    }
}

fn read_expectation<T>(
    path: &Path,
    parse: impl FnOnce(&[u8]) -> serde_json::Result<T>,
) -> Result<T, CommandError> {
    let content = fs::read(path).map_err(|source| CommandError::ReadExpectation {
        path: path.to_owned(),
        source,
    })?;

    parse(&content).map_err(|source| CommandError::InvalidExpectation {
        path: path.to_owned(),
        source,
    })
}

fn require_same(
    field: &'static str,
    reviewed: String,
    selected: String,
) -> Result<(), CommandError> {
    if reviewed == selected {
        Ok(())
    } else {
        Err(CommandError::ForeignExpectation {
            field,
            reviewed,
            selected,
        })
    }
}

fn foreign_features(reviewed: &FeatureSet, selected: String) -> CommandError {
    CommandError::ForeignExpectation {
        field: "features",
        reviewed: describe_features(reviewed),
        selected,
    }
}

/// Judges only when the reviewed inventory is the discovered one
fn reconcile(
    reviewed: &[ExpectedRoot],
    must_finish: Option<&Watch>,
    report: DriverReport,
) -> CheckReport {
    let discovered = report
        .roots()
        .iter()
        .map(|root| (root.path(), root.declared()));

    let found = report.obligations().map(Obligations::watch);

    match compare(reviewed, discovered, must_finish, found) {
        Some(mismatches) => CheckReport::InventoryMismatch {
            schema: ReportSchema,
            mismatches,
            report,
        },
        None => CheckReport::Complete {
            schema: ReportSchema,
            report,
        },
    }
}

/// Lists every difference between the reviewed inventory and the discovered one
fn compare<'a>(
    reviewed: &[ExpectedRoot],
    discovered: impl Iterator<Item = (&'a RootPath, &'a Contract)>,
    must_finish: Option<&Watch>,
    found: Option<&Watch>,
) -> Option<InventoryMismatches> {
    let mut discovered = discovered.collect::<BTreeMap<_, _>>();
    let mut mismatches = Vec::new();
    for ExpectedRoot { path, contract } in reviewed {
        match discovered.remove(path) {
            None => mismatches.push(InventoryMismatch::Missing { path: path.clone() }),
            Some(found) if found != contract => mismatches.push(InventoryMismatch::Changed {
                path: path.clone(),
                expected: contract.clone(),
                found: found.clone(),
            }),
            Some(_) => {}
        }
    }
    mismatches.extend(
        discovered
            .into_keys()
            .map(|path| InventoryMismatch::Unexpected { path: path.clone() }),
    );
    if must_finish != found {
        mismatches.push(InventoryMismatch::Watch {
            expected: must_finish.cloned(),
            found: found.cloned(),
        });
    }

    InventoryMismatches::try_from(mismatches).ok()
}

/// Writes a failure to the result file and returns the error to show
fn record_failure(json: &Path, error: CommandError) -> CommandError {
    let report = failure(&error);
    match write_result(json, &report) {
        Ok(()) => error,
        Err(unrecorded) => CommandError::Unrecorded {
            unrecorded: explain(&unrecorded),
            source: Box::new(error),
        },
    }
}

fn failure(error: &CommandError) -> CheckReport {
    CheckReport::ToolFailure {
        schema: ReportSchema,
        message: explain(error),
        diagnostics: match error {
            CommandError::Analysis(AnalysisError::Build { diagnostics, .. }) => diagnostics.clone(),
            _ => None,
        },
    }
}

fn write_result(json: &Path, report: &impl serde::Serialize) -> Result<(), CommandError> {
    output::replace(json, &encode(report)?).map_err(write_error(json))
}

fn encode(value: &impl serde::Serialize) -> Result<Vec<u8>, CommandError> {
    let mut content = serde_json::to_vec_pretty(value).map_err(CommandError::Encode)?;
    content.push(b'\n');

    Ok(content)
}

/// Joins an error with its causes
fn explain(error: &CommandError) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }

    text
}

fn write_error(path: &Path) -> impl FnOnce(io::Error) -> CommandError {
    let path = path.to_owned();
    move |source| CommandError::Write { path, source }
}

fn print_output(content: &[u8]) -> Result<(), CommandError> {
    let mut stdout = io::stdout().lock();

    stdout
        .write_all(content)
        .and_then(|()| stdout.flush())
        .map_err(write_error(Path::new("standard output")))
}

/// Prints for people, whose closed terminal must not change the exit status
fn print_error(text: &str) {
    let _ = io::stderr().write_all(text.as_bytes());
}

fn inventory(report: &DriverReport) -> Result<ExpectationFile, CommandError> {
    let build = report.build();
    let roots = report
        .roots()
        .iter()
        .map(|root| ExpectedRoot {
            path: root.path().clone(),
            contract: root.declared().clone(),
        })
        .collect();
    ExpectationFile::new(
        build.package.clone(),
        build.target.clone(),
        build.features.clone(),
        roots,
        report.obligations().map(|result| result.watch().clone()),
    )
    .map_err(|error| {
        CommandError::NothingToList(
            format!(
                "package `{}`, {}",
                build.package,
                describe_target(&build.target)
            ),
            error,
        )
    })
}
