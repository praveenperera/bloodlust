//! Explain a change at the position recorded by the build that saw it

use std::{collections::BTreeMap, fmt::Write, path::Path};

use super::{CheckStatus, CommandError, describe_site, label, name, wire_name};
use crate::{
    facts::{
        BodyFacts, BodyKey, FactsReport,
        compare::{Bound, Cause, Change, Comparison, GapChange, JudgeAgain, Metric, Side, compare},
        selection::{Outcome, Review, Selection},
    },
    graph::SourceLocation,
    report::{CallerOperation, CheckScope},
};

fn direction(side: Side) -> &'static str {
    match side {
        Side::Before => "removed",
        Side::After => "added",
    }
}

struct Sites<'a> {
    bodies: BTreeMap<&'a BodyKey, &'a BodyFacts>,
    gaps: BTreeMap<&'a BodyKey, Option<&'a SourceLocation>>,
    unnamed: BTreeMap<&'a str, Option<&'a SourceLocation>>,
}

impl<'a> Sites<'a> {
    fn new(report: &'a FactsReport) -> Self {
        let mut sites = Self {
            bodies: report.bodies().iter().map(|b| (&b.key, b)).collect(),
            gaps: BTreeMap::new(),
            unnamed: BTreeMap::new(),
        };
        for gap in report.gaps() {
            match &gap.key {
                Some(key) => {
                    sites.gaps.insert(key, gap.source.as_ref());
                }
                None => {
                    sites.unnamed.insert(&gap.name, gap.source.as_ref());
                }
            }
        }
        sites
    }

    fn site(&self, key: &BodyKey) -> Option<String> {
        self.bodies
            .get(key)
            .map(|b| b.source.as_ref())
            .or_else(|| self.gaps.get(key).copied())
            .map(describe_site)
    }
}

fn explain(cause: Cause<'_>, before: &Sites<'_>, after: &Sites<'_>) -> String {
    let sites = |side| match side {
        Side::Before => before,
        Side::After => after,
    };
    match cause {
        Cause::Body(key) => {
            let site = after
                .site(key)
                .or_else(|| before.site(key))
                .expect("body in either report");
            format!("{}{site}", name(key))
        }
        Cause::UnkeyedGap(body, change) => {
            let site = after
                .unnamed
                .get(body)
                .unwrap_or_else(|| &before.unnamed[body]);
            format!("{body}{}: {}", describe_site(*site), gap(change))
        }
        Cause::Place(side, key, index) => {
            let place = &sites(side).bodies[key].places[index];
            format!(
                "{} {} from {}{} in {}",
                direction(side),
                label(place.fact),
                place.operation,
                describe_site(place.source.as_ref()),
                name(key)
            )
        }
        Cause::Edge(side, from, to) => {
            let site = describe_site(sites(side).bodies[from].source.as_ref());
            format!(
                "{} call from {}{site} to {}",
                direction(side),
                name(from),
                name(to)
            )
        }
        Cause::CountOnly(key, metric) => {
            let old = describe_site(before.bodies[key].source.as_ref());
            let site = describe_site(after.bodies[key].source.as_ref());
            format!(
                "changed {} in {}{site} (baseline{old}, no distinct operation)",
                metric_name(metric),
                name(key)
            )
        }
    }
}

fn metric_name(metric: Metric) -> &'static str {
    match metric {
        Metric::Allocations => "allocation bound",
        Metric::Copies => "copy bound",
    }
}

fn bound(value: Bound) -> String {
    match value {
        Bound::Finite(n) => n.to_string(),
        Bound::Overflow => "over 64 bits".into(),
        Bound::Repeated => "unbounded".into(),
        Bound::Unknown => "unknown".into(),
    }
}

fn gap(change: GapChange) -> String {
    match change {
        GapChange::Added(reason) => format!("new gap ({})", wire_name(&reason)),
        GapChange::Removed(reason) => format!("removed gap ({})", wire_name(&reason)),
        GapChange::Reason(a, b) => {
            format!("gap changed from {} to {}", wire_name(&a), wire_name(&b))
        }
    }
}

fn scope(scope: &CheckScope) -> String {
    match scope {
        CheckScope::Concrete {} => "concrete".into(),
        CheckScope::Generic { through_caller } if through_caller.is_empty() => "generic".into(),
        CheckScope::Generic { through_caller } => {
            let operations = through_caller
                .iter()
                .map(|op| match op {
                    CallerOperation::Call(method) => method.to_string(),
                    CallerOperation::Drop(ty) => format!("drop of {ty}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("generic (caller supplies {operations})")
        }
    }
}

fn change(change: Change<'_>) -> String {
    match change {
        Change::New => "new".into(),
        Change::Gone => "gone".into(),
        Change::Gap(reason) => format!("now a gap ({})", wire_name(&reason)),
        Change::Resolved(reason) => format!("resolved gap ({})", wire_name(&reason)),
        Change::GapChanged(g) => gap(g),
        Change::Added(fact) => format!("added {}", label(fact)),
        Change::Lost(fact) => format!("removed {}", label(fact)),
        Change::Bound(metric, old, new) => {
            format!("{} {} to {}", metric_name(metric), bound(old), bound(new))
        }
        Change::Scope(old, new) => format!("scope changed from {} to {}", scope(old), scope(new)),
    }
}

pub(super) enum Plan<'a> {
    Advice(&'a FactsReport),
    Required(Selection<'a>),
}

impl<'a> Plan<'a> {
    pub(super) fn read(old: &'a FactsReport, require: Option<&Path>) -> Result<Self, CommandError> {
        match require {
            None => Ok(Self::Advice(old)),
            Some(path) => Selection::parse(&super::read(path)?, old)
                .map(Self::Required)
                .map_err(|source| CommandError::InvalidFactSelection {
                    path: path.into(),
                    source,
                }),
        }
    }

    pub(super) fn describe(
        self,
        out: &mut String,
        new: &'a FactsReport,
    ) -> Result<CheckStatus, JudgeAgain> {
        let (old, review) = match self {
            Self::Advice(old) => {
                let Comparison {
                    changes,
                    assumptions,
                } = compare(old, new)?;
                (
                    old,
                    Review {
                        assumptions,
                        functions: BTreeMap::new(),
                        advice: changes,
                    },
                )
            }
            Self::Required(selection) => (selection.baseline(), selection.check(new)?),
        };
        writeln!(out, "\nChanges since the baseline").unwrap();
        for (assumption, side) in review.assumptions {
            writeln!(
                out,
                "{} assumption: {}",
                direction(side),
                wire_name(&assumption)
            )
            .unwrap();
        }
        // the same operation can break a promise and also affect unselected callers
        let mut rows = BTreeMap::<_, Vec<String>>::new();
        let mut status = CheckStatus::Pass;
        let selected = review.functions.len();
        for (path, outcome) in review.functions {
            match outcome {
                Outcome::Kept => continue,
                Outcome::Lost(losses) => {
                    for (cause, changes) in losses {
                        rows.entry(cause)
                            .or_default()
                            .push(format!("lost {path}: {}", details(changes)));
                    }
                }
                Outcome::Gone { key, candidates } => {
                    let candidates = candidates
                        .into_iter()
                        .map(|p| p.as_str())
                        .collect::<Vec<_>>();
                    let names = if candidates.is_empty() {
                        "none".into()
                    } else {
                        candidates.join(", ")
                    };
                    rows.entry(Cause::Body(key))
                        .or_default()
                        .push(format!("lost {path}: gone. Rename candidates: {names}"));
                }
            }
            status = CheckStatus::Findings;
        }
        for (cause, affected) in review.advice {
            let lines = rows.entry(cause).or_default();
            for (key, changes) in affected {
                lines.push(format!("{}: {}", name(key), details(changes)));
            }
        }
        let before = Sites::new(old);
        let after = Sites::new(new);
        for (cause, lines) in rows {
            writeln!(out, "{}", explain(cause, &before, &after)).unwrap();
            for line in lines {
                writeln!(out, "  {line}").unwrap();
            }
        }
        if status == CheckStatus::Pass && selected != 0 {
            writeln!(
                out,
                "All selected facts kept (functions checked: {selected})"
            )
            .unwrap();
        }
        Ok(status)
    }
}

fn details(changes: Vec<Change<'_>>) -> String {
    changes
        .into_iter()
        .map(change)
        .collect::<Vec<_>>()
        .join(", ")
}
