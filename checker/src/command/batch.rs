//! One reviewed entry and one named outcome for each target of a shared build

use serde::{Deserialize, Serialize};

use super::{
    CheckArguments, CheckStatus, CommandError, Session, describe_features, describe_target, encode,
    failure, inventory, print_error, read_expectation, reconcile, selection::SelectedUnit, summary,
    write_result,
};
use crate::{
    policy::{ExpectationFile, FeatureSet, PackageName, Target},
    report::{CheckReport, DriverReport, ReportSchema},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    targets: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Entry {
    Reviewed(ExpectationFile),
    Empty(EmptyTarget),
}

/// An explicit absence cannot be confused with an accidentally missing review
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyTarget {
    package: PackageName,
    target: Target,
    features: FeatureSet,
    roots: [(); 0],
}

impl Entry {
    fn matches(&self, unit: &SelectedUnit) -> bool {
        let (package, target) = match self {
            Self::Reviewed(file) => (file.package(), file.target()),
            Self::Empty(empty) => (&empty.package, &empty.target),
        };
        package == &unit.package && target == &unit.target
    }

    fn judge(&self, report: DriverReport) -> Outcome {
        let features = match self {
            Self::Reviewed(file) => file.features(),
            Self::Empty(empty) => &empty.features,
        };
        if features != &report.build().features {
            return Outcome::Report(Box::new(failure(&CommandError::ForeignExpectation {
                field: "features",
                reviewed: describe_features(features),
                selected: describe_features(&report.build().features),
            })));
        }
        let roots = match self {
            Self::Reviewed(file) => file.roots(),
            Self::Empty(_) if report.roots().is_empty() => {
                return Outcome::NoContracts;
            }
            Self::Empty(_) => &[],
        };
        Outcome::Report(Box::new(reconcile(roots, report)))
    }
}

fn label(package: &PackageName, target: &Target) -> String {
    format!("package `{package}`, {}", describe_target(target))
}

pub(super) fn list(reports: &[DriverReport]) -> Result<Vec<u8>, CommandError> {
    let mut targets = Vec::new();
    for report in reports {
        let build = report.build();
        if report.roots().is_empty() {
            print_error(&format!(
                "{} has no contracts\n",
                label(&build.package, &build.target)
            ));
            targets.push(Entry::Empty(EmptyTarget {
                package: build.package.clone(),
                target: build.target.clone(),
                features: build.features.clone(),
                roots: [],
            }));
        } else {
            targets.push(Entry::Reviewed(inventory(report)?));
        }
    }
    encode(&Inventory { targets })
}

#[derive(Serialize)]
struct Results<'a> {
    schema: ReportSchema,
    targets: Vec<TargetResult<'a>>,
}

#[derive(Serialize)]
struct TargetResult<'a> {
    package: &'a PackageName,
    target: &'a Target,
    outcome: Outcome,
}

#[derive(Serialize)]
#[serde(tag = "result", rename_all = "kebab-case")]
enum Outcome {
    NoContracts,
    #[serde(untagged)]
    Report(Box<CheckReport>),
}

impl Outcome {
    fn describe(&self, unit: &SelectedUnit) -> CheckStatus {
        let name = label(&unit.package, &unit.target);
        match self {
            Self::NoContracts => {
                print_error(&format!("{name} has no contracts, not judged\n"));
                CheckStatus::ToolFailure
            }
            Self::Report(report) => {
                if let CheckReport::ToolFailure { message, .. } = report.as_ref() {
                    print_error(&format!("{name}: {message}\n"));
                } else {
                    print_error(&summary::describe(report));
                }
                CheckStatus::from(report.as_ref())
            }
        }
    }
}

pub(super) fn check(arguments: &CheckArguments) -> Result<CheckStatus, CommandError> {
    let mut reviewed: Inventory = read_expectation(&arguments.expect)?;
    let session = Session::open(&arguments.selection)?;
    let mut ordered = Vec::new();
    for unit in &session.plan.units {
        let Some(index) = reviewed
            .targets
            .iter()
            .position(|entry| entry.matches(unit))
        else {
            return Err(CommandError::Coverage(format!(
                "missing {}",
                label(&unit.package, &unit.target)
            )));
        };
        ordered.push(reviewed.targets.swap_remove(index));
    }
    if !reviewed.targets.is_empty() {
        return Err(CommandError::Coverage(
            "unexpected or duplicate target".into(),
        ));
    }

    // a failed shared build cannot establish that any of its reports are complete
    let outcomes = match session.analyze() {
        Ok(reports) => ordered
            .iter()
            .zip(reports)
            .map(|(entry, report)| entry.judge(report))
            .collect::<Vec<_>>(),
        Err(error) => {
            let report = failure(&error.into());
            ordered
                .iter()
                .map(|_| Outcome::Report(Box::new(report.clone())))
                .collect()
        }
    };
    let mut targets = Vec::new();
    let mut status = CheckStatus::Pass;
    for (unit, outcome) in session.plan.units.iter().zip(outcomes) {
        let next = outcome.describe(unit);
        if next.code() > status.code() {
            status = next;
        }
        targets.push(TargetResult {
            package: &unit.package,
            target: &unit.target,
            outcome,
        });
    }
    write_result(
        &arguments.json,
        &Results {
            schema: ReportSchema,
            targets,
        },
    )?;
    Ok(status)
}
