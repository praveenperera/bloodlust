//! Plain text explanation of a result, which never relies on color

use std::fmt::{self, Write};

use serde::Serialize;
use serde_json::Value;

use super::analysis::{describe_features, describe_target, profile_name};
use crate::{
    graph::{EdgeKind, EdgePath, SourceLocation, UnknownDimension},
    policy::{AllocationCheckMode, AllocationPolicy, Contract},
    quantities::{Count, Movement, Position, Quantities},
    report::{
        CheckReport, DriverReport, Evidence, Finding, InventoryMismatch, RootReport, Verdict,
        Violation, Witness,
    },
    work::Coverage,
};

/// Explains a report
pub(super) fn describe(report: &CheckReport) -> String {
    let mut text = String::new();
    // writing to a string cannot fail
    let _ = match report {
        CheckReport::Complete { report, .. } => write_judgment(&mut text, report),
        CheckReport::InventoryMismatch {
            mismatches, report, ..
        } => write_mismatches(&mut text, mismatches.as_slice(), report),
        // the caller prints the error with its causes
        CheckReport::ToolFailure { .. } => Ok(()),
    };

    text
}

fn write_judgment(out: &mut String, report: &DriverReport) -> fmt::Result {
    write_header(out, report)?;
    for root in report.roots() {
        write_root(out, root)?;
    }

    let assumptions = report
        .assumptions()
        .iter()
        .map(wire_name)
        .collect::<Vec<_>>();
    if !assumptions.is_empty() {
        writeln!(out, "assumes: {}", assumptions.join(", "))?;
    }

    let roots = report.roots().len();
    let failed = report
        .roots()
        .iter()
        .filter(|root| root.verdict() == Verdict::Fail)
        .count();
    match report.verdict() {
        Verdict::Pass => writeln!(out, "result: pass, all {roots} contracts hold"),
        Verdict::Fail => writeln!(
            out,
            "result: fail, {failed} of {roots} contracts do not hold"
        ),
    }
}

fn write_header(out: &mut String, report: &DriverReport) -> fmt::Result {
    let build = report.build();

    writeln!(
        out,
        "bloodlust: package `{}`, {}, {} profile, features {}",
        build.package,
        describe_target(&build.target),
        profile_name(build.profile),
        describe_features(&build.features),
    )
}

fn write_root(out: &mut String, root: &RootReport) -> fmt::Result {
    let verdict = match root.verdict() {
        Verdict::Pass => "pass",
        Verdict::Fail => "FAIL",
    };
    writeln!(out, "{verdict} {}", root.path())?;
    for finding in root.findings() {
        write_finding(out, root, finding)?;
    }

    if let Quantities::Checked {
        prefixes,
        returns,
        operations,
        steps,
        ..
    } = root.bounds()
    {
        if let Some(counts) = returns {
            write_count(out, "allocation requests on return", &counts.allocations)?;
            write_count(out, "logical copies on return", &counts.copies)?;
            write_count(out, "relocations on return", &counts.relocations)?;
            if let AllocationPolicy::Limited(limits) = root.declared().allocation
                && let Some(limit) = limits.allocations()
            {
                match counts.allocations {
                    Count::Finite { maximum } if maximum <= limit => writeln!(
                        out,
                        "  proven: at most {maximum} allocation requests, {limit} allowed"
                    )?,
                    _ => writeln!(
                        out,
                        "  note: the limit of {limit} requests still needs the runtime check"
                    )?,
                }
            }
        } else {
            writeln!(out, "  no normal return")?;
        }
        write_count(
            out,
            "allocation requests including unwind and unfinished calls",
            &prefixes.allocations,
        )?;
        write_count(
            out,
            "logical copies on all paths (independent of machine traffic)",
            &prefixes.copies,
        )?;
        write_count(out, "relocations on all paths", &prefixes.relocations)?;
        if let Some(limit) = root.declared().copies {
            if let Some(code) = root.bounds().findings(root.declared()).copies {
                writeln!(
                    out,
                    "  {} cannot prove the limit of {limit} logical copies",
                    code.as_str()
                )?;
            } else {
                writeln!(out, "  proven: within {limit} logical copies")?;
            }
        }
        if let Some(work) = steps {
            match &work.coverage {
                Coverage::Acyclic {} => writeln!(out, "  steps: no cycle")?,
                Coverage::Metered {} => {
                    writeln!(out, "  steps: every cycle spends from the caller's budget")?
                }
                Coverage::Unticked { .. } => {}
                Coverage::Unknown { reason, at, .. } => {
                    writeln!(
                        out,
                        "  {} unknown step coverage ({})",
                        reason.code().as_str(),
                        wire_name(reason)
                    )?;
                    write_path(out, std::slice::from_ref(at))?;
                }
            }
            for cycle in work.coverage.cycles() {
                writeln!(
                    out,
                    "  BL105 loop or recursion can skip every successful tick"
                )?;
                write_path(out, cycle)?;
            }
            for path in &work.created {
                writeln!(out, "  BL106 creates a new step budget")?;
                write_path(out, path)?;
            }
            for rule in &work.library {
                writeln!(
                    out,
                    "  assumes {} is {}{}",
                    rule.operation,
                    rule.assumption,
                    describe_site(rule.at.site.as_ref())
                )?;
            }
        }
        for op in operations {
            match &op.movement {
                Movement::Copy { buffer } => writeln!(out, "  copies {buffer} via {}", op.name)?,
                Movement::Relocation => writeln!(out, "  can shift contents via {}", op.name)?,
            }
            write_path(out, &op.path)?;
        }
        if let AllocationPolicy::Limited(limits) = root.declared().allocation
            && limits.bytes().is_some()
        {
            writeln!(out, "  note: only the runtime checks the byte limit")?;
        }
    } else if root.declared().allocation.check_mode() == AllocationCheckMode::RuntimeOnly {
        writeln!(
            out,
            "  note: the allocation budget is only checked when the code runs"
        )?;
    }
    // elsewhere running out of memory is the ordinary risk of any heap
    if root.declared().allocation.check_mode() == AllocationCheckMode::StaticZeroAndRuntime
        && let Some(exhaustion) = root.exhaustion()
    {
        write_exhaustion(out, root, exhaustion)?;
    }

    Ok(())
}

fn write_count(out: &mut String, label: &str, count: &Count) -> fmt::Result {
    write!(out, "  {label}: ")?;
    match count {
        Count::Finite { maximum } => writeln!(out, "at most {maximum}"),
        Count::Repeated { recursive, cycle } => {
            let kind = if *recursive { "recursion" } else { "loop" };
            writeln!(out, "no bound, {kind}")?;
            write_path(out, cycle)
        }
        Count::Unknown { reason, at } => {
            writeln!(out, "unknown ({})", wire_name(reason))?;
            write_path(out, std::slice::from_ref(at))
        }
        Count::Overflow {} => writeln!(out, "no bound fits in 64 bits"),
    }
}

fn write_path(out: &mut String, path: &[Position]) -> fmt::Result {
    for position in path {
        writeln!(
            out,
            "    {}{}",
            position.function,
            describe_site(position.site.as_ref())
        )?;
    }
    Ok(())
}

/// Explains with the shortest path that a full allocator ends the program
fn write_exhaustion(out: &mut String, root: &RootReport, exhaustion: &Evidence) -> fmt::Result {
    let sources = describe_sources(exhaustion);
    writeln!(
        out,
        "  note: aborts when an allocator has no storage left, in {sources}"
    )?;
    for witness in exhaustion.witnesses().iter().take(1) {
        write_witness(out, root, witness)?;
    }

    writeln!(
        out,
        "    help: request storage with `try_reserve` or another fallible call, and handle the error"
    )
}

fn describe_sources(evidence: &Evidence) -> String {
    match evidence.sources().get() {
        1 => "1 place".to_owned(),
        sources => format!("{sources} places"),
    }
}

fn write_finding(out: &mut String, root: &RootReport, finding: &Finding) -> fmt::Result {
    let (problem, advice) = match finding.violation() {
        Violation::ForbiddenService { service } => (
            format!("can use the undeclared service `{service}`"),
            format!(
                "move the call to the caller and pass its result in, or declare `{service}` and update the expectation file"
            ),
        ),
        Violation::PotentialAllocation {} => (
            "can allocate, but declares a limit of zero".to_owned(),
            "pass in preallocated storage, or declare a budget and update the expectation file"
                .to_owned(),
        ),
        Violation::Unknown { unknown } => {
            let affected = match unknown.dimension {
                UnknownDimension::Effects => "services",
                UnknownDimension::Allocation => "allocation",
                UnknownDimension::Both => "services and allocation",
            };

            (
                format!("{affected} unknown because of `{}`", wire_name(&unknown.reason)),
                "replace the operation with a direct call that can be followed, or move it out of the contract"
                    .to_owned(),
            )
        }
    };

    let code = finding.violation().code().as_str();
    let sources = describe_sources(finding.evidence());
    writeln!(out, "  {code}: {problem}, in {sources}")?;
    for witness in finding.witnesses() {
        write_witness(out, root, witness)?;
    }

    writeln!(out, "    help: {advice}")
}

fn write_witness(out: &mut String, root: &RootReport, witness: &Witness) -> fmt::Result {
    writeln!(out, "    {}", root.path())?;
    for step in &witness.steps {
        let kind = match step.kind {
            EdgeKind::Call => "calls",
            EdgeKind::TailCall => "tail-calls",
            EdgeKind::Drop => "drops",
        };
        let path = match step.path {
            EdgePath::Normal => "",
            EdgePath::Cleanup => " while unwinding",
        };
        let site = describe_site(step.site.as_ref());
        writeln!(out, "      {kind} {}{path}{site}", step.callee)?;
    }

    let rule = witness
        .rule
        .as_ref()
        .map(|rule| format!(" [{rule}]"))
        .unwrap_or_default();
    let site = describe_site(witness.site.as_ref());

    writeln!(out, "      reaches {}{site}{rule}", witness.operation)
}

fn describe_site(site: Option<&SourceLocation>) -> String {
    match site {
        Some(SourceLocation { file, line, column }) => format!(" at {file}:{line}:{column}"),
        None => " in generated code".to_owned(),
    }
}

fn write_mismatches(
    out: &mut String,
    mismatches: &[InventoryMismatch],
    report: &DriverReport,
) -> fmt::Result {
    write_header(out, report)?;
    for mismatch in mismatches {
        let code = mismatch.code().as_str();
        match mismatch {
            InventoryMismatch::Missing { path } => writeln!(
                out,
                "{code}: {path} is expected but has no contract in this build"
            )?,
            InventoryMismatch::Unexpected { path } => writeln!(
                out,
                "{code}: {path} has a contract that is not in the expectation file"
            )?,
            InventoryMismatch::Changed {
                path,
                expected,
                found,
            } => writeln!(
                out,
                "{code}: {path} has another contract than the reviewed one\n  reviewed: {}\n  found:    {}",
                describe_contract(*expected),
                describe_contract(*found),
            )?,
        }
    }

    writeln!(
        out,
        "help: restore the contracts, or review the change and update the expectation file. \
         `cargo bloodlust inventory` prints the current contracts"
    )?;
    writeln!(
        out,
        "result: not judged, the contracts differ from the expectation file"
    )
}

fn describe_contract(contract: Contract) -> String {
    let services = contract
        .effects
        .iter()
        .map(|service| service.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut clauses = vec![format!("effects({services})")];
    let mut budget = vec![];
    match contract.allocation {
        AllocationPolicy::Unlimited => {}
        AllocationPolicy::None => clauses.push("no_alloc".to_owned()),
        AllocationPolicy::Limited(limits) => {
            if let Some(n) = limits.allocations() {
                budget.push(format!("allocations = {n}"));
            }
            if let Some(n) = limits.bytes() {
                budget.push(format!("bytes = {n}"));
            }
        }
    }
    match contract.copies {
        Some(0) => clauses.push("no_copy".to_owned()),
        Some(n) => budget.push(format!("copies = {n}")),
        None => {}
    }
    if !budget.is_empty() {
        clauses.push(format!("budget({})", budget.join(", ")));
    }
    if contract.steps {
        clauses.push("steps".to_owned());
    }
    clauses.join(", ")
}

/// Returns the name that a plain enum has in the JSON report
fn wire_name(value: &impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => "unnamed".to_owned(),
    }
}
