//! The analyzed Cargo build and the evidence it has to leave behind

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, BufReader},
    path::{Path, PathBuf},
};

use cargo_metadata::{Artifact, Message, diagnostic::DiagnosticLevel};
use thiserror::Error;

use super::{
    arguments::Selection,
    cache::{Build, Refused},
    messages::Style,
    process::{self, Deadline, ProcessError, Transcript},
    run_directory::RunDirectory,
    selection::{FeatureListError, SelectedUnit, parse_features},
    sources::Reuse,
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
    Build(#[source] ProcessError),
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
    // always named, because `build.profile` can change the default
    command.args(["--profile", profile_name(selection.profile)]);
    let cache = match Build::acquire(&mut command, toolchain, run, deadline, unit.sources.key) {
        Ok(build) => Some(build),
        Err(Refused::Unavailable(error)) => {
            super::print_error(&format!(
                "warning: cannot use dependency cache ({error}), using a temporary build\n"
            ));
            command
                .env("CARGO_TARGET_DIR", run.path("target"))
                .env("CARGO_BUILD_BUILD_DIR", run.path("build"));
            None
        }
        Err(Refused::Failed(error)) => return Err(AnalysisError::Cache(error)),
    };
    // added after the arguments chose the cache entry, so a terminal and a pipe share one build
    let style = Style::detect(toolchain, run, deadline);
    command.arg(style.message_format());
    let stderr_path = run.path("messages.txt");
    let transcript = Transcript {
        stdout: &messages_path,
        stderr: (!style.has_progress()).then_some(stderr_path.as_path()),
    };
    let result = process::run_shown(
        "cargo check",
        &mut command,
        &transcript,
        deadline,
        |shown| style.show(shown),
    );
    let evidence = Evidence::read(unit, &messages_path);
    if let Err(error) = result {
        // Cargo exits 101 even for signals in a child. Require rustc diagnostics and a
        // complete stream before keeping any dependencies of an unsuccessful build
        if matches!(&error, ProcessError::Failed { status, .. } if status.code() == Some(101))
            && let Ok(evidence) = evidence
            && evidence.finished == Some(false)
            && evidence.compiler_error
        {
            evidence.publish(cache, &unit.workspace);
        }
        return Err(AnalysisError::Build(error));
    }
    let evidence = evidence?;
    let features = evidence.built_features()?;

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
    evidence.publish(cache, &unit.workspace);

    Ok(report)
}

struct Evidence {
    finished: Option<bool>,
    compiler_error: bool,
    artifacts: Vec<Artifact>,
    dependencies: Vec<(Artifact, Reuse)>,
    /// False after a compiler crash or a message of unknown form
    is_sound: bool,
    /// Packages whose build scripts can change files that nobody tracks
    editable_scripts: BTreeSet<String>,
}

impl Evidence {
    fn read(unit: &SelectedUnit, messages: &Path) -> Result<Self, AnalysisError> {
        let file = File::open(messages).map_err(at(messages))?;
        let mut evidence = Self {
            finished: None,
            compiler_error: false,
            artifacts: Vec::new(),
            dependencies: Vec::new(),
            is_sound: true,
            editable_scripts: BTreeSet::new(),
        };
        for message in Message::parse_stream(BufReader::new(file)) {
            match message.map_err(at(messages))? {
                Message::CompilerMessage(event) => match event.message.level {
                    DiagnosticLevel::Error => evidence.compiler_error = true,
                    DiagnosticLevel::Ice => evidence.is_sound = false,
                    _ => {}
                },
                Message::CompilerArtifact(artifact) if is_selected(unit, &artifact) => {
                    evidence.artifacts.push(artifact);
                }
                Message::CompilerArtifact(artifact) => {
                    let reuse = unit.sources.reuse(&artifact.package_id);
                    evidence.dependencies.push((artifact, reuse));
                }
                // a local script can write outside OUT_DIR, where Cargo cannot verify its output
                Message::BuildScriptExecuted(script) => {
                    if unit.sources.reuse(&script.package_id) != Reuse::Cargo {
                        let name = unit.sources.name(&script.package_id);
                        evidence.editable_scripts.insert(name.to_owned());
                    }
                }
                Message::TextLine(_) => evidence.is_sound = false,
                Message::BuildFinished(finished) => evidence.finished = Some(finished.success),
                _ => {}
            }
        }
        Ok(evidence)
    }

    fn built_features(&self) -> Result<FeatureSet, AnalysisError> {
        if self.finished != Some(true) {
            return Err(AnalysisError::UnconfirmedBuild);
        }
        let [artifact] = self.artifacts.as_slice() else {
            return Err(AnalysisError::ArtifactCount(self.artifacts.len()));
        };
        if artifact.fresh {
            return Err(AnalysisError::ReusedArtifact);
        }
        Ok(parse_features(artifact.features.clone())?)
    }

    fn publish(&self, cache: Option<Build>, workspace: &Path) {
        let Some(cache) = cache else { return };
        if let Some(first) = self.editable_scripts.first() {
            let subject = match self.editable_scripts.len() - 1 {
                0 => format!("`{first}` runs a build script"),
                1 => format!("`{first}` and 1 other package run build scripts"),
                others => format!("`{first}` and {others} other packages run build scripts"),
            };
            super::print_error(&format!(
                "note: {subject} from editable sources, so dependencies are checked from scratch each time\n"
            ));
        } else if self.is_sound
            && let Err(error) = cache.publish(workspace, &self.dependencies, &self.artifacts)
        {
            super::print_error(&format!("warning: cannot save dependencies: {error}\n"));
        }
    }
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
