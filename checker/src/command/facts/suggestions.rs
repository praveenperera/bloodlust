use std::{
    collections::BTreeSet,
    fmt::{self, Write},
};

use super::{View, wire_name};
use crate::{
    command::summary::{describe_site, write_assumptions, write_root},
    facts::{
        FactsReport,
        suggest::{Clause, Confirmed, Judgments, Omission, proposals},
    },
    policy::RootPath,
};

pub(super) fn describe(
    out: &mut String,
    facts: &FactsReport,
    view: &View<'_>,
    judgments: Judgments,
) -> fmt::Result {
    writeln!(
        out,
        "\nSuggestions describe what the code does now. You decide what it should promise."
    )?;
    let selected = |path: &RootPath| match view {
        View::Summary => true,
        View::Details(paths) => paths.contains(path),
    };
    let count = |paths: &BTreeSet<RootPath>| paths.iter().filter(|path| selected(path)).count();
    let declared = count(&judgments.declared);
    let generated = count(&judgments.generated);
    let mut confirmed = 0;
    for candidate in proposals(facts, |path| {
        selected(path) && !judgments.declared.contains(path) && !judgments.generated.contains(path)
    }) {
        let proposal = match candidate {
            Ok(proposal) => proposal,
            Err(missing) => {
                writeln!(
                    out,
                    "No suggestion for {}: unknown services ({})",
                    missing.path,
                    wire_name(&missing.reason.reason)
                )?;
                continue;
            }
        };
        let path = proposal.path().clone();
        if let Some(reason) = judgments.unsupported.get(&path) {
            writeln!(out, "Suggestion defect for {path}: {reason}")?;
            continue;
        }
        match proposal.confirm(&judgments.checked) {
            Ok(result) => {
                attribute(out, result)?;
                confirmed += 1;
            }
            Err(reason) => {
                writeln!(out, "Suggestion defect for {path}: {reason}")?;
                if let Some(root) = judgments
                    .checked
                    .roots()
                    .iter()
                    .find(|root| root.path() == &path)
                {
                    write_root(out, root)?;
                }
            }
        }
    }
    writeln!(
        out,
        "Confirmed: {confirmed}. Skipped with a contract: {declared}. Skipped in generated code: {generated}."
    )?;
    if confirmed > 0 {
        write_assumptions(out, &judgments.checked)?;
    }
    Ok(())
}

fn attribute(out: &mut String, result: Confirmed<'_>) -> fmt::Result {
    let proposal = result.proposal();
    let site = describe_site(proposal.source());
    writeln!(out, "Confirmed for {}{site}", proposal.path())?;
    writeln!(out, "{}", proposal.attribute())?;
    for (&clause, &why) in proposal.omitted() {
        let reason = match why {
            Omission::Unknown(unknown) => format!("unknown ({})", wire_name(&unknown.reason)),
            Omission::Possible => match clause {
                Clause::NoBlock => "can wait",
                Clause::Deterministic => "can vary",
                _ => "can allocate",
            }
            .into(),
            Omission::MissingCount(reason) => format!("unknown count ({})", wire_name(&reason)),
            Omission::Repeated => "can repeat without a bound".into(),
            Omission::Overflow => "bound exceeds 64 bits".into(),
        };
        writeln!(out, "  Omitted {}: {reason}", clause_name(clause))?;
    }
    if !proposal.conditional().is_empty() {
        let clauses = proposal
            .conditional()
            .iter()
            .copied()
            .map(clause_name)
            .collect::<Vec<_>>();
        writeln!(out, "  Depend on the caller: {}", clauses.join(", "))?;
    }
    Ok(())
}

fn clause_name(clause: Clause) -> &'static str {
    match clause {
        Clause::Effects => "effects",
        Clause::Allocation => "allocation",
        Clause::Copies => "copies",
        Clause::NoBlock => "no_block",
        Clause::Deterministic => "deterministic",
    }
}
