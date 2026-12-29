//! The analyzed Cargo build and the evidence it has to leave behind

use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File},
    io::{self, BufReader},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use cargo_metadata::{
    Artifact, Message, PackageId, TargetKind as CargoKind, diagnostic::DiagnosticLevel,
};
use serde::Serialize;
use thiserror::Error;

use super::{
    Session,
    arguments::{FeatureSelection, Packages, TargetSelector},
    cache::{Build, Refused},
    messages::Style,
    process::{self, Deadline, ProcessError, Transcript},
    run_directory::RunDirectory,
    selection::{
        BuildPlan, FeatureListError, Requirement, SelectedUnit, SelectionError, parse_features,
    },
    sources::Reuse,
    toolchain::Toolchain,
    unit::{Requests, UnitOptions},
};
use crate::{
    facts::{FactsReport, suggest::Judgments},
    policy::{FeatureSet, MustFinish, PackageName, Profile, RootPath, Target, TargetKind},
    report::{BuildIdentity, DriverReport, DriverRequest, DriverTask, REQUEST_ENV, RULES_VERSION},
};

/// Build that did not produce trustworthy evidence
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AnalysisError {
    /// The checker could not acquire or prepare a private dependency directory
    #[error("cannot prepare the dependency cache. Check BLOODLUST_CACHE_DIR")]
    Cache(#[source] io::Error),
    /// A file of the run could not be read or written
    #[error("cannot access `{}`", path.display())]
    File {
        /// File in the run directory
        path: PathBuf,
        /// Cause
        source: io::Error,
    },
    /// The request could not be written
    #[error("cannot write the driver request")]
    Request(#[source] serde_json::Error),
    /// A report exists before the build that should create it
    #[error("a driver report exists before the build started, so it cannot belong to this run")]
    StaleReport,
    /// Cargo or a compiler failed
    #[error("the build failed, so no contract was judged")]
    Build {
        /// Original failure of Cargo
        source: ProcessError,
        /// First errors reported by rustc during this build
        diagnostics: Option<crate::report::CompilerErrors>,
    },
    /// Cargo exited successfully without saying that the build finished
    #[error("cargo did not confirm that the build finished")]
    UnconfirmedBuild,
    /// A script replaced a setting that Cargo supplies for the unit
    #[error(
        "build script of `{package}` sets `{name}` with rustc-env. Let Cargo supply this setting"
    )]
    UnitOverride {
        /// Package responsible for the setting
        package: String,
        /// Conflicting Cargo variable
        name: String,
    },
    /// Cargo did not report exactly one artifact for the selected target
    #[error("cargo reported {0} artifacts for {1} instead of one")]
    ArtifactCount(usize, String),
    /// Cargo built a target with no corresponding driver request
    #[error(
        "cargo built {0} without a matching driver request. A library needs the `rlib` crate type"
    )]
    UnexpectedArtifact(String),
    /// Cargo built a target that no run can judge
    #[error(transparent)]
    Refused(Arc<SelectionError>),
    /// Cargo reused an earlier artifact
    #[error("cargo reused an earlier build of the selected target, so it was not analyzed")]
    ReusedArtifact,
    /// Cargo returned an invalid feature list
    #[error(transparent)]
    Features(#[from] FeatureListError),
    /// Cargo failed before the compiler could explain an automatic check failure
    #[error("the analysis build failed: {0}")]
    Cargo(String),
    /// Cargo selected different compiler inputs or did not record enough to compare them
    #[error("cannot verify compiler inputs for {package}: {reason}")]
    Inputs {
        /// Selected package
        package: String,
        /// First difference
        reason: String,
    },
    /// The driver did not write a report
    #[error("the build succeeded but bloodlust-driver wrote no report for {0}")]
    MissingReport(String),
    /// The report is truncated, malformed, contradictory or from another version
    #[error("the driver report is invalid")]
    InvalidReport(#[source] serde_json::Error),
    /// The report describes another build
    #[error(
        "the driver report belongs to another build: expected {field} {expected}, found {found}"
    )]
    ForeignReport {
        /// Property that differs
        field: &'static str,
        /// Value of this run
        expected: String,
        /// Value in the report
        found: String,
    },
}

#[derive(Default)]
pub(super) struct Analysis {
    pub(super) reports: Vec<DriverReport>,
    pub(super) skipped: Vec<Skipped>,
}

impl Analysis {
    fn skip(&mut self, package: PackageName, target: Target) {
        let skipped = Skipped::RequiredFeaturesDisabled { package, target };
        super::print_error(&format!("{}\n", skipped.describe()));
        self.skipped.push(skipped);
    }
}

#[derive(Serialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub(super) enum Skipped {
    RequiredFeaturesDisabled {
        package: PackageName,
        target: Target,
    },
}

impl Skipped {
    pub(super) fn identity(&self) -> (&PackageName, &Target) {
        match self {
            Self::RequiredFeaturesDisabled { package, target } => (package, target),
        }
    }

    pub(super) fn describe(&self) -> String {
        let (package, target) = self.identity();
        format!(
            "cargo skipped package `{package}`, {} because required features are disabled",
            describe_target(target)
        )
    }
}

fn compile<'a>(
    session: &'a Session<'_>,
    outer: Option<&super::automatic::OuterUnit>,
    task: impl Fn(&SelectedUnit) -> DriverTask,
) -> Result<(Compiled<'a>, Vec<DriverRequest>), AnalysisError> {
    let Session {
        selection,
        plan,
        run,
        deadline,
        toolchain,
    } = session;
    let requests = plan
        .units
        .iter()
        .enumerate()
        .map(|(index, unit)| DriverRequest {
            run_id: run.id().clone(),
            report_path: if selection.is_batch() {
                run.path(&format!("report-{index}.json"))
            } else {
                run.path("report.json")
            },
            package: unit.package.clone(),
            target: unit.target.clone(),
            host: toolchain.pin.host.clone(),
            profile: selection.profile,
            task: task(unit),
        })
        .collect();
    let check = SourceBuild {
        manifest_path: &selection.manifest_path,
        packages: match selection.packages {
            Packages::Workspace => None,
            Packages::Named(_) => Some(&plan.packages),
        },
        targets: &selection.targets,
        features: &selection.features,
        // always named, because `build.profile` can change the default
        profile: match (
            outer.is_some_and(|unit| unit.options.harness()),
            selection.profile,
        ) {
            (true, Profile::Dev) => "test",
            (true, Profile::Release) => "bench",
            (false, profile) => profile_name(profile),
        },
        outer: outer.map(|unit| &unit.options),
    };
    check.run(requests, plan, toolchain, run, *deadline)
}

/// Checks the whole selection in one Cargo build and verifies one report per built unit
pub(super) fn analyze(
    session: &Session<'_>,
    outer: Option<&super::automatic::OuterUnit>,
) -> Result<Analysis, AnalysisError> {
    let Session {
        plan, toolchain, ..
    } = session;
    let (compiled, requests) = compile(session, outer, |unit| DriverTask::Check {
        must_finish: unit.must_finish.clone(),
        can_receive_duty: unit.can_receive_duty,
        program_part: None,
    })?;
    let mut analysis = Analysis::default();
    for (request, unit) in requests.into_iter().zip(&plan.units) {
        match compiled.artifact(unit, &request.report_path)? {
            Some(artifact) => {
                let features = parse_features(artifact.features.clone())?;
                let inputs = request.report_path.with_extension("inputs.json");
                let mut report = read_report(request, features, toolchain)?;
                report.order_places(|file| {
                    plan.sources
                        .proximity(&plan.workspace, &unit.directory, file)
                });
                analysis.reports.push(report);
                // the cache lock protects the dependency graph until comparison is complete
                if let Some(options) = outer {
                    super::automatic::compare(options, artifact, &inputs, &compiled.changes)
                        .map_err(|error| AnalysisError::Inputs {
                            package: unit.package.to_string(),
                            reason: error.to_string(),
                        })?;
                }
            }
            None => analysis.skip(request.package, request.target),
        }
    }
    // a build with one of these has already failed
    for (package, target) in &plan.gated {
        analysis.skip(package.clone(), target.clone());
    }
    compiled.publish();
    Ok(analysis)
}

/// Requires a fresh artifact for the single selection, with its exact compiler inputs
pub(super) fn facts(
    session: &Session<'_>,
    suggest: Option<&BTreeSet<RootPath>>,
) -> Result<(FactsReport, Option<Judgments>), AnalysisError> {
    let (compiled, requests) = compile(session, None, |_| {
        suggest.map_or(DriverTask::Facts, |paths| {
            DriverTask::Suggest(paths.clone())
        })
    })?;
    let ([unit], [request]) = (&session.plan.units[..], &requests[..]) else {
        return Err(AnalysisError::ArtifactCount(
            requests.len(),
            "the facts report".into(),
        ));
    };
    let artifact = compiled
        .artifact(unit, &request.report_path)?
        .ok_or_else(|| AnalysisError::MissingReport(request.package.to_string()))?;
    let features = parse_features(artifact.features.clone())?;
    let (expected, report, judgments) = if suggest.is_some() {
        let (expected, (report, judgments)): (_, (FactsReport, Judgments)) =
            read_output(request, features, &session.toolchain)?;
        verify_identity(&expected, judgments.checked.build())?;
        (expected, report, Some(judgments))
    } else {
        let (expected, report) = read_output(request, features, &session.toolchain)?;
        (expected, report, None)
    };
    let build = report.build();
    verify_identity(
        &expected,
        &BuildIdentity {
            run_id: report.run_id().clone(),
            package: build.package.clone(),
            target: build.target.clone(),
            compiler_commit: build.compiler_commit.clone(),
            host: build.host.clone(),
            features: build.features.clone(),
            profile: build.profile,
        },
    )?;
    if build.rules_version != RULES_VERSION {
        return Err(AnalysisError::ForeignReport {
            field: "rules version",
            expected: RULES_VERSION.to_string(),
            found: build.rules_version.to_string(),
        });
    }
    compiled.publish();
    Ok((report, judgments))
}

/// One `cargo check` with the driver as the compiler
pub(super) struct SourceBuild<'a> {
    pub(super) manifest_path: &'a Path,
    /// Selected packages, or the whole workspace
    pub(super) packages: Option<&'a [PackageId]>,
    pub(super) targets: &'a BTreeSet<TargetSelector>,
    pub(super) features: &'a FeatureSelection,
    /// Name for `--profile`
    pub(super) profile: &'a str,
    /// Options of an automatic check inside another build
    pub(super) outer: Option<&'a UnitOptions>,
}

impl SourceBuild<'_> {
    /// Sends one request per unit of the plan and returns them with the finished build
    pub(super) fn run<'a>(
        &self,
        mut requests: Vec<DriverRequest>,
        plan: &'a BuildPlan,
        toolchain: &Toolchain,
        run: &'a RunDirectory,
        deadline: Deadline,
    ) -> Result<(Compiled<'a>, Vec<DriverRequest>), AnalysisError> {
        let request_path = run.request();
        // --target changes which flags reach host tools, even for the host triple
        let explicit = self.outer.is_none_or(|options| options.target().is_some());
        let batch = if requests.len() == 1 {
            let only = Box::new(requests.remove(0));
            if explicit {
                Requests::One(only)
            } else {
                Requests::Implicit { implicit: only }
            }
        } else {
            Requests::Many(requests)
        };
        let content = serde_json::to_vec(&batch).map_err(AnalysisError::Request)?;
        let requests = batch.into_requests();
        fs::write(&request_path, content).map_err(at(&request_path))?;
        if requests
            .iter()
            .any(|request| fs::symlink_metadata(&request.report_path).is_ok())
        {
            return Err(AnalysisError::StaleReport);
        }

        let mut command = toolchain.cargo();
        command
            .args(["check", "--locked", "--manifest-path"])
            .arg(self.manifest_path);
        // the full ID stays unambiguous when a dependency has the same name
        match self.packages {
            None => {
                command.arg("--workspace");
            }
            Some(packages) => {
                for package in packages {
                    command.args(["-p", &package.repr]);
                }
            }
        }
        if explicit {
            command.args(["--target", toolchain.pin.host.as_str()]);
        }
        if self.outer.is_none() {
            command.env("CARGO_INCREMENTAL", "0");
        }
        command
            .args(["--config", "build.rustc-workspace-wrapper=\"\""])
            .env(REQUEST_ENV, &request_path);
        for target in self.targets {
            target.apply(&mut command);
        }
        self.features.apply(&mut command);
        command.args(["--profile", self.profile]);
        let build = CargoBuild {
            program: "cargo check",
            command,
            is_explicit: explicit,
        };
        let compiled = build.run(plan, toolchain, run, deadline, self.outer)?;

        Ok((compiled, requests))
    }
}

fn join(names: &BTreeSet<MustFinish>) -> String {
    let names = names.iter().map(|name| name.path()).collect::<Vec<_>>();

    format!("[{}]", names.join(", "))
}

/// Cargo command that runs the driver as the compiler, without an output directory yet
pub(super) struct CargoBuild {
    pub(super) program: &'static str,
    pub(super) command: Command,
    /// Whether the command has `--target`
    pub(super) is_explicit: bool,
}

/// Successful build whose directory no other run can change
pub(super) struct Compiled<'a> {
    plan: &'a BuildPlan,
    run: &'a RunDirectory,
    cache: Option<Build>,
    evidence: Evidence,
    changes: BTreeSet<OsString>,
    shows_notes: bool,
}

impl Compiled<'_> {
    /// Finds the output of one unit, or nothing when Cargo had no use for it
    ///
    /// `report` is the file that the driver writes for this unit
    pub(super) fn artifact(
        &self,
        unit: &SelectedUnit,
        report: &Path,
    ) -> Result<Option<&Artifact>, AnalysisError> {
        self.evidence.built_artifact(unit, report)
    }

    /// Keeps the dependencies for the next run
    pub(super) fn publish(self) {
        self.evidence
            .publish(self.cache, self.run, self.plan, self.shows_notes);
    }
}

impl CargoBuild {
    /// Runs Cargo in a private directory and requires a complete record of what it built
    pub(super) fn run<'a>(
        self,
        plan: &'a BuildPlan,
        toolchain: &Toolchain,
        run: &'a RunDirectory,
        deadline: Deadline,
        outer: Option<&UnitOptions>,
    ) -> Result<Compiled<'a>, AnalysisError> {
        let Self {
            program,
            mut command,
            is_explicit,
        } = self;
        let messages_path = run.path("messages.jsonl");
        let cache = match Build::acquire(&command, toolchain, run, deadline, plan) {
            Ok(build) => Some(build),
            Err(Refused::Unavailable(error)) => {
                super::print_error(&format!(
                    "warning: cannot use dependency cache ({error}), using a temporary build\n"
                ));
                None
            }
            Err(Refused::Failed(error)) => return Err(AnalysisError::Cache(error)),
        };
        let root = cache.as_ref().map_or_else(|| run.path(""), Build::root);
        let target = root.join("target");
        let build = root.join("build");
        command
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_BUILD_BUILD_DIR", &build);
        super::launcher::install(&mut command, toolchain, run)?;
        // added after the arguments chose the cache entry, so a terminal and a pipe share one build
        let style = outer.is_none().then(Style::detect);
        command.arg(style.map_or(
            std::ffi::OsStr::new("--message-format=json"),
            Style::message_format,
        ));
        let stderr_path = run.path("messages.txt");
        let transcript = Transcript {
            stdout: &messages_path,
            stderr: (!style.is_some_and(Style::has_progress)).then_some(stderr_path.as_path()),
        };
        let result = process::run_shown(program, &mut command, &transcript, deadline, |shown| {
            if let Some(style) = style {
                style.show(shown)
            }
        });
        let target_dirs = [target, build].map(|dir| {
            if is_explicit {
                dir.join(toolchain.pin.host.as_str())
            } else {
                dir
            }
        });
        let evidence = Evidence::read(plan, &messages_path, &target_dirs, outer);
        if let Err(error) = result {
            // Cargo exits 101 even for signals in a child. Require rustc diagnostics and a
            // complete stream before keeping any dependencies of an unsuccessful build
            if matches!(&error, ProcessError::Failed { status, .. } if status.code() == Some(101))
                && let Ok(evidence) = evidence
                && evidence.finished == Some(false)
                && evidence.compiler_error
            {
                evidence.publish(cache, run, plan, style.is_some());
            } else if outer.is_some()
                && let Ok(text) = fs::read_to_string(stderr_path)
                && !text.trim().is_empty()
            {
                return Err(AnalysisError::Cargo(format!("{error}\n{text}")));
            }
            return Err(AnalysisError::Build {
                source: error,
                diagnostics: super::diagnostics::failure(&messages_path),
            });
        }
        Ok(Compiled {
            plan,
            run,
            cache,
            evidence: evidence?,
            changes: toolchain.environment.changes(&command),
            shows_notes: style.is_some(),
        })
    }
}

fn read_output<T: serde::de::DeserializeOwned>(
    request: &DriverRequest,
    features: FeatureSet,
    toolchain: &Toolchain,
) -> Result<(BuildIdentity, T), AnalysisError> {
    let report_path = &request.report_path;
    let content = match fs::read(report_path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(AnalysisError::MissingReport(format!(
                "package `{}`, {}",
                request.package,
                describe_target(&request.target)
            )));
        }
        Err(error) => return Err(at(report_path)(error)),
    };
    let report = serde_json::from_slice(&content).map_err(AnalysisError::InvalidReport)?;
    let expected = BuildIdentity {
        run_id: request.run_id.clone(),
        package: request.package.clone(),
        target: request.target.clone(),
        compiler_commit: toolchain.pin.commit.clone(),
        host: request.host.clone(),
        features,
        profile: request.profile,
    };
    Ok((expected, report))
}

pub(super) fn read_report(
    request: DriverRequest,
    features: FeatureSet,
    toolchain: &Toolchain,
) -> Result<DriverReport, AnalysisError> {
    let (expected, report): (_, DriverReport) = read_output(&request, features, toolchain)?;
    let DriverTask::Check { must_finish, .. } = request.task else {
        unreachable!("check requested a contract report")
    };
    verify_identity(&expected, report.build())?;
    let followed = report
        .obligations()
        .map(|obligations| obligations.watch().must_finish().clone())
        .unwrap_or_default();
    if followed != must_finish {
        return Err(AnalysisError::ForeignReport {
            field: "must-finish types",
            expected: join(&must_finish),
            found: join(&followed),
        });
    }

    Ok(report)
}

struct Evidence {
    finished: Option<bool>,
    compiler_error: bool,
    artifacts: Vec<Artifact>,
    /// No dependency is reusable after a compiler crash or an unrecognized message
    reusable: Option<Vec<(Artifact, Reuse)>>,
    /// Packages whose build scripts can change files that nobody tracks
    editable_scripts: BTreeSet<String>,
    script_dirs: Vec<PathBuf>,
}

impl Evidence {
    fn read(
        plan: &BuildPlan,
        messages: &Path,
        target_dirs: &[PathBuf],
        outer: Option<&UnitOptions>,
    ) -> Result<Self, AnalysisError> {
        let harness = outer.is_some_and(UnitOptions::harness);
        let file = File::open(messages).map_err(at(messages))?;
        let mut evidence = Self {
            finished: None,
            compiler_error: false,
            artifacts: Vec::new(),
            reusable: Some(Vec::new()),
            editable_scripts: BTreeSet::new(),
            script_dirs: Vec::new(),
        };
        for message in Message::parse_stream(BufReader::new(file)) {
            match message.map_err(at(messages))? {
                Message::CompilerMessage(event) => match event.message.level {
                    DiagnosticLevel::Error => evidence.compiler_error = true,
                    DiagnosticLevel::Ice => evidence.reusable = None,
                    _ => {}
                },
                Message::CompilerArtifact(artifact) => {
                    if requested(plan, &artifact, target_dirs, harness)? {
                        evidence.artifacts.push(artifact);
                    } else if let Some(deps) = &mut evidence.reusable {
                        let reuse = plan.sources.reuse(&artifact.package_id);
                        deps.push((artifact, reuse));
                    }
                }
                // a local script can write outside OUT_DIR, where Cargo cannot verify its output
                Message::BuildScriptExecuted(script) => {
                    let id = &script.package_id;
                    let conflict = script
                        .env
                        .into_iter()
                        .find(|(name, _)| match name.as_str() {
                            "CARGO_PKG_NAME" | "CARGO_MANIFEST_DIR" => true,
                            "CARGO_BIN_NAME" => plan.packages.contains(id),
                            "CARGO_PKG_VERSION" => plan.sources.may_be_runtime(id),
                            // the driver checks only the presence of the primary marker
                            "CARGO_PRIMARY_PACKAGE" => !plan.packages.contains(id),
                            // automatic checks locate the outer unit's build script fingerprint here
                            "OUT_DIR" => outer.is_some() && plan.packages.contains(id),
                            _ => false,
                        });
                    if let Some((name, _)) = conflict {
                        return Err(AnalysisError::UnitOverride {
                            package: plan.sources.name(id).to_owned(),
                            name,
                        });
                    }
                    if plan.sources.reuse(id) != Reuse::Cargo {
                        let name = plan.sources.name(id);
                        evidence.editable_scripts.insert(name.to_owned());
                        evidence
                            .script_dirs
                            .push(script.out_dir.into_std_path_buf());
                    }
                }
                Message::TextLine(_) => evidence.reusable = None,
                Message::BuildFinished(finished) => evidence.finished = Some(finished.success),
                _ => {}
            }
        }
        Ok(evidence)
    }

    fn built_artifact(
        &self,
        unit: &SelectedUnit,
        report: &Path,
    ) -> Result<Option<&Artifact>, AnalysisError> {
        if self.finished != Some(true) {
            return Err(AnalysisError::UnconfirmedBuild);
        }
        let selected = self
            .artifacts
            .iter()
            .filter(|artifact| is_selected(unit, artifact))
            .collect::<Vec<_>>();
        let [artifact] = selected.as_slice() else {
            // a driver report without its artifact is inconsistent evidence, even for a gated bin
            if selected.is_empty()
                && matches!(unit.requirement, Requirement::IfBuilt)
                && matches!(fs::symlink_metadata(report), Err(error) if error.kind() == io::ErrorKind::NotFound)
            {
                return Ok(None);
            }
            return Err(AnalysisError::ArtifactCount(
                selected.len(),
                format!(
                    "package `{}`, {}",
                    unit.package,
                    describe_target(&unit.target)
                ),
            ));
        };
        if artifact.fresh {
            return Err(AnalysisError::ReusedArtifact);
        }
        Ok(Some(artifact))
    }

    fn publish(
        &self,
        cache: Option<Build>,
        run: &RunDirectory,
        plan: &BuildPlan,
        show_notes: bool,
    ) {
        let Some(cache) = cache else { return };
        if show_notes && let Some(first) = self.editable_scripts.first() {
            let subject = match self.editable_scripts.len() - 1 {
                0 => format!("`{first}` runs a build script"),
                1 => format!("`{first}` and 1 other package run build scripts"),
                others => format!("`{first}` and {others} other packages run build scripts"),
            };
            super::print_error(&format!(
                "note: {subject} from editable sources, so editable dependencies are checked again each time\n"
            ));
        }
        if let Some(deps) = &self.reusable
            && let Err(error) = cache.publish(run, plan, deps, &self.artifacts, &self.script_dirs)
        {
            super::print_error(&format!("warning: cannot save dependencies: {error}\n"));
        }
    }
}

fn requested(
    plan: &BuildPlan,
    artifact: &Artifact,
    target_dirs: &[PathBuf],
    harness: bool,
) -> Result<bool, AnalysisError> {
    // host copies linked by macros and build scripts have no target triple in their path
    if artifact.profile.test != harness
        || !plan.packages.contains(&artifact.package_id)
        || artifact.filenames.iter().any(|path| {
            !target_dirs
                .iter()
                .any(|dir| path.as_std_path().starts_with(dir))
        })
    {
        return Ok(false);
    }
    if plan.units.iter().any(|unit| is_selected(unit, artifact)) {
        return Ok(true);
    }
    let refused = plan.refused.iter().find(|refused| {
        refused.package_id == artifact.package_id
            && super::selection::same_target(&refused.cargo_target, &artifact.target)
    });
    if let Some(refused) = refused {
        return Err(AnalysisError::Refused(refused.reason.clone()));
    }
    let target = &artifact.target;
    let kind = if target.kind.contains(&CargoKind::Bin) {
        "bin"
    } else if TargetSelector::Lib.selects(target) {
        if plan
            .other_libraries
            .iter()
            .any(|(id, lib)| id == &artifact.package_id && lib == target)
        {
            return Ok(false);
        }
        "lib"
    } else {
        return Ok(false);
    };
    Err(AnalysisError::UnexpectedArtifact(format!(
        "package `{}`, {kind} `{}`",
        plan.sources.name(&artifact.package_id),
        target.name
    )))
}

fn is_selected(unit: &SelectedUnit, artifact: &Artifact) -> bool {
    unit.matches(&artifact.package_id, &artifact.target)
}

fn verify_identity(expected: &BuildIdentity, found: &BuildIdentity) -> Result<(), AnalysisError> {
    let describe = |build: &BuildIdentity| {
        [
            ("run ID", build.run_id.to_string()),
            ("package", build.package.to_string()),
            ("target", describe_target(&build.target)),
            ("compiler commit", build.compiler_commit.to_string()),
            ("host", build.host.to_string()),
            ("features", describe_features(&build.features)),
            ("profile", profile_name(build.profile).to_owned()),
        ]
    };
    let difference = describe(expected)
        .into_iter()
        .zip(describe(found))
        .find(|(expected, found)| expected != found);

    match difference {
        Some(((field, expected), (_, found))) => Err(AnalysisError::ForeignReport {
            field,
            expected,
            found,
        }),
        None => Ok(()),
    }
}

pub(super) fn describe_target(target: &Target) -> String {
    let kind = match target.kind {
        TargetKind::Lib => "lib",
        TargetKind::Bin => "bin",
    };

    format!("{kind} `{}`", target.name)
}

pub(super) fn describe_features(features: &FeatureSet) -> String {
    let names = features
        .iter()
        .map(|feature| feature.as_str())
        .collect::<Vec<_>>();

    format!("[{}]", names.join(", "))
}

pub(super) const fn profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Dev => "dev",
        Profile::Release => "release",
    }
}

pub(super) fn at(path: &Path) -> impl FnOnce(io::Error) -> AnalysisError {
    let path = path.to_owned();
    move |source| AnalysisError::File { path, source }
}
