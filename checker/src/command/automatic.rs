//! Cargo has no hook for fresh dependencies, so each selected check starts a verified analysis

mod dependencies;
pub(super) use dependencies::compare;
mod project;

use std::{
    env,
    ffi::OsString,
    fmt::Display,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

use project::Project;
pub(super) use project::{disable, enable, wrapper_path};

use super::{
    CheckStatus, CommandError, Selection, Session,
    arguments::{DEFAULT_TIMEOUT, FeatureSelection, TargetSelector},
    describe_target, judge, read_expectation, require_same, summary,
};
use crate::{
    policy::{ExpectationFile, Profile, TargetKind},
    report::CheckReport,
};

fn settings(error: impl Display) -> CommandError {
    CommandError::Automatic(error.to_string())
}

impl Selection {
    fn automatic(root: &Path, reviewed: &ExpectationFile) -> Self {
        let target = reviewed.target();
        Self {
            manifest_path: root.join("Cargo.toml"),
            package: reviewed.package().clone(),
            target: match target.kind {
                TargetKind::Lib => TargetSelector::Lib,
                TargetKind::Bin => TargetSelector::Bin(target.name.clone()),
            },
            profile: Profile::Dev,
            features: FeatureSelection::Listed {
                default: false,
                features: reviewed.features().clone(),
            },
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

pub(super) fn wrap(compiler: PathBuf, args: Vec<OsString>) -> Result<CheckStatus, CommandError> {
    let mut original = Command::new(&compiler);
    original.args(&args);
    let Some(package) = env::var_os("CARGO_PKG_NAME") else {
        return Err(settings(original.exec()));
    };
    match check(&compiler, &args, package.to_str()) {
        Ok(Some(status)) => Ok(status),
        Ok(None) => Err(settings(original.exec())),
        Err(error) => {
            // even when analysis failed, the editor needs rustc's original spans and codes
            let result = original.status();
            let message = format!("Bloodlust: {}", super::explain(&error));
            diagnostic(&message);
            if let Err(error) = result {
                diagnostic(&format!("cannot start rustc: {error}"));
            }
            Ok(CheckStatus::ToolFailure)
        }
    }
}

// Cargo expects one rustc JSON diagnostic per stderr line, even for human output
fn diagnostic(message: &str) {
    let value = serde_json::json!({
        "$message_type": "diagnostic", "message": message, "level": "error",
        "code": null, "spans": [], "children": [], "rendered": format!("error: {message}\n")
    });
    eprintln!("{value}");
}

fn check(
    compiler: &Path,
    args: &[OsString],
    package: Option<&str>,
) -> Result<Option<CheckStatus>, CommandError> {
    let options = super::unit::UnitOptions::parse(args).map_err(settings)?;
    if !options.is_check() {
        return Ok(None);
    }
    let (root, project) = Project::load().map_err(settings)?;
    if !options.named(package, &project.package, &project.target) {
        return Ok(None);
    }
    let reviewed = read_expectation(&root.join(project.expect))?;
    require_same(
        "package",
        reviewed.package().to_string(),
        project.package.to_string(),
    )?;
    require_same(
        "target",
        describe_target(reviewed.target()),
        describe_target(&project.target),
    )?;
    let mut selection = Selection::automatic(&root, &reviewed);
    let output = options
        .output
        .as_deref()
        .ok_or_else(|| settings("missing --out-dir"))?;
    selection.profile = dependencies::profile(output).map_err(settings)?;
    let session = Session::open_for(&selection, Some(compiler))?;
    let source = options
        .source
        .as_deref()
        .ok_or_else(|| settings("missing compiler input"))?;
    if source.canonicalize().map_err(settings)?
        != session
            .unit
            .cargo_target
            .src_path
            .as_std_path()
            .canonicalize()
            .map_err(settings)?
    {
        // an example and a binary can share both their crate name and their crate type
        return Ok(None);
    }
    if !options.selects(package, &project.package, &project.target) {
        return Err(settings("unrecognized crate type for the reviewed target"));
    }
    if let Some(target) = options.target()
        && target != session.toolchain.pin.host.as_str()
    {
        return Err(settings("only the compiler host can be checked"));
    }
    let report = judge(&session, &reviewed, Some(&options))?;
    if !matches!(report, CheckReport::Complete { .. }) {
        return Err(settings(summary::describe(&report)));
    }
    // keep the run directory alive until rustc has recorded the dependency
    let status = session
        .toolchain
        .diagnostic_driver(&session.run.path("report.json"))
        .args(args)
        .status()
        .map_err(settings)?;
    Ok(Some(
        if status.success() && CheckStatus::from(&report) == CheckStatus::Pass {
            CheckStatus::Pass
        } else {
            CheckStatus::Findings
        },
    ))
}
