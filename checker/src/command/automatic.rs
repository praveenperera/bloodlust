//! Cargo has no hook for fresh dependencies, so each selected check starts a verified analysis

mod project;

use std::{
    env,
    ffi::OsString,
    fmt::Display,
    fs,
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

/// Cargo also uses response files when a command line exceeds the system limit
fn expand(args: &[OsString]) -> Result<Vec<String>, CommandError> {
    let mut expanded = Vec::new();
    for arg in args {
        let arg = arg
            .to_str()
            .ok_or_else(|| settings("invalid UTF-8 in compiler arguments"))?;
        if let Some(file) = arg.strip_prefix('@') {
            expanded.extend(
                fs::read_to_string(file)
                    .map_err(settings)?
                    .lines()
                    .map(str::to_owned),
            );
        } else {
            expanded.push(arg.to_owned());
        }
    }
    Ok(expanded)
}

fn option<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(index, arg)| {
        if arg == flag {
            args.get(index + 1).map(String::as_str)
        } else {
            arg.strip_prefix(flag)?.strip_prefix('=')
        }
    })
}

pub(super) fn wrap(compiler: PathBuf, args: Vec<OsString>) -> Result<CheckStatus, CommandError> {
    let forward = || Err(settings(Command::new(&compiler).args(&args).exec()));
    if env::var_os("CARGO_PKG_NAME").is_none() {
        return forward();
    }
    let options = expand(&args)?;
    let output = option(&options, "--emit")
        .unwrap_or_default()
        .split(',')
        .collect::<Vec<_>>();
    if output.contains(&"link")
        || !output.contains(&"metadata")
        || options.iter().any(|arg| arg == "--test")
    {
        return forward();
    }

    let (root, project) = Project::load().map_err(settings)?;
    let kind = option(&options, "--crate-type");
    if env::var("CARGO_PKG_NAME").as_deref() != Ok(project.package.as_str())
        || option(&options, "--crate-name") != Some(&project.target.name.as_str().replace('-', "_"))
        || !matches!(
            (project.target.kind, kind),
            (TargetKind::Lib, Some("lib" | "rlib")) | (TargetKind::Bin, Some("bin"))
        )
    {
        return forward();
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
    // Cargo does not pass the profile name directly to rustc. Recognize both reviewed layouts
    let output_dir = option(&options, "--out-dir").ok_or_else(|| settings("missing --out-dir"))?;
    let profile = Path::new(output_dir)
        .ancestors()
        .find(|dir| dir.ends_with("build") || dir.ends_with("deps"))
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    selection.profile = match profile {
        Some("debug") => Profile::Dev,
        Some("release") => Profile::Release,
        _ => return Err(settings("use cargo check with the dev or release profile")),
    };
    let session = Session::open_for(&selection, Some(&compiler))?;
    if let Some(target) = option(&options, "--target")
        && target != session.toolchain.pin.host.as_str()
    {
        return Err(settings("only the compiler host can be checked"));
    }
    let report = judge(&session, &reviewed)?;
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
    if status.success() && CheckStatus::from(&report) == CheckStatus::Pass {
        Ok(CheckStatus::Pass)
    } else {
        Ok(CheckStatus::Findings)
    }
}
