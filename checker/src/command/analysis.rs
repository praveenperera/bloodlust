//! The analyzed Cargo build and the evidence it has to leave behind

use std::{
    fs::{self, File},
    io::{self, BufReader},
    path::{Path, PathBuf},
};

use cargo_metadata::{Artifact, Message};
use thiserror::Error;

use super::{
    arguments::Selection,
    cache::Build,
    process::{self, Deadline, ProcessError},
    run_directory::RunDirectory,
    selection::{FeatureListError, SelectedUnit, parse_features},
    toolchain::Toolchain,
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
    Build {
        /// Original failure of Cargo
        source: ProcessError,
        /// First errors reported by rustc during this build
        diagnostics: Option<crate::report::CompilerErrors>,
    },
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
        .args(["-p", &unit.package_id.repr])
        .args(["--target", toolchain.pin.host.as_str()])
        .arg("--message-format=json")
        .args(["--config", "build.rustc-workspace-wrapper=\"\""])
        .env("RUSTC_WRAPPER", &toolchain.driver)
        .env("CARGO_BUILD_RUSTC_WRAPPER", &toolchain.driver)
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env("CARGO_INCREMENTAL", "0")
        // the driver requests markers for the selected unit only, so build scripts must not inherit it
        .env_remove(EMIT_MARKERS_ENV)
        .env(REQUEST_ENV, &request_path);
    selection.target.apply(&mut command);
    selection.features.apply(&mut command);
    if selection.profile == Profile::Release {
        command.arg("--release");
    }
    let cache =
        Build::acquire(&mut command, toolchain, run, deadline).map_err(AnalysisError::Cache)?;
    process::run("cargo check", &mut command, &messages_path, deadline).map_err(|source| {
        AnalysisError::Build {
            source,
            diagnostics: super::diagnostics::failure(&messages_path),
        }
    })?;

    let (features, reusable) = built_features(unit, &messages_path)?;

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
    if let Some(deps) = reusable
        && let Err(error) = cache.publish(&unit.workspace, &deps)
    {
        super::print_error(&format!("warning: cannot save dependencies: {error}\n"));
    }

    Ok(report)
}

/// Returns the features of the selected target after checking that this build compiled it
fn built_features(
    unit: &SelectedUnit,
    messages: &Path,
) -> Result<(FeatureSet, Option<Vec<Artifact>>), AnalysisError> {
    let file = File::open(messages).map_err(at(messages))?;
    let mut is_finished = false;
    let mut reusable = Some(Vec::new());
    let mut artifacts = Vec::new();
    for message in Message::parse_stream(BufReader::new(file)) {
        match message.map_err(at(messages))? {
            Message::CompilerMessage(event) => super::diagnostics::render(&event.message),
            Message::CompilerArtifact(artifact) if is_selected(unit, &artifact) => {
                artifacts.push(artifact);
            }
            Message::CompilerArtifact(artifact)
                if artifact.target.name == "bloodlust"
                    || !unit.registry.contains(&artifact.package_id) =>
            {
                if let Some(deps) = &mut reusable {
                    deps.push(artifact);
                }
            }
            // a local script can write outside OUT_DIR, where Cargo cannot verify its output
            Message::BuildScriptExecuted(script) => {
                if !unit.registry.contains(&script.package_id) {
                    reusable = None;
                }
            }
            Message::TextLine(_) => reusable = None,
            Message::BuildFinished(finished) => is_finished = finished.success,
            _ => {}
        }
    }
    if !is_finished {
        return Err(AnalysisError::UnconfirmedBuild);
    }

    let count = artifacts.len();
    let artifact = artifacts
        .pop()
        .filter(|_| count == 1)
        .ok_or(AnalysisError::ArtifactCount(count))?;
    if artifact.fresh {
        return Err(AnalysisError::ReusedArtifact);
    }

    Ok((parse_features(artifact.features)?, reusable))
}

fn is_selected(unit: &SelectedUnit, artifact: &Artifact) -> bool {
    let expected = &unit.cargo_target;
    let target = &artifact.target;

    artifact.package_id == unit.package_id
        && target.name == expected.name
        && target.kind == expected.kind
        && target.src_path == expected.src_path
        && !artifact.profile.test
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
