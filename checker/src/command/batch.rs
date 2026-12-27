//! One reviewed entry and one named outcome for each target of a shared build

use serde::{Deserialize, Serialize};

use super::{
    CheckArguments, CheckStatus, CommandError, SelectionError, Session, describe_features,
    describe_target, encode, failure, inventory, print_error, read_expectation, reconcile,
    selection::{ContractAccess, UnsupportedLibrary},
    summary, write_result,
};
use crate::{
    policy::{ExpectationFile, FeatureSet, PackageName, Target},
    report::{CheckReport, DriverReport, ReportSchema, Verdict},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    targets: Vec<Entry>,
}

impl Inventory {
    fn take(&mut self, package: &PackageName, target: &Target) -> Result<Entry, CommandError> {
        let index = self
            .targets
            .iter()
            .position(|entry| entry.identity() == (package, target))
            .ok_or_else(|| CommandError::Coverage(format!("missing {}", label(package, target))))?;
        Ok(self.targets.swap_remove(index))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Entry {
    Reviewed(ExpectationFile),
    Unjudged(UnjudgedTarget),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnjudgedTarget {
    package: PackageName,
    target: Target,
    features: FeatureSet,
    roots: UnjudgedRoots,
}

/// An empty list records an observed absence. Null says the checker could not look
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum UnjudgedRoots {
    Empty([(); 0]),
    Unknown(()),
}

impl Entry {
    fn identity(&self) -> (&PackageName, &Target) {
        match self {
            Self::Reviewed(file) => (file.package(), file.target()),
            Self::Unjudged(entry) => (&entry.package, &entry.target),
        }
    }

    fn result(&self, outcome: Outcome) -> TargetResult<'_> {
        let (package, target) = self.identity();
        TargetResult {
            package,
            target,
            outcome,
        }
    }

    fn judge(&self, report: DriverReport) -> Outcome {
        let features = match self {
            Self::Reviewed(file) => file.features(),
            Self::Unjudged(entry) => &entry.features,
        };
        if features != &report.build().features {
            return Outcome::failure(CommandError::ForeignExpectation {
                field: "features",
                reviewed: describe_features(features),
                selected: describe_features(&report.build().features),
            });
        }
        let roots = match self {
            Self::Reviewed(file) => file.roots(),
            Self::Unjudged(entry) => match entry.roots {
                UnjudgedRoots::Unknown(()) => return self.changed(),
                UnjudgedRoots::Empty([]) if report.roots().is_empty() => {
                    return Outcome::NoContracts;
                }
                UnjudgedRoots::Empty([]) => &[],
            },
        };
        Outcome::Report(Box::new(reconcile(roots, report)))
    }

    fn uninspected(&self, library: &UnsupportedLibrary) -> Outcome {
        match library.contracts {
            ContractAccess::Possible => {
                Outcome::failure(SelectionError::UnsupportedLibrary(library.package.clone()).into())
            }
            ContractAccess::Absent => match self {
                Self::Unjudged(entry)
                    if matches!(entry.roots, UnjudgedRoots::Empty([]))
                        && entry.features == library.features =>
                {
                    Outcome::NoContracts
                }
                _ => self.changed(),
            },
        }
    }

    fn changed(&self) -> Outcome {
        let (package, target) = self.identity();
        Outcome::failure(CommandError::Coverage(format!(
            "{} changed, run `inventory` and review it again",
            label(package, target)
        )))
    }
}

fn label(package: &PackageName, target: &Target) -> String {
    format!("package `{package}`, {}", describe_target(target))
}

pub(super) fn list(
    reports: &[DriverReport],
    unsupported_libraries: Vec<UnsupportedLibrary>,
) -> Result<Vec<u8>, CommandError> {
    let mut targets = Vec::new();
    for report in reports {
        let build = report.build();
        if report.roots().is_empty() {
            targets.push(Entry::Unjudged(UnjudgedTarget {
                package: build.package.clone(),
                target: build.target.clone(),
                features: build.features.clone(),
                roots: UnjudgedRoots::Empty([]),
            }));
        } else {
            targets.push(Entry::Reviewed(inventory(report)?));
        }
    }
    for library in unsupported_libraries {
        targets.push(Entry::Unjudged(UnjudgedTarget {
            package: library.package,
            target: library.target,
            features: library.features,
            roots: match library.contracts {
                ContractAccess::Absent => UnjudgedRoots::Empty([]),
                ContractAccess::Possible => UnjudgedRoots::Unknown(()),
            },
        }));
    }
    for entry in &targets {
        if let Entry::Unjudged(entry) = entry {
            let reason = match entry.roots {
                UnjudgedRoots::Empty([]) => "has no contracts",
                UnjudgedRoots::Unknown(()) => "may have contracts in an unsupported crate type",
            };
            print_error(&format!(
                "{} {reason}\n",
                label(&entry.package, &entry.target)
            ));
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
    fn failure(error: CommandError) -> Self {
        Self::Report(Box::new(failure(&error)))
    }
}

#[derive(Default)]
struct Totals {
    judged: usize,
    empty: usize,
    errors: usize,
    passed: usize,
    failed: usize,
}

impl Totals {
    fn record(&mut self, result: &TargetResult<'_>) {
        let name = label(result.package, result.target);
        let Outcome::Report(report) = &result.outcome else {
            self.empty += 1;
            print_error(&format!("{name} has no contracts, not judged\n"));
            return;
        };
        match report.as_ref() {
            CheckReport::Complete { report, .. } => {
                self.judged += 1;
                for root in report.roots() {
                    match root.verdict() {
                        Verdict::Pass => self.passed += 1,
                        Verdict::Fail => self.failed += 1,
                    }
                }
            }
            CheckReport::InventoryMismatch { .. } => self.errors += 1,
            CheckReport::ToolFailure { message, .. } => {
                self.errors += 1;
                print_error(&format!("{name}: {message}\n"));
                return;
            }
        }
        print_error(&summary::describe(report));
    }

    fn finish(self) -> CheckStatus {
        let Self {
            judged,
            empty,
            errors,
            passed,
            failed,
        } = self;
        let contracts = if passed + failed == 0 {
            "no contracts were judged".to_owned()
        } else {
            format!("contracts passed {passed}, failed {failed}")
        };
        print_error(&format!(
            "total: targets judged {judged}, without contracts {empty}, with errors {errors}, {contracts}\n"
        ));
        if errors > 0 || passed + failed == 0 {
            CheckStatus::ToolFailure
        } else if failed > 0 {
            CheckStatus::Findings
        } else {
            CheckStatus::Pass
        }
    }
}

pub(super) fn check(arguments: &CheckArguments) -> Result<CheckStatus, CommandError> {
    let mut reviewed: Inventory = read_expectation(&arguments.expect)?;
    let session = Session::open(&arguments.selection)?;
    let plan = &session.plan;
    let ordered = plan
        .units
        .iter()
        .map(|unit| reviewed.take(&unit.package, &unit.target))
        .collect::<Result<Vec<_>, _>>()?;
    let unsupported = plan
        .unsupported
        .iter()
        .map(|unit| reviewed.take(&unit.package, &unit.target))
        .collect::<Result<Vec<_>, _>>()?;
    if !reviewed.targets.is_empty() {
        return Err(CommandError::Coverage(
            "unexpected or duplicate target".into(),
        ));
    }

    // a failed shared build cannot establish that any of its reports are complete
    let targets = match session.analyze() {
        Ok(reports) => {
            let judged = ordered
                .iter()
                .zip(reports)
                .map(|(entry, report)| entry.result(entry.judge(report)));
            let others = unsupported
                .iter()
                .zip(&plan.unsupported)
                .map(|(entry, library)| entry.result(entry.uninspected(library)));
            judged.chain(others).collect()
        }
        Err(error) => {
            let report = failure(&error.into());
            ordered
                .iter()
                .chain(&unsupported)
                .map(|entry| entry.result(Outcome::Report(Box::new(report.clone()))))
                .collect()
        }
    };
    let results = Results {
        schema: ReportSchema,
        targets,
    };
    write_result(&arguments.json, &results)?;
    let mut totals = Totals::default();
    for target in &results.targets {
        totals.record(target);
    }
    Ok(totals.finish())
}
