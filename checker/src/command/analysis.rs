//! The analyzed Cargo build and the evidence it has to leave behind

use std::{
    fs::{self, File},
    io::{self, BufReader},
    path::{Path, PathBuf},
};

use cargo_metadata::{Artifact, Message, diagnostic::DiagnosticLevel};
use thiserror::Error;

use super::{
    arguments::Selection,
    cache::Build,
    process::{self, Deadline, ProcessError},
    run_directory::RunDirectory,
    selection::{FeatureListError, SelectedUnit, parse_features},
    sources::Reuse,
    toolchain::Toolchain,
    unit::UnitOptions,
};
use crate::{
    policy::{FeatureSet, Profile, Target, TargetKind},
    report::{BuildIdentity, DriverReport, DriverRequest, EMIT_MARKERS_ENV, REQUEST_ENV},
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
    Build(#[source] ProcessError),
    /// The private build failed before rustc could diagnose a source error
    #[error("the analysis build failed: {0}")]
    Cargo(String),
    /// Cargo exited successfully without saying that the build finished
    #[error("cargo did not confirm that the build finished")]
    UnconfirmedBuild,
    /// Cargo did not report exactly one artifact for the selected target
    #[error("cargo reported {0} artifacts for the selected target instead of one")]
    ArtifactCount(usize),
    /// Cargo reused an earlier artifact
    #[error("cargo reused an earlier build of the selected target, so it was not analyzed")]
    ReusedArtifact,
    /// Cargo returned an invalid feature list
    #[error(transparent)]
    Features(#[from] FeatureListError),
    /// Cargo selected different compiler inputs, or did not record enough to compare them
    #[error(
        "cannot verify compiler inputs for {package}: {reason}. Put settings in the workspace root configuration or environment, or run cargo bloodlust check for the selected package"
    )]
    Dependencies {
        /// Selected package
        package: String,
        /// Missing evidence or differing features
        reason: String,
    },
    /// The driver did not write a report
    #[error("the build succeeded but bloodlust-driver wrote no report for the selected target")]
    MissingReport,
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

/// Builds the selected target under the driver and returns the report of exactly this build
pub(super) fn analyze(
    selection: &Selection,
    unit: &SelectedUnit,
    toolchain: &Toolchain,
    run: &RunDirectory,
    deadline: Deadline,
    outer: Option<&UnitOptions>,
) -> Result<DriverReport, AnalysisError> {
    let report_path = run.path("report.json");
    let request_path = run.path("request.json");
    let messages_path = run.path("messages.jsonl");
    let request = DriverRequest {
        run_id: run.id().clone(),
        report_path: report_path.clone(),
        package: unit.package.clone(),
        target: unit.target.clone(),
        host: toolchain.pin.host.clone(),
        profile: selection.profile,
    };
    let content = serde_json::to_vec(&request).map_err(AnalysisError::Request)?;
    fs::write(&request_path, content).map_err(at(&request_path))?;
    if fs::symlink_metadata(&report_path).is_ok() {
        return Err(AnalysisError::StaleReport);
    }

    let mut command = toolchain.cargo();
    command
        .args(["check", "--locked", "--manifest-path"])
        .arg(&selection.manifest_path)
        // the full ID stays unambiguous when a dependency has the same name
        .args(["-p", &unit.package_id.repr]);
    // --target changes which flags reach host tools, even for the host triple
    if outer.is_none_or(|options| options.target().is_some()) {
        command.args(["--target", toolchain.pin.host.as_str()]);
    }
    if outer.is_none() {
        command.env("CARGO_INCREMENTAL", "0");
    }
    command
        .arg("--message-format=json")
        .args(["--config", "build.rustc-workspace-wrapper=\"\""])
        .env("RUSTC_WRAPPER", &toolchain.driver)
        .env("CARGO_BUILD_RUSTC_WRAPPER", &toolchain.driver)
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        // the driver requests markers for the selected unit only, so build scripts must not inherit it
        .env_remove(EMIT_MARKERS_ENV)
        .env(REQUEST_ENV, &request_path);
    selection.target.apply(&mut command);
    selection.features.apply(&mut command);
    let harness = outer.is_some_and(UnitOptions::harness);
    let profile = match (harness, selection.profile) {
        (true, Profile::Dev) => "test",
        (true, Profile::Release) => "bench",
        (false, profile) => profile_name(profile),
    };
    command.args(["--profile", profile]);
    let cache = match Build::acquire(&mut command, toolchain, run, deadline, unit.sources.key) {
        Ok(build) => Some(build),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            super::print_error(&format!(
                "warning: cannot use dependency cache ({error}), using a temporary build\n"
            ));
            command
                .env("CARGO_TARGET_DIR", run.path("target"))
                .env("CARGO_BUILD_BUILD_DIR", run.path("build"));
            None
        }
        Err(error) => return Err(AnalysisError::Cache(error)),
    };
    // only the outer Cargo should print progress and warnings in an editor
    let log = run.path("cargo.stderr");
    if outer.is_some() {
        command.stderr(File::create(&log).map_err(at(&log))?);
    }
    let result = process::run("cargo check", &mut command, &messages_path, deadline);
    let evidence = Evidence::read(unit, &messages_path, outer.is_none(), harness);
    if let Err(error) = result {
        // Cargo exits 101 even for signals in a child. Require rustc diagnostics and a
        // complete stream before keeping any dependencies of an unsuccessful build
        if matches!(&error, ProcessError::Failed { status, .. } if status.code() == Some(101))
            && let Ok(evidence) = evidence
            && evidence.finished == Some(false)
            && evidence.compiler_error
        {
            evidence.publish(cache, &unit.workspace);
        } else if outer.is_some()
            && let Ok(text) = fs::read_to_string(log)
            && !text.trim().is_empty()
        {
            return Err(AnalysisError::Cargo(format!("{error}\n{text}")));
        }
        return Err(AnalysisError::Build(error));
    }
    let evidence = evidence?;
    let artifact = evidence.built_artifact()?;
    let features = parse_features(artifact.features.clone())?;

    let content = match fs::read(&report_path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(AnalysisError::MissingReport);
        }
        Err(error) => return Err(at(&report_path)(error)),
    };
    let report: DriverReport =
        serde_json::from_slice(&content).map_err(AnalysisError::InvalidReport)?;
    let expected = BuildIdentity {
        run_id: request.run_id,
        package: request.package,
        target: request.target,
        compiler_commit: toolchain.pin.commit.clone(),
        host: request.host,
        features,
        profile: request.profile,
    };
    verify_identity(&expected, report.build())?;
    // the private build stays locked until its dependency records have been read
    let comparison = outer
        .map(|options| {
            super::automatic::compare(options, artifact, &run.path("arguments.json")).map_err(
                |error| AnalysisError::Dependencies {
                    package: unit.package.to_string(),
                    reason: error.to_string(),
                },
            )
        })
        .transpose();
    evidence.publish(cache, &unit.workspace);

    comparison?;
    Ok(report)
}

struct Evidence {
    finished: Option<bool>,
    compiler_error: bool,
    artifacts: Vec<Artifact>,
    reusable: Option<Vec<(Artifact, Reuse)>>,
}

impl Evidence {
    fn read(
        unit: &SelectedUnit,
        messages: &Path,
        render: bool,
        harness: bool,
    ) -> Result<Self, AnalysisError> {
        let file = File::open(messages).map_err(at(messages))?;
        let mut evidence = Self {
            finished: None,
            compiler_error: false,
            artifacts: Vec::new(),
            reusable: Some(Vec::new()),
        };
        for message in Message::parse_stream(BufReader::new(file)) {
            match message.map_err(at(messages))? {
                Message::CompilerMessage(event) => {
                    let message = event.message;
                    if render && let Some(text) = &message.rendered {
                        super::print_error(text);
                    }
                    match message.level {
                        DiagnosticLevel::Error => evidence.compiler_error = true,
                        DiagnosticLevel::Ice => evidence.reusable = None,
                        _ => {}
                    }
                }
                Message::CompilerArtifact(artifact) if is_selected(unit, &artifact, harness) => {
                    evidence.artifacts.push(artifact);
                }
                Message::CompilerArtifact(artifact) => {
                    if let Some(deps) = &mut evidence.reusable {
                        let reuse = unit.sources.reuse(&artifact.package_id);
                        deps.push((artifact, reuse));
                    }
                }
                // a local script can write outside OUT_DIR, where Cargo cannot verify its output
                Message::BuildScriptExecuted(script) => {
                    if unit.sources.reuse(&script.package_id) != Reuse::Cargo {
                        evidence.reusable = None;
                    }
                }
                Message::TextLine(_) => evidence.reusable = None,
                Message::BuildFinished(finished) => evidence.finished = Some(finished.success),
                _ => {}
            }
        }
        Ok(evidence)
    }

    fn built_artifact(&self) -> Result<&Artifact, AnalysisError> {
        if self.finished != Some(true) {
            return Err(AnalysisError::UnconfirmedBuild);
        }
        let [artifact] = self.artifacts.as_slice() else {
            return Err(AnalysisError::ArtifactCount(self.artifacts.len()));
        };
        if artifact.fresh {
            return Err(AnalysisError::ReusedArtifact);
        }
        Ok(artifact)
    }

    fn publish(&self, cache: Option<Build>, workspace: &Path) {
        if let (Some(cache), Some(deps)) = (cache, &self.reusable)
            && let Err(error) = cache.publish(workspace, deps, &self.artifacts)
        {
            super::print_error(&format!("warning: cannot save dependencies: {error}\n"));
        }
    }
}

fn is_selected(unit: &SelectedUnit, artifact: &Artifact, harness: bool) -> bool {
    let expected = &unit.cargo_target;
    let target = &artifact.target;

    artifact.package_id == unit.package_id
        && target.name == expected.name
        && target.kind == expected.kind
        && target.src_path == expected.src_path
        && artifact.profile.test == harness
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

fn at(path: &Path) -> impl FnOnce(io::Error) -> AnalysisError {
    let path = path.to_owned();
    move |source| AnalysisError::File { path, source }
}
