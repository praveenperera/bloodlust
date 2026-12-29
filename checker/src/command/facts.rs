//! Human-readable index of a complete facts report

mod differences;
mod suggestions;

use std::{
    collections::BTreeSet,
    fmt::{self, Write},
    fs,
    path::Path,
};

use super::{
    CheckStatus, CommandError, Session,
    analysis::{self, describe_features, describe_target, profile_name},
    arguments::FactsArguments,
    output, print_output, record_failure,
    summary::{describe_site, wire_name},
    write_error, write_result,
};
use crate::{
    facts::{BodyFacts, BodyKey, FactsReport, PlaceFact, suggest::matches_filter},
    graph::UnknownDimension,
    policy::RootPath,
    quantities::Count,
    report::{CallerOperation, CheckScope},
};

fn read(path: &Path) -> Result<String, CommandError> {
    fs::read_to_string(path).map_err(|source| CommandError::ReadEvidence {
        path: path.into(),
        source,
    })
}

fn baseline(path: &Path) -> Result<FactsReport, CommandError> {
    serde_json::from_str(&read(path)?).map_err(|source| CommandError::InvalidBaseline {
        path: path.into(),
        source,
    })
}

pub(super) fn run(arguments: &FactsArguments) -> Result<CheckStatus, CommandError> {
    let json = arguments.json.as_deref();
    if let Some(path) = json {
        output::discard(path).map_err(write_error(path))?;
    }
    let old;
    let comparison = if let Some(input) = &arguments.against {
        old = baseline(&input.path)?;
        Some(differences::Plan::read(&old, input.require.as_deref())?)
    } else {
        None
    };
    let (report, judgments) = analysis::facts(
        &Session::open(&arguments.selection)?,
        arguments.suggest.then_some(&arguments.functions),
    )?;
    let reports =
        std::iter::once(&report).chain(comparison.as_ref().map(differences::Plan::baseline));
    let view = View::select(reports, &arguments.functions).map_err(|error| match json {
        Some(path) => record_failure(path, error),
        None => error,
    })?;
    if let Some(path) = json {
        write_result(path, &report)?;
    }
    let mut text = String::new();
    describe(&mut text, &report, &view).expect("writing to a string");
    if let Some(judgments) = judgments {
        suggestions::describe(&mut text, &report, &view, judgments).expect("writing to a string");
    }
    let status = match comparison {
        Some(plan) => plan.describe(&mut text, &report)?,
        None => CheckStatus::Pass,
    };
    print_output(text.as_bytes())?;
    Ok(status)
}

fn name(key: &BodyKey) -> String {
    let mut name = key.path.to_string();
    if !key.arguments.is_empty() {
        write!(name, " [{}]", key.arguments.join(", ")).unwrap();
    }
    for closure in &key.closures {
        for constant in &closure.constants {
            write!(name, "::{{constant#{constant}}}").unwrap();
        }
        write!(name, "::{{closure#{}}}", closure.number).unwrap();
    }
    name
}

fn count(count: &Count) -> String {
    match count {
        Count::Finite { maximum } => format!("at most {maximum}"),
        Count::Unknown { reason, .. } => format!("unknown ({})", wire_name(reason)),
        Count::Repeated {
            recursive: true, ..
        } => "no bound (recursion)".into(),
        Count::Repeated {
            recursive: false, ..
        } => "no bound (loop)".into(),
        Count::Overflow {} => "bound exceeds 64 bits".into(),
    }
}

fn label(fact: PlaceFact) -> String {
    match fact {
        PlaceFact::Service { service } => service.to_string(),
        PlaceFact::Allocation {} => "allocation".into(),
        PlaceFact::Wait {} => "wait".into(),
        PlaceFact::Variation {} => "variation".into(),
        PlaceFact::Copy {} => "copy".into(),
        PlaceFact::Unknown { unknown } => format!(
            "unknown {} ({})",
            wire_name(&unknown.dimension),
            wire_name(&unknown.reason)
        ),
    }
}

fn services(body: &BodyFacts) -> String {
    let inferred = &body.inferred;
    let mut names: Vec<_> = inferred.effects.iter().map(|s| s.as_str()).collect();
    if inferred.unknowns.iter().any(|u| {
        matches!(
            u.dimension,
            UnknownDimension::All | UnknownDimension::Effects
        )
    }) {
        names.push("unknown");
    }
    if names.is_empty() {
        "none".into()
    } else {
        names.join(", ")
    }
}

enum View<'a> {
    Summary,
    Details(BTreeSet<&'a RootPath>),
}

impl<'a> View<'a> {
    fn select(
        reports: impl Iterator<Item = &'a FactsReport>,
        filters: &BTreeSet<RootPath>,
    ) -> Result<Self, CommandError> {
        if filters.is_empty() {
            return Ok(Self::Summary);
        }
        let paths: BTreeSet<_> = reports
            .flat_map(|report| {
                report.bodies().iter().map(|b| &b.key.path).chain(
                    report
                        .gaps()
                        .iter()
                        .filter_map(|g| g.key.as_ref().map(|k| &k.path)),
                )
            })
            .collect();
        let mut selected = BTreeSet::new();
        for filter in filters {
            let mut matches = paths
                .iter()
                .copied()
                .filter(|path| matches_filter(path, filter))
                .peekable();
            if matches.peek().is_none() {
                return Err(CommandError::NoFunction(filter.clone()));
            }
            selected.extend(matches);
        }
        Ok(Self::Details(selected))
    }
}

fn describe(out: &mut String, report: &FactsReport, view: &View<'_>) -> fmt::Result {
    let build = report.build();
    writeln!(
        out,
        "{} · {} · {} · features {} · {} · rustc {} · rules {}",
        build.package,
        describe_target(&build.target),
        profile_name(build.profile),
        describe_features(&build.features),
        build.host,
        build.compiler_commit,
        build.rules_version
    )?;
    let bodies = report.bodies();
    for (index, body) in bodies.iter().enumerate() {
        match view {
            View::Summary => {
                if body.key.is_definition() {
                    write!(
                        out,
                        "{}   services: {}   allocations: {}   copies: {}",
                        body.key.path,
                        services(body),
                        count(&body.counts.allocations),
                        count(&body.counts.copies)
                    )?;
                    for (present, label) in [
                        (body.inferred.may_wait, "wait"),
                        (body.inferred.may_vary, "variation"),
                        (!body.inferred.unknowns.is_empty(), "unknown"),
                        (
                            matches!(&body.scope, CheckScope::Generic {through_caller} if !through_caller.is_empty()),
                            "caller",
                        ),
                    ] {
                        if present {
                            write!(out, "   {label}")?;
                        }
                    }
                    writeln!(out)?;
                }
                continue;
            }
            View::Details(paths) if !paths.contains(&body.key.path) => continue,
            View::Details(_) => {}
        }
        writeln!(
            out,
            "\n{}{}",
            name(&body.key),
            describe_site(body.source.as_ref())
        )?;
        writeln!(
            out,
            "  services: {}   allocations: {}   copies: {}",
            services(body),
            count(&body.counts.allocations),
            count(&body.counts.copies)
        )?;
        if let CheckScope::Generic { through_caller } = &body.scope {
            for op in through_caller {
                match op {
                    CallerOperation::Call(method) => writeln!(out, "  caller supplies {method}")?,
                    CallerOperation::Drop(ty) => writeln!(out, "  caller supplies drop of {ty}")?,
                }
            }
        }
        let mut seen = BTreeSet::new();
        for place in &body.places {
            seen.insert(place.fact);
            write!(
                out,
                "  {} from {}{}",
                label(place.fact),
                place.operation,
                describe_site(place.source.as_ref())
            )?;
            if !place.through.is_empty() {
                write!(out, " through {}", place.through.join(" -> "))?;
            }
            writeln!(out)?;
        }
        for &next in &body.runs {
            if next == index {
                continue;
            }
            let callee = &bodies[next];
            let added: Vec<_> = report
                .reachable(next)
                .into_iter()
                .filter(|&fact| seen.insert(fact))
                .map(label)
                .collect();
            if !added.is_empty() {
                writeln!(out, "  {} from {}", added.join(", "), name(&callee.key))?;
            }
        }
    }
    for gap in report.gaps() {
        let show = match view {
            View::Summary => gap.key.as_ref().is_none_or(BodyKey::is_definition),
            View::Details(paths) => gap
                .key
                .as_ref()
                .is_some_and(|key| paths.contains(&key.path)),
        };
        if !show {
            continue;
        }
        writeln!(
            out,
            "gap: {}{} ({})",
            gap.key.as_ref().map_or_else(|| gap.name.clone(), name),
            describe_site(gap.source.as_ref()),
            wire_name(&gap.reason)
        )?;
    }
    let affected = report.affected_by_limit();
    if affected > 0 {
        writeln!(
            out,
            "\nExpansion limit reached. Entries affected (including gaps): {affected}"
        )?;
    }
    writeln!(
        out,
        "\n{} function{}, {} gap{}",
        bodies.len(),
        if bodies.len() == 1 { "" } else { "s" },
        report.gaps().len(),
        if report.gaps().len() == 1 { "" } else { "s" }
    )
}
