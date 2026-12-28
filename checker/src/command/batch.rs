//! One reviewed entry and one named outcome for each target of a shared build

use std::collections::BTreeSet;

use serde::{
    Deserialize, Serialize,
    de::{Error as _, IgnoredAny},
};
use serde_json::{Value, value::RawValue};

use super::{
    CheckArguments, CheckStatus, CommandError, SelectionError, Session, describe_features,
    describe_target, encode, failure, inventory, print_error, read_expectation, reconcile,
    selection::{ContractAccess, UnsupportedLibrary},
    summary::{self, Unjudged},
    write_result,
};
use crate::{
    policy::{
        ExpectationFile, ExpectationSchema, ExpectedRoot, FeatureSet, PackageName, Target,
        TargetKind, Watch,
    },
    report::{CheckReport, DriverReport, ObligationOutcome, Obligations, ReportSchema, Verdict},
};

#[derive(Serialize)]
struct Inventory {
    targets: Vec<Entry>,
}

/// Reads every entry of the `targets` array with `parse`
pub(super) fn parse_entries<T>(
    file: &[u8],
    parse: fn(&[u8]) -> serde_json::Result<T>,
) -> serde_json::Result<Vec<T>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire<'a> {
        #[serde(borrow)]
        targets: Vec<&'a RawValue>,
    }

    let wire: Wire<'_> = serde_json::from_slice(file)?;
    wire.targets
        .into_iter()
        .map(|raw| {
            let entry = raw.get().as_bytes();
            parse(entry).map_err(|error| entry_error(file, entry, parse, error))
        })
        .collect()
}

/// Reads a file for one target or for several, and refuses a second entry for the same target
pub(super) fn parse_any(file: &[u8]) -> serde_json::Result<Vec<Entry>> {
    #[derive(Deserialize)]
    struct Shape {
        targets: Option<IgnoredAny>,
    }

    let shape: Shape = serde_json::from_slice(file)?;
    let entries = if shape.targets.is_some() {
        parse_entries(file, Entry::parse)?
    } else {
        vec![Entry::parse(file)?]
    };
    let mut seen = BTreeSet::new();
    for (package, target) in entries.iter().map(Entry::identity) {
        if !seen.insert((package, target.kind == TargetKind::Bin, &target.name)) {
            let name = label(package, target);
            return Err(serde_json::Error::custom(format!(
                "{name} is listed more than once"
            )));
        }
    }

    Ok(entries)
}

impl Inventory {
    fn parse(file: &[u8]) -> serde_json::Result<Self> {
        let targets = parse_entries(file, Entry::parse)?;

        Ok(Self { targets })
    }

    fn take(&mut self, package: &PackageName, target: &Target) -> Result<Entry, CommandError> {
        let index = self
            .targets
            .iter()
            .position(|entry| entry.identity() == (package, target))
            .ok_or_else(|| CommandError::Coverage(format!("missing {}", label(package, target))))?;
        Ok(self.targets.swap_remove(index))
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Entry {
    Reviewed(ExpectationFile),
    Unjudged(UnjudgedTarget),
}

#[derive(Serialize)]
pub(super) struct UnjudgedTarget {
    pub(super) package: PackageName,
    pub(super) target: Target,
    pub(super) features: FeatureSet,
    pub(super) roots: UnjudgedRoots,
}

/// An empty list records an observed absence. Null says the checker could not look
#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum UnjudgedRoots {
    Empty([(); 0]),
    Unknown(()),
}

/// Reparse only the failed entry with its original line and column in the file
fn entry_error<T>(
    file: &[u8],
    entry: &[u8],
    parse: fn(&[u8]) -> serde_json::Result<T>,
    error: serde_json::Error,
) -> serde_json::Error {
    #[derive(Deserialize)]
    struct Identity {
        package: PackageName,
        target: Target,
    }

    // RawValue borrows the entry directly from file. Preserve newlines and byte columns
    let offset = entry.as_ptr().addr() - file.as_ptr().addr();
    let mut padded = file[..offset].to_vec();
    for byte in &mut padded {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
    padded.extend_from_slice(entry);
    let error = parse(&padded).err().unwrap_or(error);
    match serde_json::from_slice::<Identity>(entry) {
        Ok(id) => serde_json::Error::custom(format!("{}: {error}", label(&id.package, &id.target))),
        Err(_) => error,
    }
}

impl Entry {
    pub(super) fn parse(raw: &[u8]) -> serde_json::Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Shape {
            package: PackageName,
            target: Target,
            features: FeatureSet,
            #[serde(default, rename = "schema")]
            _schema: ExpectationSchema,
            roots: Value,
            must_finish: Option<IgnoredAny>,
        }

        // keep the original object so the single-target parser still sees duplicate fields
        let Shape {
            package,
            target,
            features,
            roots,
            must_finish,
            ..
        } = serde_json::from_slice(raw)?;
        if must_finish.is_some() {
            return serde_json::from_slice(raw).map(Self::Reviewed);
        }
        let roots = match roots {
            Value::Null => UnjudgedRoots::Unknown(()),
            Value::Array(roots) if roots.is_empty() => UnjudgedRoots::Empty([]),
            Value::Array(_) => return serde_json::from_slice(raw).map(Self::Reviewed),
            _ => {
                return Err(serde_json::Error::custom(
                    "expected a list of roots or null",
                ));
            }
        };
        Ok(Self::Unjudged(UnjudgedTarget {
            package,
            target,
            features,
            roots,
        }))
    }

    pub(super) fn identity(&self) -> (&PackageName, &Target) {
        match self {
            Self::Reviewed(file) => (file.package(), file.target()),
            Self::Unjudged(entry) => (&entry.package, &entry.target),
        }
    }

    pub(super) fn features(&self) -> &FeatureSet {
        match self {
            Self::Reviewed(file) => file.features(),
            Self::Unjudged(entry) => &entry.features,
        }
    }

    /// Returns the contracts, or nothing when the checker could not look for them
    pub(super) fn roots(&self) -> Option<&[ExpectedRoot]> {
        match self {
            Self::Reviewed(file) => Some(file.roots()),
            Self::Unjudged(entry) => match entry.roots {
                UnjudgedRoots::Empty([]) => Some(&[]),
                UnjudgedRoots::Unknown(()) => None,
            },
        }
    }

    /// Returns the values of the crate-wide check, which an entry without one cannot have
    pub(super) fn must_finish(&self) -> Option<&Watch> {
        match self {
            Self::Reviewed(file) => file.must_finish(),
            Self::Unjudged(_) => None,
        }
    }

    fn judge(&self, report: DriverReport) -> Outcome {
        let features = self.features();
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
                UnjudgedRoots::Empty([])
                    if report.roots().is_empty() && report.obligations().is_none() =>
                {
                    return Outcome::NoContracts;
                }
                UnjudgedRoots::Empty([]) => &[],
            },
        };
        Outcome::Report(Box::new(reconcile(roots, self.must_finish(), report)))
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
            "{} changed, run `review`",
            label(package, target)
        )))
    }
}

pub(super) fn label(package: &PackageName, target: &Target) -> String {
    format!("package `{package}`, {}", describe_target(target))
}

pub(super) fn list(
    reports: &[DriverReport],
    unsupported_libraries: Vec<UnsupportedLibrary>,
) -> Result<Vec<u8>, CommandError> {
    let mut targets = Vec::new();
    for report in reports {
        let build = report.build();
        if report.roots().is_empty() && report.obligations().is_none() {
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
struct Results {
    schema: ReportSchema,
    targets: Vec<TargetResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skipped: Vec<super::analysis::Skipped>,
}

#[derive(Serialize)]
struct TargetResult {
    package: PackageName,
    target: Target,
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
    /// Clauses that need a finished executable
    unjudged: Unjudged,
    crates_passed: usize,
    crates_failed: usize,
}

impl Totals {
    fn record(&mut self, result: &TargetResult) {
        let name = label(&result.package, &result.target);
        let Outcome::Report(report) = &result.outcome else {
            self.empty += 1;
            print_error(&format!("{name} has no contracts, not judged\n"));
            return;
        };
        // a target counts here when a check of it alone would judge it
        self.judged += usize::from(CheckStatus::from(report.as_ref()) != CheckStatus::ToolFailure);
        match report.as_ref() {
            CheckReport::Complete { report, .. } => {
                self.unjudged.add(report);
                for root in report.roots() {
                    match root.verdict() {
                        Verdict::RunTimeOnly => {}
                        Verdict::Pass => self.passed += 1,
                        Verdict::Fail => self.failed += 1,
                    }
                }
                match report.obligations().map(Obligations::outcome) {
                    Some(ObligationOutcome::Pass) => self.crates_passed += 1,
                    Some(ObligationOutcome::Fail) => self.crates_failed += 1,
                    Some(ObligationOutcome::NoOwner) | None => {}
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
            unjudged,
            crates_passed,
            crates_failed,
        } = self;
        let crates = crates_passed + crates_failed;
        let mut contracts = if passed + failed == 0 {
            "no contracts were judged".to_owned()
        } else {
            format!("contracts passed {passed}, failed {failed}")
        };
        if crates > 0 {
            contracts.push_str(&format!(
                ", crate-wide checks passed {crates_passed}, failed {crates_failed}"
            ));
        }
        let unjudged = if unjudged.is_empty() {
            String::new()
        } else {
            format!(". This covers the source only, {unjudged} not judged")
        };
        print_error(&format!(
            "total: targets judged {judged}, without contracts {empty}, with errors {errors}, {contracts}{unjudged}\n"
        ));
        if errors > 0 || passed + failed + crates == 0 {
            CheckStatus::ToolFailure
        } else if failed + crates_failed > 0 {
            CheckStatus::Findings
        } else {
            CheckStatus::Pass
        }
    }
}

pub(super) fn check(arguments: &CheckArguments) -> Result<CheckStatus, CommandError> {
    let mut reviewed = read_expectation(&arguments.expect, Inventory::parse)?;
    let session = Session::open(&arguments.selection)?;
    let plan = &session.plan;
    // a failed shared build cannot establish that any of its reports are complete
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    match session.analyze() {
        Ok(analysis) => {
            skipped = analysis.skipped;
            for binary in &skipped {
                if reviewed
                    .targets
                    .iter()
                    .any(|entry| entry.identity() == binary.identity())
                {
                    return Err(CommandError::Coverage(format!(
                        "unexpected entry, {}",
                        binary.describe()
                    )));
                }
            }
            for report in analysis.reports {
                let build = report.build();
                let entry = reviewed.take(&build.package, &build.target)?;
                targets.push(TargetResult {
                    package: build.package.clone(),
                    target: build.target.clone(),
                    outcome: entry.judge(report),
                });
            }
            for library in &plan.unsupported {
                let entry = reviewed.take(&library.package, &library.target)?;
                targets.push(TargetResult {
                    package: library.package.clone(),
                    target: library.target.clone(),
                    outcome: entry.uninspected(library),
                });
            }
            if let Some(extra) = reviewed.targets.first() {
                let (package, target) = extra.identity();
                return Err(CommandError::Coverage(format!(
                    "unexpected or duplicate target: {}",
                    label(package, target)
                )));
            }
        }
        Err(error) => {
            let report = failure(&error.into());
            let units = plan.units.iter().map(|unit| (&unit.package, &unit.target));
            let libraries = plan
                .unsupported
                .iter()
                .map(|lib| (&lib.package, &lib.target));
            for (package, target) in units.chain(libraries) {
                targets.push(TargetResult {
                    package: package.clone(),
                    target: target.clone(),
                    outcome: Outcome::Report(Box::new(report.clone())),
                });
            }
        }
    }
    let results = Results {
        schema: ReportSchema,
        targets,
        skipped,
    };
    write_result(&arguments.json, &results)?;
    let mut totals = Totals::default();
    for target in &results.targets {
        totals.record(target);
    }
    Ok(totals.finish())
}
