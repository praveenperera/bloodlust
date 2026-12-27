//! Plain text explanation of a result, which never relies on color

use std::fmt::{self, Write};

use serde::Serialize;
use serde_json::Value;

use super::analysis::{describe_features, describe_target, profile_name};
use crate::{
    graph::{EdgeKind, EdgePath, SourceLocation, UnknownDimension},
    policy::{AllocationCheckMode, AllocationPolicy, Contract},
    report::{
        CheckReport, DriverReport, Evidence, Finding, InventoryMismatch, RootReport, Verdict,
        Violation, Witness,
    },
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

    let mode = root.declared().allocation.check_mode();
    match mode {
        AllocationCheckMode::StaticZeroOnly => writeln!(
            out,
            "  note: only the checker enforces `no_alloc(static)`. There is no run-time guard."
        )?,
        AllocationCheckMode::RuntimeOnly => writeln!(
            out,
            "  note: the allocation budget is only checked when the code runs"
        )?,
        AllocationCheckMode::None | AllocationCheckMode::StaticZeroAndRuntime => {}
    }
    // elsewhere running out of memory is the ordinary risk of any heap
    if mode.checks_zero()
        && let Some(exhaustion) = root.exhaustion()
    {
        write_exhaustion(out, root, exhaustion)?;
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
        Violation::PotentialAllocation {} => {
            let mut advice = if finding.witnesses().iter().any(|witness| {
                witness.rule.as_ref().is_some_and(|rule| rule.as_str() == "support::catch-unwind")
            }) {
                "a caught panic allocates storage for its payload. Move catch_unwind outside the zero budget"
            } else {
                "pass in preallocated storage, or declare a budget and update the expectation file"
            }.to_owned();
            if finding.witnesses().iter().any(|witness| {
                witness.rule.as_ref().is_some_and(|rule| {
                    matches!(
                        rule.as_str(),
                        "alloc::vec-with-capacity" | "alloc::slice-to-vec"
                    )
                })
            }) {
                advice.push_str(". You can use `Vec::new()` for an empty vector. The checker does not track the capacity or slice length");
            }
            (
                "can allocate, but declares a limit of zero".to_owned(),
                advice,
            )
        }
        Violation::Unknown { unknown } => {
            let affected = match unknown.dimension {
                UnknownDimension::Effects => "services",
                UnknownDimension::Allocation => "allocation",
                UnknownDimension::Both => "services and allocation",
            };

            let advice = if finding.witnesses().iter().any(|witness| {
                witness
                    .operation
                    .starts_with("dynamic drop of dyn core::any::Any")
            }) {
                "dropping a Box<dyn Any + Send> can run an unknown destructor. For catch_unwind, return the result to the caller"
            } else {
                "replace the operation with a direct call that can be followed, or move it out of the contract"
            };
            (
                format!(
                    "{affected} unknown because of `{}`",
                    wire_name(&unknown.reason)
                ),
                advice.to_owned(),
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
    let allocation = match contract.allocation {
        AllocationPolicy::Unlimited => String::new(),
        AllocationPolicy::None => ", no_alloc".to_owned(),
        AllocationPolicy::StaticOnly => {
            ", no_alloc(static) (checker only, no run-time guard)".to_owned()
        }
        AllocationPolicy::Limited(limits) => {
            let limits = [
                limits.allocations().map(|n| format!("allocations = {n}")),
                limits.bytes().map(|n| format!("bytes = {n}")),
            ];
            let limits = limits.into_iter().flatten().collect::<Vec<_>>();

            format!(", budget({})", limits.join(", "))
        }
    };

    format!("effects({services}){allocation}")
}

/// Returns the name that a plain enum has in the JSON report
fn wire_name(value: &impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => "unnamed".to_owned(),
    }
}
