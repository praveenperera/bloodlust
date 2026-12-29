//! Cargo has no hook for fresh dependencies, so each selected check starts a verified analysis

mod dependencies;
pub(super) use dependencies::compare;
mod project;

use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fmt::Display,
    fs::File,
    io::BufReader,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

use cargo_metadata::{Message, diagnostic::DiagnosticLevel};
use project::Project;
pub(super) use project::{disable, enable, wrapper_path};

use super::{
    CheckStatus, CommandError, Selection, Session,
    arguments::{DEFAULT_TIMEOUT, FeatureSelection, Packages, TargetSelector},
    describe_target, judge, read_expectation, require_same,
    run_directory::RunDirectory,
    selection::Linked,
    summary,
    unit::UnitOptions,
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
            packages: Packages::Named([reviewed.package().clone()].into()),
            targets: [match target.kind {
                TargetKind::Lib => TargetSelector::Lib,
                TargetKind::Bin => TargetSelector::Bin(target.name.clone()),
            }]
            .into(),
            profile: Profile::Dev,
            features: FeatureSelection::Listed {
                default: false,
                features: reviewed.features().clone(),
            },
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

/// Only the original compiler and the comparison of unit inputs use these values
struct UnitEnvironment(BTreeMap<OsString, OsString>);

impl UnitEnvironment {
    fn get(&self, name: &str) -> Option<&OsStr> {
        self.0.get(OsStr::new(name)).map(OsString::as_os_str)
    }
}

pub(super) struct OuterUnit {
    pub(super) options: UnitOptions,
    environment: UnitEnvironment,
}

pub(super) fn wrap(compiler: PathBuf, args: Vec<OsString>) -> Result<CheckStatus, CommandError> {
    let mut original = Command::new(&compiler);
    original.args(&args);
    if env::var_os("CARGO_PKG_NAME").is_none() {
        return Err(settings(original.exec()));
    }
    match check(&mut original, &args) {
        Ok(Some(status)) => Ok(status),
        Ok(None) => Err(settings(original.exec())),
        Err(error) => Ok(failure(&mut original, &error, None)),
    }
}

fn failure(
    original: &mut Command,
    error: &CommandError,
    run: Option<&RunDirectory>,
) -> CheckStatus {
    // prefer the ordinary compiler's diagnostics. Some constants are evaluated only
    // when walking a concrete function, so rustc can succeed after the walk failed
    match original.status() {
        Ok(status) if status.success() => {
            if let Some(run) = run {
                replay_errors(run);
            }
        }
        Ok(_) => {}
        Err(error) => diagnostic(&format!("cannot start rustc: {error}")),
    }
    diagnostic(&format!("Bloodlust: {}", super::explain(error)));
    CheckStatus::ToolFailure
}

fn replay_errors(run: &RunDirectory) {
    let Ok(file) = File::open(run.path("messages.jsonl")) else {
        return;
    };
    for event in Message::parse_stream(BufReader::new(file)) {
        if let Ok(Message::CompilerMessage(event)) = event
            && matches!(
                event.message.level,
                DiagnosticLevel::Error | DiagnosticLevel::Ice
            )
        {
            let mut message = serde_json::json!(event.message);
            message["$message_type"] = "diagnostic".into();
            eprintln!("{message}");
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

fn check(original: &mut Command, args: &[OsString]) -> Result<Option<CheckStatus>, CommandError> {
    let options = UnitOptions::parse(args).map_err(settings)?;
    if !options.is_check() {
        return Ok(None);
    }
    let (root, project) = Project::load().map_err(settings)?;
    // a script can change CARGO_PKG_NAME. Only the compiler input can rule out a namesake
    if !options.has_crate_name(&project.target) {
        return Ok(None);
    }
    let outer = OuterUnit {
        options,
        environment: UnitEnvironment(env::vars_os().collect()),
    };
    let options = &outer.options;
    let package = outer
        .environment
        .get("CARGO_PKG_NAME")
        .and_then(OsStr::to_str);
    let source = options
        .source
        .as_deref()
        .ok_or_else(|| settings("missing compiler input"))?;
    // probes inherit the package name but Cargo only sets CARGO_CRATE_NAME on
    // actual units. Resolve those again below in case the target moved
    if let Some(known) = &project.source
        && std::path::absolute(source).map_err(settings)? != *known
        && outer.environment.get("CARGO_CRATE_NAME").is_none()
    {
        return Ok(None);
    }
    let reviewed = read_expectation(&root.join(project.expect), ExpectationFile::parse)?;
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
    let linked = if options.harness() {
        Linked::Harness
    } else {
        Linked::Normal
    };
    let session = Session::open_for(&selection, Some(Path::new(original.get_program())), linked)?;
    if source.canonicalize().map_err(settings)?
        != session.plan.units[0]
            .cargo_target
            .src_path
            .as_std_path()
            .canonicalize()
            .map_err(settings)?
    {
        // an example and a binary can share both their crate name and their crate type
        return Ok(None);
    }
    if package != Some(project.package.as_str()) {
        return Err(settings(
            "CARGO_PKG_NAME differs from the reviewed package. Remove the conflicting rustc-env directive",
        ));
    }
    if !options.selects(package, &project.package, &project.target) {
        return Err(settings("unrecognized crate type for the reviewed target"));
    }
    if let Some(target) = options.target()
        && target != session.toolchain.pin.host.as_str()
    {
        return Err(settings("only the compiler host can be checked"));
    }
    let report = match judge(&session, &reviewed, Some(&outer)) {
        Ok(report) => report,
        Err(error) => return Ok(Some(failure(original, &error, Some(&session.run)))),
    };
    if !matches!(&report, CheckReport::Complete { report, .. } if report.verdict() != crate::report::Verdict::RunTimeOnly)
    {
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
