//! Plain text explanation of a result, which never relies on color

use std::fmt::{self, Write};

use serde::Serialize;
use serde_json::Value;

use super::{
    analysis::{describe_features, describe_target, profile_name},
    obligations::{self, describe_watch},
};
use crate::{
    graph::{
        EdgeKind, EdgePath, Owner, SourceLocation, UNREVIEWED_VARIATION, UNREVIEWED_WAIT,
        UnknownDimension,
    },
    policy::{AllocationCheckMode, AllocationPolicy, Contract},
    quantities::{Count, Movement, Position, Quantities},
    report::{
        CallerOperation, CheckReport, CheckScope, DriverReport, Evidence, Finding,
        InventoryMismatch, ObligationOutcome, Obligations, Outcome, RootReport, Verdict, Violation,
        Witness, WitnessStep,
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
    let mut violated = 0;
    let mut undecided = 0;
    for root in report.roots() {
        let is_violated = root
            .checks()
            .iter()
            .any(|check| check.outcome() == Outcome::Finding);
        let label = match root.verdict() {
            Verdict::Pass => "pass",
            Verdict::Fail if is_violated => {
                violated += 1;
                "FAIL"
            }
            Verdict::Fail => {
                undecided += 1;
                "UNKNOWN"
            }
        };
        writeln!(out, "{label} {}", root.path())?;
        write_root(out, root)?;
    }
    if let Some(result) = report.obligations() {
        obligations::write(out, result)?;
    }

    let assumptions = report
        .assumptions()
        .iter()
        .map(wire_name)
        .collect::<Vec<_>>();
    if !assumptions.is_empty() {
        writeln!(out, "assumes: {}", assumptions.join(", "))?;
    }
    // a reader who needs a deadline must not take a pass for one
    if report.roots().iter().any(|root| root.declared().no_block) {
        writeln!(
            out,
            "no_block: not a time limit. Loops that spin, the allocator, page faults and the scheduler can still delay a call."
        )?;
    }
    // the clause names its goal, so the line says what was in fact checked
    if report
        .roots()
        .iter()
        .any(|root| root.declared().deterministic)
    {
        writeln!(
            out,
            "deterministic: a pass means no listed sources of variation, for the same build and the same input. It does not prove equal results."
        )?;
    }

    let roots = report.roots().len();
    writeln!(
        out,
        "scope: contracts only. Run `cargo build` to check code generation and linking."
    )?;
    if let Some(result) = report.obligations() {
        return write_result(out, report, result, violated, undecided);
    }
    let noun = if roots == 1 { "contract" } else { "contracts" };
    match report.verdict() {
        Verdict::Pass if roots == 1 => writeln!(out, "result: pass, 1 contract holds"),
        Verdict::Pass => writeln!(out, "result: pass, all {roots} contracts hold"),
        Verdict::Fail => writeln!(
            out,
            "result: fail, {violated} of {roots} {noun} violated, {undecided} could not be decided"
        ),
    }
}

/// Judges the contracts and the whole crate in one line
fn write_result(
    out: &mut String,
    report: &DriverReport,
    result: &Obligations,
    violated: usize,
    undecided: usize,
) -> fmt::Result {
    let roots = report.roots().len();
    let verdict = match report.verdict() {
        Verdict::Pass if roots == 0 && result.outcome() == ObligationOutcome::NoOwner => {
            "nothing was judged"
        }
        Verdict::Pass => "pass",
        Verdict::Fail => "fail",
    };
    let contracts = match (roots, violated + undecided) {
        (0, _) => "no contracts".to_owned(),
        (1, 0) => "1 contract holds".to_owned(),
        (_, 0) => format!("all {roots} contracts hold"),
        _ => format!(
            "{violated} of {roots} {} violated, {undecided} could not be decided",
            if roots == 1 { "contract" } else { "contracts" }
        ),
    };
    let places = result.findings().len();
    let crate_wide = match result.outcome() {
        ObligationOutcome::Pass => "every value is finished".to_owned(),
        ObligationOutcome::NoOwner => "no value to finish".to_owned(),
        ObligationOutcome::Fail if places == 1 => "1 place can lose a value".to_owned(),
        ObligationOutcome::Fail => format!("{places} places can lose a value"),
    };

    writeln!(out, "result: {verdict}, {contracts}, {crate_wide}")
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
    if let CheckScope::Generic { through_caller } = root.scope() {
        if !through_caller.is_empty() {
            writeln!(
                out,
                "  note: the caller selects the operations below. Service and static allocation checks include callbacks and values passed to them."
            )?;
            if matches!(root.bounds(), Quantities::Checked { .. }) {
                writeln!(
                    out,
                    "  note: counts include caller operations. The caller can repeat a callback, so its total cost can be unknown."
                )?;
            }
        }
        for operation in through_caller {
            match operation {
                CallerOperation::Call(call) => writeln!(out, "  through its caller: {call}")?,
                CallerOperation::Drop(ty) => writeln!(out, "  through its caller: drop of {ty}")?,
            }
        }
        if root.declared().allocation.check_mode() == AllocationCheckMode::StaticZeroAndRuntime {
            writeln!(
                out,
                "  note: static zero covers the function's own work. The run-time budget counts all work in the measured body, including caller operations."
            )?;
        }
    }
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
                        "  proven: at most {maximum} heap {}, {limit} allowed",
                        if maximum == 1 { "request" } else { "requests" }
                    )?,
                    _ => writeln!(
                        out,
                        "  note: the limit of {limit} {} still needs the runtime check",
                        if limit == 1 { "request" } else { "requests" }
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
        let copied = root.limit_places().copies.as_ref();
        if let Some(limit) = root.declared().copies {
            let unit = if limit == 1 {
                "logical copy"
            } else {
                "logical copies"
            };
            if let Some(code) = root.bounds().findings(root.declared()).copies {
                write!(
                    out,
                    "  {} cannot prove the limit of {limit} {unit}",
                    code.as_str()
                )?;
                if let Some(copies) = copied {
                    writeln!(out, ", in {}", describe_sources(copies))?;
                    write_places(out, root, copies, Detail::Reached)?;
                } else {
                    writeln!(out)?;
                }
            } else {
                writeln!(out, "  proven: within {limit} {unit}")?;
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
            if let Some(budgets) = &root.limit_places().budgets {
                let sources = describe_sources(budgets);
                writeln!(out, "  BL106 creates a new step budget, in {sources}")?;
                write_places(out, root, budgets, Detail::Reached)?;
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
                // the finding already lists its places
                Movement::Copy { .. } if copied.is_some() => continue,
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
    }
    let mode = root.declared().allocation.check_mode();
    match mode {
        AllocationCheckMode::StaticZeroOnly => writeln!(
            out,
            "  note: only the checker enforces `no_alloc(static)`. There is no run-time guard."
        )?,
        AllocationCheckMode::RuntimeOnly if matches!(root.bounds(), Quantities::Checked { .. }) => {
        }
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

/// Names the calls that can end the program when storage runs out
fn write_exhaustion(out: &mut String, root: &RootReport, exhaustion: &Evidence) -> fmt::Result {
    let sources = describe_sources(exhaustion);
    writeln!(
        out,
        "  note: aborts when an allocator has no storage left, in {sources}"
    )?;
    write_places(out, root, exhaustion, Detail::None)?;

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
        Violation::PotentialWait {} => (
            "can wait for a lock, a thread, a timer or I/O, but declares `no_block`".to_owned(),
            "use an operation that returns at once, such as `try_lock`, or move the call to the caller"
                .to_owned(),
        ),
        Violation::PotentialVariation {} => (
            "can reach a listed source of variation, but declares `deterministic`".to_owned(),
            "read the value in the caller and pass it in, or use an operation that shows only its inputs, such as `BTreeMap` in place of a hash table"
                .to_owned(),
        ),
        Violation::Unknown { unknown } => {
            let affected = match unknown.dimension {
                UnknownDimension::Effects => "services",
                UnknownDimension::Allocation => "allocation",
                UnknownDimension::Waiting => "waiting",
                UnknownDimension::Variation => "variation",
                UnknownDimension::All => {
                    let declared = root.declared();
                    match (declared.no_block, declared.deterministic) {
                        (false, false) => "services and allocation",
                        (true, false) => "services, allocation and waiting",
                        (false, true) => "services, allocation and variation",
                        (true, true) => "services, allocation, waiting and variation",
                    }
                }
            };

            let advice = if unknown == UNREVIEWED_WAIT {
                "nobody has reviewed whether this operation can wait. Move it out of the contract"
            } else if unknown == UNREVIEWED_VARIATION {
                "nobody has reviewed whether this operation is a source of variation. Move it out of the contract"
            } else if unknown.dimension == UnknownDimension::Variation {
                "the operation shows the bytes or the address of a value. Read the value through its own type, or move the operation out of the contract"
            } else if finding.witnesses().iter().any(|witness| {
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
    let detail = match finding.violation() {
        Violation::Unknown { .. } => Detail::Unknown,
        _ => Detail::Reached,
    };
    write_places(out, root, finding.evidence(), detail)?;

    writeln!(out, "    help: {advice}")
}

/// What to say about the operation behind a call
#[derive(Clone, Copy, PartialEq, Eq)]
enum Detail {
    /// Only findings need an explanation
    None,
    Reached,
    Unknown,
}

fn write_places(
    out: &mut String,
    root: &RootReport,
    evidence: &Evidence,
    detail: Detail,
) -> fmt::Result {
    let places = evidence.witnesses().iter().take(super::DISPLAY_PLACES);
    let omitted = evidence.sources().get() - places.len() as u64;
    for witness in places {
        let (original, site) = witness.at_place();
        let step = witness.steps.get(witness.place);
        let kind = match step.map(|step| step.kind) {
            Some(EdgeKind::Call) => "calls ",
            Some(EdgeKind::TailCall) => "tail-calls ",
            Some(EdgeKind::Drop) => "drops ",
            None => "",
        };
        let cleanup = if step.is_some_and(|step| step.path == EdgePath::Cleanup) {
            " while unwinding"
        } else {
            ""
        };
        let name = if step.is_some_and(|step| step.kind == EdgeKind::Drop) {
            original.strip_prefix("drop of ").unwrap_or(original)
        } else {
            original
        };
        let name = short_name(name);
        write!(out, "    {kind}{name}{cleanup}{}", describe_site(site))?;
        if site.is_none() {
            let before = &witness.steps[..witness.place];
            if let Some(last) = last_call(before) {
                write!(out, " (last known call{})", position(last))?;
            } else {
                let caller = before.last().map_or(root.path().as_str(), |s| &s.callee);
                if caller != original && caller != name {
                    write!(out, " ({caller})")?;
                }
            }
        }
        writeln!(out)?;
        if let Some(step) = step {
            write_operation(out, witness, step, detail)?;
        }
        if let Some(help) = super::hash_seed_help(witness) {
            writeln!(out, "      note: {help}")?;
        }
    }
    if omitted != 0 {
        let noun = if omitted == 1 { "place" } else { "places" };
        writeln!(out, "    {omitted} more {noun} omitted")?;
    }
    Ok(())
}

/// Show what a dependency does without repeating the call or expanding ordinary library calls
fn write_operation(
    out: &mut String,
    witness: &Witness,
    call: &WitnessStep,
    detail: Detail,
) -> fmt::Result {
    let operation = &witness.operation;
    if witness.place + 1 == witness.steps.len()
        && (call.callee == *operation || short_name(&call.callee) == *operation)
    {
        return Ok(());
    }
    // a standard library method can call a dependency's Clone, Drop or other implementation
    let dependency = witness.steps[witness.place..]
        .iter()
        .find(|step| step.owner == Owner::Dependency);
    let verb = match detail {
        Detail::Unknown => "cannot follow",
        Detail::Reached if dependency.is_some() => "reaches",
        Detail::None | Detail::Reached => return Ok(()),
    };
    write!(out, "      {verb} {operation}")?;
    if call.owner == Owner::StandardLibrary
        && let Some(step) = dependency
        && step.callee != *operation
    {
        write!(out, " via {}", short_name(&step.callee))?;
    }
    if let Some(site) = &witness.site {
        write!(out, "{}", position(site))?;
    } else if let Some(site) = last_call(&witness.steps) {
        write!(out, " (last known call{})", position(site))?;
    }
    writeln!(out)
}

fn last_call(steps: &[WitnessStep]) -> Option<&SourceLocation> {
    steps.iter().rev().find_map(|step| step.site.as_ref())
}

/// A collection method stays recognizable without its concrete allocator and element type
fn short_name(name: &str) -> String {
    if let Some((owner, rest)) = name.split_once("::<")
        && !owner.contains(['<', '>', ' '])
        // an impl identifies the receiver. Removing it can name a different free function
        && !rest.starts_with("impl ")
        && !rest.contains("::<")
    {
        if rest.ends_with('>') && !rest.contains(">::") {
            return owner.to_owned();
        }
        if let Some((_, method)) = rest.rsplit_once(">::")
            && !method.contains(['<', '>', ':'])
        {
            return format!("{owner}::{method}");
        }
    }
    name.to_owned()
}

pub(super) fn describe_site(site: Option<&SourceLocation>) -> String {
    site.map_or_else(|| " in generated code".to_owned(), position)
}

pub(super) fn position(SourceLocation { file, line, column }: &SourceLocation) -> String {
    format!(" at {file}:{line}:{column}")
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
                describe_contract(expected),
                describe_contract(found),
            )?,
            InventoryMismatch::Watch { expected, found } => writeln!(
                out,
                "{code}: the crate-wide check follows other values than the reviewed ones\n  reviewed: {}\n  found:    {}",
                describe_watch(expected.as_ref()),
                describe_watch(found.as_ref()),
            )?,
        }
    }

    writeln!(
        out,
        "help: restore the contracts, or review the change and update the expectation file. \
         `cargo bloodlust review` shows the difference and updates the file"
    )?;
    writeln!(
        out,
        "result: not judged, the contracts differ from the expectation file"
    )
}

/// A dropped guard is easy to miss in a review, so it gets a remark
pub(super) fn describe_contract(contract: &Contract) -> String {
    let remark = match contract.allocation {
        AllocationPolicy::StaticOnly => " (checker only, no run-time guard)",
        _ => "",
    };
    format!("{contract}{remark}")
}

/// Returns the name that a plain enum has in the JSON report
pub(super) fn wire_name(value: &impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => "unnamed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::short_name;

    #[test]
    fn shortened_names_keep_the_receiver_and_method() {
        for name in [
            "scene::fast::<impl scene::Mesh>::draw",
            "scene::fast::<impl scene::Mesh>::draw::<u8>",
            "<scene::Mesh as scene::Paint>::draw",
            "scene::fast::<impl scene::Mesh>::draw::{closure#0}",
            "scene::Mesh::<u8>::draw::<u8>",
        ] {
            assert_eq!(short_name(name), name);
        }
        assert_eq!(
            short_name("alloc::vec::Vec::<u8>::push"),
            "alloc::vec::Vec::push"
        );
    }
}
