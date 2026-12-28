//! Difference between the reviewed contracts and those in the source, and its acceptance
//!
//! Nothing is judged here. The command shows what a person approves by accepting

use std::{
    collections::BTreeMap,
    fmt::{self, Write},
    fs,
};

use serde::{Deserialize, Deserializer, de::Error as _};

use super::{
    CheckStatus, CommandError,
    arguments::ReviewArguments,
    batch::{Entry, UnjudgedRoots, UnjudgedTarget, label, parse_entries},
    describe_features, describe_target, list_contracts,
    obligations::describe_watch,
    output, print_error, print_output, read_expectation, require_same,
    summary::describe_contract,
    write_error,
};
use crate::policy::{
    AllocationPolicy, Contract, EXPECTATION_SCHEMA, ExpectationFile, ExpectedRoot, FeatureSet,
    PackageName, RootPath, ServiceSet, Target, Watch,
};

pub(super) fn run(arguments: &ReviewArguments) -> Result<CheckStatus, CommandError> {
    let ReviewArguments {
        selection,
        expect,
        accept,
    } = arguments;
    let is_batch = selection.is_batch();
    // a missing or broken file is an error before the build, never a reason to approve everything
    let reviewed = read_expectation(expect, |file| parse(file, is_batch))?;
    let (content, _) = list_contracts(selection)?;
    let found = parse(&content, is_batch).map_err(CommandError::Encode)?;
    if !is_batch {
        require_same_target(&reviewed[0].entry, &found[0].entry)?;
    }

    let mut text = String::new();
    // writing to a string cannot fail
    let differences = write_review(&mut text, &reviewed, &found).unwrap_or(usize::MAX);
    print_output(text.as_bytes())?;
    if differences == 0 {
        print_error("bloodlust: the expectation file lists exactly these contracts\n");
        return Ok(CheckStatus::Pass);
    }

    let file = expect.display();
    if !accept {
        print_error(&format!(
            "bloodlust: nothing was judged and `{file}` is unchanged. Review the difference, then add `--accept` to write it\n"
        ));
        return Ok(CheckStatus::ToolFailure);
    }
    // replacing a link would leave the file behind it with the old contracts
    let target = fs::canonicalize(expect).map_err(write_error(expect))?;
    output::replace(&target, &content).map_err(write_error(expect))?;
    print_error(&format!(
        "bloodlust: nothing was judged. Wrote `{file}`, run `check` next\n"
    ));

    Ok(CheckStatus::Pass)
}

/// One file for another target than the selected one is a mistake, not a difference
fn require_same_target(reviewed: &Entry, found: &Entry) -> Result<(), CommandError> {
    let [reviewed, found] = [reviewed.identity(), found.identity()];

    require_same("package", reviewed.0.to_string(), found.0.to_string())?;
    require_same(
        "target",
        describe_target(reviewed.1),
        describe_target(found.1),
    )
}

/// Entry of an expectation file in the current format or in the first one
struct Listed {
    entry: Entry,
    is_first_schema: bool,
}

/// Returns at least one entry, and each target once
fn parse(file: &[u8], is_batch: bool) -> serde_json::Result<Vec<Listed>> {
    if !is_batch {
        return Ok(vec![Listed::parse(file)?]);
    }

    let entries = parse_entries(file, Listed::parse)?;
    for (index, listed) in entries.iter().enumerate() {
        let identity = listed.entry.identity();
        let is_repeated = entries[..index]
            .iter()
            .any(|earlier| earlier.entry.identity() == identity);
        if is_repeated {
            let name = label(identity.0, identity.1);
            return Err(serde_json::Error::custom(format!(
                "{name} is listed more than once"
            )));
        }
    }

    Ok(entries)
}

const FIRST_SCHEMA: u32 = 1;

/// Entry of version 0.3 and earlier, which kept each clause in a field of its own
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FirstEntry {
    #[serde(rename = "schema")]
    _schema: u32,
    package: PackageName,
    target: Target,
    features: FeatureSet,
    // a missing field must not read as null, which has a meaning here
    #[serde(deserialize_with = "Option::deserialize")]
    roots: Option<Vec<FirstRoot>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FirstRoot {
    path: RootPath,
    effects: ServiceSet,
    allocation: AllocationPolicy,
    #[serde(default, deserialize_with = "copy_limit")]
    copies: Option<u64>,
    #[serde(default)]
    steps: bool,
}

/// Reads a field that is present, where null was never a limit
fn copy_limit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(deserializer).map(Some)
}

impl Listed {
    fn parse(entry: &[u8]) -> serde_json::Result<Self> {
        #[derive(Deserialize)]
        struct Version {
            schema: Option<u32>,
        }

        let Version { schema } = serde_json::from_slice(entry)?;
        if schema == Some(FIRST_SCHEMA) {
            let entry = serde_json::from_slice::<FirstEntry>(entry)?.upgrade()?;
            Ok(Self {
                entry,
                is_first_schema: true,
            })
        } else {
            Ok(Self {
                entry: Entry::parse(entry)?,
                is_first_schema: false,
            })
        }
    }
}

impl FirstEntry {
    fn upgrade(self) -> serde_json::Result<Entry> {
        let Self {
            package,
            target,
            features,
            roots,
            ..
        } = self;
        let unjudged = |package, target, features, roots| {
            Entry::Unjudged(UnjudgedTarget {
                package,
                target,
                features,
                roots,
            })
        };
        let roots = match roots {
            None => {
                return Ok(unjudged(
                    package,
                    target,
                    features,
                    UnjudgedRoots::Unknown(()),
                ));
            }
            Some(roots) if roots.is_empty() => {
                return Ok(unjudged(
                    package,
                    target,
                    features,
                    UnjudgedRoots::Empty([]),
                ));
            }
            Some(roots) => roots,
        };
        let roots = roots
            .into_iter()
            .map(|root| ExpectedRoot {
                path: root.path,
                contract: Contract {
                    conditions: Default::default(),
                    effects: root.effects,
                    allocation: root.allocation,
                    copies: root.copies,
                    steps: root.steps,
                    // the first format had none of these clauses
                    no_block: false,
                    deterministic: false,
                    stack: None,
                    no_panic: false,
                },
            })
            .collect();

        // the first format had no crate-wide check either
        ExpectationFile::new(package, target, features, roots, None)
            .map(Entry::Reviewed)
            .map_err(serde_json::Error::custom)
    }
}

/// Writes every difference and returns their number
fn write_review(
    out: &mut String,
    reviewed: &[Listed],
    found: &[Listed],
) -> Result<usize, fmt::Error> {
    let mut differences = 0;
    for new in found {
        let (package, target) = new.entry.identity();
        let old = reviewed
            .iter()
            .find(|old| old.entry.identity() == (package, target));
        let name = label(package, target);
        differences += match old {
            Some(old) => {
                writeln!(out, "{name}")?;
                write_target(out, old, &new.entry)?
            }
            None => {
                writeln!(
                    out,
                    "+ {name}, features {}",
                    describe_features(new.entry.features())
                )?;
                1 + write_watch(out, None, new.entry.must_finish())?
                    + write_contracts(out, Some(&[]), new.entry.roots())?
            }
        };
    }
    for old in reviewed {
        let identity = old.entry.identity();
        if !found.iter().any(|new| new.entry.identity() == identity) {
            writeln!(out, "- {}", label(identity.0, identity.1))?;
            differences += 1
                + write_watch(out, old.entry.must_finish(), None)?
                + write_contracts(out, old.entry.roots(), Some(&[]))?;
        }
    }

    Ok(differences)
}

fn write_target(out: &mut String, old: &Listed, new: &Entry) -> Result<usize, fmt::Error> {
    let mut differences = 0;
    if old.is_first_schema {
        writeln!(
            out,
            "  format: schema {FIRST_SCHEMA} becomes schema {EXPECTATION_SCHEMA}"
        )?;
        differences += 1;
    }
    if old.entry.features() != new.features() {
        writeln!(
            out,
            "  features: {} becomes {}",
            describe_features(old.entry.features()),
            describe_features(new.features())
        )?;
        differences += 1;
    }

    Ok(differences
        + write_watch(out, old.entry.must_finish(), new.must_finish())?
        + write_contracts(out, old.entry.roots(), new.roots())?)
}

fn write_watch(
    out: &mut String,
    old: Option<&Watch>,
    new: Option<&Watch>,
) -> Result<usize, fmt::Error> {
    if old == new {
        return Ok(0);
    }
    writeln!(
        out,
        "  must finish: {} becomes {}",
        describe_watch(old),
        describe_watch(new)
    )?;

    Ok(1)
}

/// Compares two lists, where a missing one means that the checker could not look for contracts
fn write_contracts(
    out: &mut String,
    old: Option<&[ExpectedRoot]>,
    new: Option<&[ExpectedRoot]>,
) -> Result<usize, fmt::Error> {
    let mut differences = 0;
    if old.is_some() != new.is_some() {
        let change = if new.is_some() {
            "contracts can be listed now"
        } else {
            "contracts can no longer be listed, the crate type is unsupported"
        };
        writeln!(out, "  {change}")?;
        differences += 1;
    }

    let mut contracts = BTreeMap::<&RootPath, [Option<Contract>; 2]>::new();
    for (side, roots) in [old, new].into_iter().enumerate() {
        for root in roots.unwrap_or_default() {
            contracts.entry(&root.path).or_default()[side] = Some(root.contract.clone());
        }
    }
    let mut unchanged = 0;
    for (path, sides) in contracts {
        match sides {
            [Some(old), Some(new)] if old == new => {
                unchanged += 1;
                continue;
            }
            [Some(old), Some(new)] => writeln!(
                out,
                "  ~ {path}\n      reviewed: {}\n      found:    {}",
                describe_contract(&old),
                describe_contract(&new)
            )?,
            [Some(old), None] => writeln!(out, "  - {path}: {}", describe_contract(&old))?,
            [None, Some(new)] => writeln!(out, "  + {path}: {}", describe_contract(&new))?,
            [None, None] => continue,
        }
        differences += 1;
    }
    if unchanged > 0 {
        let noun = if unchanged == 1 {
            "contract"
        } else {
            "contracts"
        };
        writeln!(out, "  {unchanged} {noun} unchanged")?;
    }

    Ok(differences)
}
