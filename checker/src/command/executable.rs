//! One finished executable, whose stack limits and `no_panic` are judged in exactly its bytes
//!
//! Values that must be finished are judged in its sources, by the same check as in `check`. It runs
//! first and on its own, because its compiler settings would change the shipped code

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    slice,
};

use super::{
    CheckStatus, CommandError, SelectionError,
    analysis::{AnalysisError, CargoBuild, Compiled, SourceBuild, at, read_report},
    arguments::{BuildArguments, TargetSelector, VerifyArguments},
    batch::{self, Entry, label},
    compare, describe_features, environment, foreign_features, output,
    process::Deadline,
    read_expectation, record_failure,
    run_directory::RunDirectory,
    selection::{ExecutablePlan, SelectedUnit, parse_features},
    summary,
    toolchain::Toolchain,
    write_error, write_result,
};
use crate::{
    machine::{
        BuildReport, ExecutableReport, ExecutableVerdict, MACHINE_REQUEST_ENV, MachineRequest,
        SourceCheck, TargetIdentity, TargetMismatch, UnitBuild, UnitRecord, UnitRequest,
    },
    policy::{Profile, ProfileName, TargetKind},
    report::{DriverRequest, DriverTask, Obligations, ProgramPart, ReportSchema},
};

/// Bytes of the linked file and the records of everything in it
struct Linked {
    bytes: Vec<u8>,
    records: Vec<UnitRecord>,
}

pub(super) fn build(arguments: &BuildArguments) -> Result<CheckStatus, CommandError> {
    let json = &arguments.json;
    // if this process is killed, an older result must not look like the result of this run
    output::discard(json).map_err(write_error(json))?;
    let report = judge(arguments).map_err(|error| record_failure(json, error))?;
    if let Err(error) = write_result(json, &report) {
        // a file without its report must not look like a judged one
        if let BuildReport::Complete { report, .. } = &report {
            let _ = output::discard(&report.path);
        }
        return Err(error);
    }
    super::print_error(&summary::describe_executable(&report));

    Ok(match &report {
        BuildReport::Complete { report, .. } => status(report),
        BuildReport::InventoryMismatch { .. } => CheckStatus::ToolFailure,
    })
}

pub(super) fn verify(arguments: &VerifyArguments) -> Result<CheckStatus, CommandError> {
    let read = |path: &Path| {
        fs::read(path).map_err(|source| CommandError::ReadEvidence {
            path: path.to_owned(),
            source,
        })
    };
    let bytes = read(&arguments.artifact)?;
    let content = read(&arguments.report)?;
    let invalid = |source| CommandError::InvalidReport {
        path: arguments.report.clone(),
        source,
    };
    let BuildReport::Complete { report, .. } = serde_json::from_slice(&content).map_err(invalid)?
    else {
        return Err(invalid(serde::de::Error::custom(
            "the contracts differed from the reviewed ones, so nothing was judged",
        )));
    };
    report.verify(&bytes)?;
    super::print_error(&summary::describe_verified(&report, &arguments.artifact));

    Ok(status(&report))
}

fn status(report: &ExecutableReport) -> CheckStatus {
    match report.verdict() {
        ExecutableVerdict::Pass | ExecutableVerdict::Conditional => CheckStatus::Pass,
        ExecutableVerdict::Fail => CheckStatus::Findings,
    }
}

fn judge(arguments: &BuildArguments) -> Result<BuildReport, CommandError> {
    let reviewed = read_expectation(&arguments.expect, batch::parse_any)?;
    let environment = environment::CargoEnvironment::current();
    environment.reject_wrappers()?;
    let deadline = Deadline::after(arguments.timeout);
    let run = RunDirectory::create(&environment)?;
    let toolchain = Toolchain::discover(&run, deadline, None, environment)?;
    let plan = ExecutablePlan::resolve(arguments, &toolchain, &run, deadline)?;
    let path = destination(&plan.target_directory, arguments);
    if let Some(option) = arguments.replaced_by_program(&path) {
        return Err(CommandError::ProgramReplacesFile { option, path });
    }
    // an earlier program must not look like the result of a run that fails
    output::discard(&path).map_err(write_error(&path))?;

    let checks = check_sources(arguments, &plan, &toolchain, &run, deadline)?;
    let Linked { bytes, records } = link(arguments, &plan, checks, &toolchain, &run, deadline)?;
    if let Some(targets) = differences(&reviewed, &records)? {
        return Ok(BuildReport::InventoryMismatch {
            schema: ReportSchema,
            targets,
        });
    }
    let report =
        ExecutableReport::judge(&bytes, &records, path.clone(), arguments.profile.clone())?;
    if report.stacks().next().is_none() && report.panics().next().is_none() {
        return Err(CommandError::NoExecutableClause(format!(
            "`{}` and the libraries of this workspace that are part of it",
            arguments.bin
        )));
    }
    output::replace_executable(&path, &bytes).map_err(write_error(&path))?;

    Ok(BuildReport::Complete {
        schema: ReportSchema,
        report: Box::new(report),
        not_built: not_built(&reviewed, &records),
    })
}

/// Keeps the judged program apart from the files that Cargo itself writes
fn destination(target_directory: &Path, arguments: &BuildArguments) -> PathBuf {
    let profile = if arguments.profile == ProfileName::from(Profile::Dev) {
        "debug"
    } else {
        arguments.profile.as_str()
    };

    target_directory
        .join("bloodlust")
        .join(profile)
        .join(arguments.bin.as_str())
}

/// Runs the check of the sources for every crate that Cargo needs for the executable
///
/// The result is in the order of the units and has nothing for a crate that Cargo left out
fn check_sources(
    arguments: &BuildArguments,
    executable: &ExecutablePlan,
    toolchain: &Toolchain,
    resolved: &RunDirectory,
    deadline: Deadline,
) -> Result<Vec<Option<SourceCheck>>, CommandError> {
    // both steps write files with the same names
    let run = RunDirectory::create(&toolchain.environment)?;
    let metadata = run.metadata();
    fs::copy(resolved.metadata(), &metadata).map_err(at(&metadata))?;
    let plan = &executable.plan;
    let requests = plan
        .units
        .iter()
        .enumerate()
        .map(|(index, unit)| DriverRequest {
            run_id: run.id().clone(),
            report_path: run.path(&format!("report-{index}.json")),
            package: unit.package.clone(),
            target: unit.target.clone(),
            host: toolchain.pin.host.clone(),
            // nobody reads this field here, and Cargo gets the real name below
            profile: Profile::Release,
            task: DriverTask::Check {
                must_finish: unit.must_finish.clone(),
                can_receive_duty: unit.can_receive_duty,
                program_part: Some(ProgramPart {
                    directory: unit.directory.clone(),
                    sources_path: run.path(&format!("sources-{index}.json")),
                }),
            },
        })
        .collect();
    let check = SourceBuild {
        manifest_path: &arguments.manifest_path,
        packages: Some(slice::from_ref(&executable.executable)),
        targets: &BTreeSet::from([TargetSelector::Bin(arguments.bin.clone())]),
        features: &arguments.features,
        profile: arguments.profile.as_str(),
        outer: None,
    };
    let (compiled, requests) = check.run(requests, plan, toolchain, &run, deadline)?;
    let checks = requests
        .into_iter()
        .zip(&plan.units)
        .enumerate()
        .map(|(index, (request, unit))| {
            let Some(artifact) = compiled.artifact(unit, &request.report_path)? else {
                return Ok(None);
            };
            let path = run.path(&format!("sources-{index}.json"));
            let sources = fs::read(&path).map_err(at(&path))?;
            let sources = serde_json::from_slice(&sources).map_err(AnalysisError::InvalidReport)?;
            let features = parse_features(artifact.features.clone())?;
            let report = read_report(request, features, toolchain)?;

            Ok(Some(SourceCheck {
                obligations: report.obligations().cloned(),
                sources,
            }))
        })
        .collect::<Result<_, AnalysisError>>()?;
    compiled.publish();

    Ok(checks)
}

/// Builds the executable and reads it together with its records, while no other run can change them
fn link(
    arguments: &BuildArguments,
    executable: &ExecutablePlan,
    checks: Vec<Option<SourceCheck>>,
    toolchain: &Toolchain,
    run: &RunDirectory,
    deadline: Deadline,
) -> Result<Linked, CommandError> {
    let plan = &executable.plan;
    let request = MachineRequest {
        records: run.path("records"),
        units: plan.units.iter().zip(checks).map(request).collect(),
    };
    let request_path = run.request();
    let content = serde_json::to_vec(&request).map_err(AnalysisError::Request)?;
    fs::create_dir(&request.records).map_err(at(&request.records))?;
    fs::write(&request_path, content).map_err(at(&request_path))?;

    let mut command = toolchain.cargo();
    command
        .args(["build", "--locked", "--manifest-path"])
        .arg(&arguments.manifest_path)
        // the full ID stays unambiguous when a dependency has the same name
        .args(["-p", &executable.executable.repr])
        // the driver recognizes host tools by the missing triple
        .args(["--target", toolchain.pin.host.as_str()])
        .args(["--config", "build.rustc-workspace-wrapper=\"\""])
        .args(["--profile", arguments.profile.as_str()])
        .env("CARGO_INCREMENTAL", "0")
        .env(MACHINE_REQUEST_ENV, &request_path);
    TargetSelector::Bin(arguments.bin.clone()).apply(&mut command);
    arguments.features.apply(&mut command);
    let build = CargoBuild {
        program: "cargo build",
        command,
        is_explicit: true,
    };
    let compiled = build.run(plan, toolchain, run, deadline, None)?;

    let mut bytes = None;
    let mut records = Vec::new();
    for (unit, requested) in plan.units.iter().zip(&request.units) {
        let path = request.record_path(requested);
        if let Some(record) = record(&compiled, unit, &path, toolchain, &mut bytes)? {
            if requested.source_check.is_none() {
                return Err(
                    AnalysisError::MissingReport(label(&unit.package, &unit.target)).into(),
                );
            }
            records.push(record);
        }
    }
    compiled.publish();

    Ok(Linked {
        bytes: bytes.ok_or_else(|| AnalysisError::ArtifactCount(0, arguments.bin.to_string()))?,
        records,
    })
}

fn request((unit, source_check): (&SelectedUnit, Option<SourceCheck>)) -> UnitRequest {
    UnitRequest {
        package: unit.package.clone(),
        target: unit.target.clone(),
        directory: unit.directory.clone(),
        source_check,
    }
}

/// Reads the record of a built unit, and the content of the executable
fn record(
    compiled: &Compiled<'_>,
    unit: &SelectedUnit,
    path: &Path,
    toolchain: &Toolchain,
    bytes: &mut Option<Vec<u8>>,
) -> Result<Option<UnitRecord>, CommandError> {
    let Some(artifact) = compiled.artifact(unit, path)? else {
        return Ok(None);
    };
    let name = label(&unit.package, &unit.target);
    let content = fs::read(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => AnalysisError::MissingReport(name.clone()),
        _ => at(path)(error),
    })?;
    let record: UnitRecord =
        serde_json::from_slice(&content).map_err(AnalysisError::InvalidReport)?;
    let UnitBuild {
        package,
        target,
        features,
        inputs,
        ..
    } = &record.build;
    let built = parse_features(artifact.features.clone()).map_err(SelectionError::Features)?;
    let facts = [
        ("target", name, label(package, target)),
        (
            "features",
            describe_features(&built),
            describe_features(features),
        ),
        (
            "compiler commit",
            toolchain.pin.commit.to_string(),
            inputs.compiler.to_string(),
        ),
    ];
    for (field, expected, found) in facts {
        if expected != found {
            return Err(AnalysisError::ForeignReport {
                field,
                expected,
                found,
            }
            .into());
        }
    }
    if unit.target.kind == TargetKind::Bin {
        let executable = artifact.executable.as_ref().ok_or_else(|| {
            AnalysisError::ArtifactCount(0, format!("the executable of {}", unit.package))
        })?;
        let executable = executable.as_std_path();
        *bytes = Some(fs::read(executable).map_err(at(executable))?);
    }

    Ok(Some(record))
}

/// Compares the contracts of every built target with the reviewed ones
///
/// The features of a library depend on the packages that Cargo builds together, so a reviewed list
/// from another selection can differ. Its contracts still have to be the same
fn differences(
    reviewed: &[Entry],
    records: &[UnitRecord],
) -> Result<Option<Vec<TargetMismatch>>, CommandError> {
    let mut targets = Vec::new();
    for UnitRecord { build, .. } in records {
        let entry = reviewed
            .iter()
            .find(|entry| entry.identity() == (&build.package, &build.target));
        let Some(entry) = entry else {
            if build.contracts.is_empty() && build.obligations.is_none() {
                continue;
            }
            return Err(CommandError::Coverage(format!(
                "missing {}. The file has to list every library of this workspace with contracts or values that must be finished that Cargo builds for the executable, also when the program does not use it",
                label(&build.package, &build.target)
            )));
        };
        if build.target.kind == TargetKind::Bin && *entry.features() != build.features {
            return Err(foreign_features(
                entry.features(),
                describe_features(&build.features),
            ));
        }
        let Some(roots) = entry.roots() else {
            return Err(CommandError::Coverage(format!(
                "{} changed, run `review`",
                label(&build.package, &build.target)
            )));
        };
        let watch = build.obligations.as_ref().map(Obligations::watch);
        let found = build
            .contracts
            .iter()
            .map(|root| (&root.path, &root.contract));
        if let Some(mismatches) = compare(roots, found, entry.must_finish(), watch) {
            targets.push(TargetMismatch {
                package: build.package.clone(),
                target: build.target.clone(),
                mismatches,
            });
        }
    }

    Ok((!targets.is_empty()).then_some(targets))
}

/// One reviewed file can cover several executables, so these contracts belong to another one
fn not_built(reviewed: &[Entry], records: &[UnitRecord]) -> Vec<TargetIdentity> {
    let has_clause = |entry: &&Entry| {
        let mut roots = entry.roots().into_iter().flatten();
        roots.any(|root| root.contract.executable_clause().is_some())
    };
    let is_built = |entry: &Entry| {
        records
            .iter()
            .any(|record| (&record.build.package, &record.build.target) == entry.identity())
    };

    reviewed
        .iter()
        .filter(has_clause)
        .filter(|entry| !is_built(entry))
        .map(|entry| {
            let (package, target) = entry.identity();
            TargetIdentity {
                package: package.clone(),
                target: target.clone(),
            }
        })
        .collect()
}
