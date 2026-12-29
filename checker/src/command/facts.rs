//! Human-readable index of a complete facts report

use std::{
    collections::BTreeSet,
    fmt::{self, Write},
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
    facts::{BodyFacts, BodyKey, FactsReport, PlaceFact},
    graph::UnknownDimension,
    quantities::Count,
    report::{CallerOperation, CheckScope},
};

pub(super) fn run(arguments: &FactsArguments) -> Result<CheckStatus, CommandError> {
    let json = arguments.json.as_deref();
    if let Some(path) = json {
        output::discard(path).map_err(write_error(path))?;
    }
    let report = Session::open(&arguments.selection)
        .and_then(|session| Ok(analysis::facts(&session)?))
        .map_err(|error| match json {
            Some(path) => record_failure(path, error),
            None => error,
        })?;
    if let Some(path) = json {
        write_result(path, &report)?;
    }
    let mut text = String::new();
    describe(&mut text, &report).expect("writing to a string");
    print_output(text.as_bytes())?;
    Ok(CheckStatus::Pass)
}

fn name(key: &BodyKey) -> String {
    let mut name = key.path.to_string();
    if !key.arguments.is_empty() {
        write!(name, " [{}]", key.arguments.join(", ")).unwrap();
    }
    for n in &key.closures {
        write!(name, "::{{closure#{n}}}").unwrap();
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

fn describe(out: &mut String, report: &FactsReport) -> fmt::Result {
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
