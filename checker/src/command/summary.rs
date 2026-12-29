//! Plain text explanation of a result, which never relies on color

use std::{
    fmt::{self, Display, Formatter, Write},
    path::Path,
};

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
    machine::{
        BuildReport, ExecutableReport, ExecutableVerdict, Frame, Gap, GapReason, Judgment,
        PanicAnswer, PanicJudgment, PanicSite, RootPanic, RootStack, StackBound, StackEntry,
        TargetAnswers, TargetIdentity, TargetMismatch, UnitBuild,
    },
    policy::{AllocationCheckMode, AllocationPolicy, Conditions, Contract, PanicMode, RootPath},
    quantities::{Count, Movement, Position, Quantities},
    report::{
        CallerOperation, CheckReport, CheckScope, DiagnosticCode, DriverReport, Evidence, Finding,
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
            Verdict::RunTimeOnly => "run-time only",
            Verdict::Pass
                if root.declared().executable_clause().is_some()
                    || !matches!(root.declared().conditions, Conditions::None) =>
            {
                "pass (source only)"
            }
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

    write_assumptions(out, report)?;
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

    let roots = report
        .roots()
        .iter()
        .filter(|root| root.declared().checks_source())
        .count();
    writeln!(
        out,
        "scope: contracts only. Run `cargo build` to check code generation and linking."
    )?;
    let mut unjudged = Unjudged::default();
    unjudged.add(report);
    let has_conditions = report
        .roots()
        .iter()
        .any(|root| !matches!(root.declared().conditions, Conditions::None));
    if let Some(result) = report.obligations() {
        let mut pending = Vec::new();
        if has_conditions {
            pending.push("run-time checks not run".to_owned());
        }
        if !unjudged.is_empty() {
            pending.push(format!("{unjudged} not judged"));
        }
        return write_result(out, report, result, [violated, undecided, roots], &pending);
    }
    let noun = if roots == 1 { "contract" } else { "contracts" };
    match report.verdict() {
        Verdict::RunTimeOnly => writeln!(out, "result: no source checks requested"),
        Verdict::Pass if has_conditions => {
            let pending = if unjudged.is_empty() {
                String::new()
            } else {
                format!(", {unjudged} not judged")
            };
            writeln!(
                out,
                "result: source checks passed for {roots} {noun}, run-time checks not run{pending}"
            )
        }
        Verdict::Pass if !unjudged.is_empty() => {
            let verb = if roots == 1 { "holds" } else { "hold" };
            writeln!(
                out,
                "result: pass in the source, {roots} {noun} {verb} there. {unjudged} not judged"
            )
        }
        Verdict::Pass if roots == 1 => writeln!(out, "result: pass, 1 contract holds"),
        Verdict::Pass => writeln!(out, "result: pass, all {roots} contracts hold"),
        Verdict::Fail => writeln!(
            out,
            "result: fail, {violated} of {roots} {noun} violated, {undecided} could not be decided"
        ),
    }
}

fn describe_places(outcome: ObligationOutcome, places: usize) -> String {
    match outcome {
        ObligationOutcome::Pass => "every value is finished".to_owned(),
        ObligationOutcome::NoOwner => "no value to finish".to_owned(),
        ObligationOutcome::Fail if places == 1 => "1 place can lose a value".to_owned(),
        ObligationOutcome::Fail => format!("{places} places can lose a value"),
    }
}

/// Judges the contracts and the whole crate in one line, with what this run could not judge
fn write_result(
    out: &mut String,
    report: &DriverReport,
    result: &Obligations,
    [violated, undecided, roots]: [usize; 3],
    pending: &[String],
) -> fmt::Result {
    let is_empty = report.roots().is_empty();
    let verdict = match report.verdict() {
        Verdict::Pass if is_empty && !result.is_judged() => "nothing was judged",
        Verdict::RunTimeOnly => "nothing was judged",
        Verdict::Pass if pending.is_empty() => "pass",
        Verdict::Pass => "pass in the source",
        Verdict::Fail => "fail",
    };
    let contracts = match (roots, violated + undecided) {
        (0, _) if is_empty => "no contracts".to_owned(),
        (0, _) => "no source checks requested".to_owned(),
        (1, 0) => "1 contract holds".to_owned(),
        (_, 0) => format!("all {roots} contracts hold"),
        _ => format!(
            "{violated} of {roots} {} violated, {undecided} could not be decided",
            if roots == 1 { "contract" } else { "contracts" }
        ),
    };
    let places = result.findings().len();
    let crate_wide = describe_places(result.outcome(), places);
    let parts = std::iter::once(&contracts)
        .chain(pending)
        .chain([&crate_wide]);
    let parts = parts.map(String::as_str).collect::<Vec<_>>();

    writeln!(out, "result: {verdict}, {}", parts.join(", "))
}

/// Explains the answers about one executable
pub(super) fn describe_executable(report: &BuildReport) -> String {
    let mut text = String::new();
    // writing to a string cannot fail
    let _ = match report {
        BuildReport::Complete {
            report, not_built, ..
        } => write_executable(&mut text, report, not_built),
        BuildReport::InventoryMismatch { targets, .. } => {
            write_target_mismatches(&mut text, targets)
        }
    };

    text
}

/// Confirms that a file still has the results of its report
pub(super) fn describe_verified(report: &ExecutableReport, path: &Path) -> String {
    let mut text = String::new();
    let _ =
        write_answers(&mut text, report).and_then(|()| write_file_result(&mut text, report, path));

    text
}

fn write_executable(
    out: &mut String,
    report: &ExecutableReport,
    not_built: &[TargetIdentity],
) -> fmt::Result {
    write_answers(out, report)?;
    // Cargo builds a library before it knows whether the program mentions it
    let unlinked = report
        .targets()
        .iter()
        .filter(|target| !target.in_executable && target.build.entries().next().is_some());
    let unlinked = unlinked.map(|target| (&target.build.package, &target.build.target));
    let absent = not_built
        .iter()
        .map(|other| (&other.package, &other.target));
    for (package, target) in unlinked.chain(absent) {
        writeln!(
            out,
            "not judged: package `{package}`, {} has contracts about an executable, but it is no part of this one",
            describe_target(target)
        )?;
    }
    let duties = if report.obligations().next().is_some() {
        ", and values that must be finished in its sources"
    } else {
        " only"
    };
    writeln!(
        out,
        "scope: stack limits and `no_panic` in this file{duties}. Run `cargo bloodlust check` for all other clauses."
    )?;
    write_file_result(out, report, &report.path)
}

fn write_answers(out: &mut String, report: &ExecutableReport) -> fmt::Result {
    for target in report.targets() {
        let TargetAnswers {
            build,
            in_executable,
            stacks,
            panics,
        } = target;
        let obligations = build.obligations.as_ref().filter(|_| *in_executable);
        if stacks.is_empty() && panics.is_empty() && obligations.is_none() {
            continue;
        }
        writeln!(
            out,
            "bloodlust: package `{}`, {}, {} profile, features {}",
            build.package,
            describe_target(&build.target),
            report.profile(),
            describe_features(&build.features),
        )?;
        for root in stacks {
            write_stack(out, root, build)?;
        }
        for root in panics {
            write_panics(out, root, build)?;
        }
        if let Some(result) = obligations {
            obligations::write(out, result)?;
        }
    }
    // a reader who needs a program that keeps running must not take a pass for one
    if report.panics().next().is_some() {
        writeln!(
            out,
            "no_panic: a pass excludes the start of a Rust panic, also one that the function would catch. It does not exclude an abort, a failed allocation, an endless loop, a signal or too little stack."
        )?;
    }

    Ok(())
}

fn write_stack(out: &mut String, root: &RootStack, build: &UnitBuild) -> fmt::Result {
    let (path, limit) = (root.path(), root.limit());
    let code = root.code().map(DiagnosticCode::as_str).unwrap_or_default();
    match root.bound() {
        StackBound::Within { bytes, path: calls } => {
            if root.outcome() == Judgment::Pass {
                writeln!(out, "pass {path}")?;
                writeln!(out, "  stack: at most {bytes} of {limit} bytes")?;
            } else {
                writeln!(out, "FAIL {path}")?;
                writeln!(
                    out,
                    "  {code} the bound of {bytes} bytes exceeds the limit of {limit}"
                )?;
            }
            if root.via() == StackEntry::FunctionPointer {
                writeln!(
                    out,
                    "  the larger bound is for a call through a function pointer"
                )?;
            }
            for Frame { function, bytes } in calls {
                writeln!(out, "    {bytes:>6} {function}")?;
            }
        }
        StackBound::Unknown(gap) => {
            writeln!(out, "UNKNOWN {path}")?;
            writeln!(
                out,
                "  {code} no bound for the limit of {limit} bytes: {}",
                gap.reason
            )?;
            if root.via() == StackEntry::FunctionPointer {
                writeln!(out, "  a call through a function pointer has no bound")?;
            }
            for function in &gap.path {
                writeln!(out, "    {function}")?;
            }
            write_help(out, stack_help(gap, root, build))?;
        }
    }

    Ok(())
}

fn write_panics(out: &mut String, root: &RootPanic, build: &UnitBuild) -> fmt::Result {
    let path = root.path();
    let code = root.code().map(DiagnosticCode::as_str).unwrap_or_default();
    match root.answer() {
        PanicAnswer::Absent => {
            writeln!(out, "pass {path}")?;
            writeln!(out, "  no_panic: no path leads to a panic")
        }
        PanicAnswer::Conditional {
            requires, witness, ..
        } => {
            writeln!(out, "conditional {path}")?;
            writeln!(
                out,
                "  no_panic(if_valid): the caller must satisfy requires({requires})"
            )?;
            writeln!(out, "  valid input: {witness}")
        }
        PanicAnswer::Possible { sites, total, gap } => {
            writeln!(out, "FAIL {path}")?;
            let noun = if *total == 1 { "place" } else { "places" };
            writeln!(out, "  {code} a call can panic, {total} {noun} found")?;
            for PanicSite { path, sources, .. } in sites {
                let name = |SourceLocation { file, line, column }: &SourceLocation| {
                    format!("{file}:{line}:{column}")
                };
                let lines = sources.iter().map(name).collect::<Vec<_>>();
                let lines = if lines.is_empty() {
                    "unknown line".to_owned()
                } else {
                    lines.join(" or ")
                };
                writeln!(out, "    {lines}: {}", path.join(" -> "))?;
            }
            if *total > sites.len() {
                writeln!(out, "    and {} more", total - sites.len())?;
            }
            if let Some(gap) = gap {
                writeln!(out, "  also unknown: {gap}")?;
            }
            // a shared panic path need not identify which guard failed
            if let Some(contract) = contract_for(build, root.path()) {
                let (requires, ensures) = contract.conditions.expressions();
                let requires = requires.filter(|_| contract.no_panic != Some(PanicMode::IfValid));
                for (name, text) in [("requires", requires), ("ensures", ensures)] {
                    if let Some(text) = text {
                        writeln!(
                            out,
                            "  condition: {name}({text}) also counts if its check remains in this file"
                        )?;
                    }
                }
            }
            write_help(out, panic_help(root, build))
        }
        PanicAnswer::Unknown(gap) => {
            writeln!(out, "UNKNOWN {path}")?;
            writeln!(out, "  {code} a panic cannot be excluded: {}", gap.reason)?;
            for function in &gap.path {
                writeln!(out, "    {function}")?;
            }
            write_help(out, unknown_panic_help(gap, build))
        }
    }
}

fn write_help(out: &mut String, help: Option<&str>) -> fmt::Result {
    help.map_or(Ok(()), |help| writeln!(out, "  help: {help}"))
}

/// Says what a person can change about a panic, where that is known
fn panic_help(root: &RootPanic, build: &UnitBuild) -> Option<&'static str> {
    if contract_for(build, root.path()).is_some_and(has_guard) {
        return Some(
            "the run-time guard of this contract can panic. `no_alloc(static)` has no guard",
        );
    }

    is_unoptimized(build).then_some(NOT_OPTIMIZED)
}

fn unknown_panic_help(gap: &Gap, build: &UnitBuild) -> Option<&'static str> {
    if is_unoptimized(build) {
        return Some(NOT_OPTIMIZED);
    }
    if gap.path.iter().any(|name| name.contains("alloc::rust_oom")) {
        return Some(
            "a failed allocation calls a hook that the program can replace. `try_reserve` returns an error instead",
        );
    }
    match gap.reason {
        GapReason::Import(_) => Some(LIBRARY_CODE),
        GapReason::IndirectCall | GapReason::IndirectJump => Some(OPEN_CALL),
        _ => None,
    }
}

const NOT_OPTIMIZED: &str = "this build is not optimized, so checks that never fail are still there. `--release` removes most of them";
const LIBRARY_CODE: &str = "code in a dynamic library cannot be followed. Avoid this call";
const OPEN_CALL: &str = "a call through a function pointer or trait object can lead anywhere. Use a direct or generic call";

fn is_unoptimized(build: &UnitBuild) -> bool {
    build.inputs.optimize == "No"
}

fn contract_for<'a>(build: &'a UnitBuild, path: &RootPath) -> Option<&'a Contract> {
    build
        .contracts
        .iter()
        .find(|known| known.path == *path)
        .map(|known| &known.contract)
}

/// Whether the macro added an allocation guard
fn has_guard(contract: &Contract) -> bool {
    matches!(
        contract.allocation.check_mode(),
        AllocationCheckMode::RuntimeOnly | AllocationCheckMode::StaticZeroAndRuntime
    )
}

/// Says what a person can change about a missing bound, where that is known
fn stack_help(gap: &Gap, root: &RootStack, build: &UnitBuild) -> Option<&'static str> {
    if is_unoptimized(build) {
        return Some("this build is not optimized. `--release` usually gives a bound");
    }
    if gap.path.iter().any(|name| name.contains("panicking::")) {
        let contract = contract_for(build, root.path())?;
        return Some(if !matches!(contract.conditions, Conditions::None) {
            "a path that can panic has no bound. This includes any condition check that can still fail in this build"
        } else if has_guard(contract) {
            "a path that can panic has no bound, and the run-time guard of this contract can panic. `no_alloc(static)` has no guard"
        } else {
            "a path that can panic has no bound. Remove the panic, for example with `get` instead of an index"
        });
    }

    match &gap.reason {
        GapReason::Import(name) if name.starts_with("mem") => Some(
            "clearing or copying many bytes calls the C library. A small fixed size needs no call",
        ),
        GapReason::Import(_) => Some(LIBRARY_CODE),
        GapReason::IndirectCall | GapReason::IndirectJump => Some(OPEN_CALL),
        GapReason::Recursion => Some("replace the recursion with a loop"),
        _ => None,
    }
}

fn kept(limits: usize, panics: usize, conditional: usize) -> String {
    let stack_noun = if limits == 1 {
        "stack limit"
    } else {
        "stack limits"
    };
    let answers = if conditional > 0 {
        let mut parts = vec![format!("{conditional} conditional `no_panic`")];
        let unconditional = panics - conditional;
        if unconditional > 0 {
            parts.push(format!("{unconditional} unconditional"));
        }
        if limits > 0 {
            parts.push(format!("{limits} {stack_noun} met"));
        }
        parts.join(", ")
    } else {
        match (limits, panics) {
            (1, 0) => "1 stack limit holds".to_owned(),
            (_, 0) => format!("all {limits} stack limits hold"),
            (0, 1) => "1 `no_panic` holds".to_owned(),
            (0, _) => format!("all {panics} `no_panic` hold"),
            _ => format!("{limits} {stack_noun} and {panics} `no_panic` hold"),
        }
    };
    format!("{answers} in this file")
}

fn write_file_result(out: &mut String, report: &ExecutableReport, path: &Path) -> fmt::Result {
    let limits = report.stacks().count();
    let panics = report.panics().count();
    let stack_noun = if limits == 1 {
        "stack limit"
    } else {
        "stack limits"
    };
    let conditional = report
        .panics()
        .filter(|root| root.outcome() == PanicJudgment::Conditional)
        .count();
    let is_kept = report.stacks().all(|root| root.outcome() == Judgment::Pass)
        && report.panics().all(|root| {
            matches!(
                root.outcome(),
                PanicJudgment::Pass | PanicJudgment::Conditional
            )
        });
    let answers = if is_kept {
        kept(limits, panics, conditional)
    } else {
        let mut parts = Vec::new();
        if limits > 0 {
            let count = |judgment| {
                let outcomes = report.stacks().map(RootStack::outcome);
                outcomes.filter(|outcome| *outcome == judgment).count()
            };
            parts.push(format!(
                "{} of {limits} {stack_noun} exceeded, {} without a bound",
                count(Judgment::Exceeded),
                count(Judgment::Unknown)
            ));
        }
        if panics > 0 {
            let count = |judgment| {
                let outcomes = report.panics().map(RootPanic::outcome);
                outcomes.filter(|outcome| *outcome == judgment).count()
            };
            parts.push(format!(
                "{} of {panics} `no_panic` with a path to a panic, {} could not be decided",
                count(PanicJudgment::Finding),
                count(PanicJudgment::Unknown)
            ));
            if conditional > 0 {
                parts.push(format!("{conditional} conditional"));
            }
        }
        parts.join(", ")
    };
    let verdict = match report.verdict() {
        ExecutableVerdict::Pass => "pass",
        ExecutableVerdict::Conditional => "conditional",
        ExecutableVerdict::Fail => "fail",
    };
    let outcomes = report.obligations().map(Obligations::outcome);
    let duties = outcomes.reduce(|one, other| match (one, other) {
        (ObligationOutcome::Fail, _) | (_, ObligationOutcome::Fail) => ObligationOutcome::Fail,
        (ObligationOutcome::Pass, _) | (_, ObligationOutcome::Pass) => ObligationOutcome::Pass,
        (ObligationOutcome::NoOwner, ObligationOutcome::NoOwner) => ObligationOutcome::NoOwner,
    });
    let places = report.obligations().map(|result| result.findings().len());
    let duties = duties
        .map(|outcome| format!(", {}", describe_places(outcome, places.sum())))
        .unwrap_or_default();
    writeln!(out, "result: {verdict}, {answers}{duties}")?;
    writeln!(out, "file: {}", path.display())?;
    writeln!(out, "sha256: {}", report.executable())
}

fn write_target_mismatches(out: &mut String, targets: &[TargetMismatch]) -> fmt::Result {
    for target in targets {
        writeln!(
            out,
            "bloodlust: package `{}`, {}",
            target.package,
            describe_target(&target.target)
        )?;
        write_differences(out, target.mismatches.as_slice())?;
    }
    write_mismatch_result(out)
}

/// Counts the clauses that only a finished executable can answer
#[derive(Default)]
pub(super) struct Unjudged {
    stack: usize,
    no_panic: usize,
    if_valid: usize,
}

impl Unjudged {
    pub(super) fn add(&mut self, report: &DriverReport) {
        for contract in report.roots().iter().map(RootReport::declared) {
            self.stack += usize::from(contract.stack.is_some());
            self.no_panic += usize::from(contract.no_panic == Some(PanicMode::Always));
            self.if_valid += usize::from(contract.no_panic == Some(PanicMode::IfValid));
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.stack + self.no_panic + self.if_valid == 0
    }
}

/// Subject and verb, as in "1 stack limit was"
impl Display for Unjudged {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let counts = [
            (self.stack, "stack limit", "stack limits"),
            (self.no_panic, "`no_panic`", "`no_panic`"),
            (
                self.if_valid,
                "`no_panic(if_valid)`",
                "`no_panic(if_valid)`",
            ),
        ];
        let named = counts
            .iter()
            .filter(|(count, ..)| *count > 0)
            .map(|(count, one, many)| format!("{count} {}", if *count == 1 { one } else { many }))
            .collect::<Vec<_>>();
        let verb = if self.stack + self.no_panic + self.if_valid == 1 {
            "was"
        } else {
            "were"
        };

        write!(f, "{} {verb}", named.join(" and "))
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

pub(super) fn write_root(out: &mut String, root: &RootReport) -> fmt::Result {
    let (requires, ensures) = root.declared().conditions.expressions();
    for (name, text) in [("requires", requires), ("ensures", ensures)] {
        if let Some(text) = text {
            writeln!(out, "  {name}({text}): run-time check, not run")?;
        }
    }
    if !root.declared().checks_source() {
        return writeln!(
            out,
            "  no source claims about services, allocation or other operations"
        );
    }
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
        let mut cycles = Vec::new();
        if let Some(counts) = returns {
            write_count(
                out,
                &mut cycles,
                "allocation requests on return",
                &counts.allocations,
            )?;
            write_count(out, &mut cycles, "logical copies on return", &counts.copies)?;
            write_count(
                out,
                &mut cycles,
                "relocations on return",
                &counts.relocations,
            )?;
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
            &mut cycles,
            "allocation requests including unwind and unfinished calls",
            &prefixes.allocations,
        )?;
        write_count(
            out,
            &mut cycles,
            "logical copies on all paths (independent of machine traffic)",
            &prefixes.copies,
        )?;
        write_count(
            out,
            &mut cycles,
            "relocations on all paths",
            &prefixes.relocations,
        )?;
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
                Coverage::Unticked { places, .. } => {
                    let sources = describe_sources(places);
                    writeln!(
                        out,
                        "  BL105 loop or recursion can skip every successful tick, in {sources}"
                    )?;
                    write_places(out, root, places, Detail::Reached)?;
                }
                Coverage::Unknown { reason, at, cycles } => {
                    writeln!(
                        out,
                        "  {} unknown step coverage ({})",
                        reason.code().as_str(),
                        wire_name(reason)
                    )?;
                    write_path(out, std::slice::from_ref(at))?;
                    if !cycles.is_empty() {
                        writeln!(
                            out,
                            "  known cycles without a charge: {}. Use `--json <path>` for the paths",
                            cycles.len()
                        )?;
                    }
                }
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
    if let Some(limit) = root.declared().stack {
        writeln!(
            out,
            "  stack: the limit of {limit} {} was not judged. `cargo bloodlust build` judges it in the finished executable",
            if limit == 1 { "byte" } else { "bytes" }
        )?;
    }
    if let Some(mode) = root.declared().no_panic {
        writeln!(
            out,
            "  {}: was not judged. `cargo bloodlust build` judges it in the finished executable",
            mode.name()
        )?;
    }

    Ok(())
}

#[derive(PartialEq, Eq)]
struct CycleNote<'a> {
    recursive: bool,
    counted: Option<&'a Position>,
    other: Option<&'a SourceLocation>,
}

impl<'a> CycleNote<'a> {
    fn new(recursive: bool, cycle: &'a [Position]) -> Self {
        // the walk starts at the transfer that can add work, not necessarily the loop header
        let counted = cycle.first();
        let site = counted.and_then(|point| point.site.as_ref());
        let mut locations = cycle.iter().filter_map(|point| point.site.as_ref());
        let other = if recursive {
            locations.find(|&next| Some(next) != site)
        } else {
            locations
                .filter(|next| site.is_none_or(|start| start.file == next.file))
                .min_by_key(|next| (next.line, next.column))
                .filter(|&next| Some(next) != site)
        };
        Self {
            recursive,
            counted,
            other,
        }
    }
}

fn write_count<'a>(
    out: &mut String,
    cycles: &mut Vec<CycleNote<'a>>,
    label: &str,
    count: &'a Count,
) -> fmt::Result {
    write!(out, "  {label}: ")?;
    match count {
        Count::Finite { maximum } => writeln!(out, "at most {maximum}"),
        Count::Repeated { recursive, cycle } => {
            let kind = if *recursive { "recursion" } else { "loop" };
            let note = CycleNote::new(*recursive, cycle);
            if let Some(index) = cycles.iter().position(|seen| *seen == note) {
                return writeln!(out, "no bound, {kind} {}", index + 1);
            }
            writeln!(out, "no bound, {kind} {}", cycles.len() + 1)?;
            write!(out, "    counted")?;
            match note.counted {
                Some(Position {
                    site: Some(site), ..
                }) => write!(out, "{}", position(site))?,
                Some(point) => write!(out, " in {} (generated code)", point.function)?,
                None => write!(out, " at an unknown location")?,
            }
            if let Some(other) = note.other {
                write!(out, ", {kind} also{}", position(other))?;
            }
            cycles.push(note);
            writeln!(out, " (full path in `--json`)")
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
        writeln!(
            out,
            "    {omitted} more {noun} omitted. Use `--json <path>` for all places"
        )?;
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

pub(super) fn write_assumptions(out: &mut String, report: &DriverReport) -> fmt::Result {
    let assumptions = report
        .assumptions()
        .iter()
        .map(wire_name)
        .collect::<Vec<_>>();
    if assumptions.is_empty() {
        return Ok(());
    }
    writeln!(out, "assumes: {}", assumptions.join(", "))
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
    write_differences(out, mismatches)?;
    write_mismatch_result(out)
}

pub(super) fn write_differences(out: &mut String, mismatches: &[InventoryMismatch]) -> fmt::Result {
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

    Ok(())
}

pub(super) fn write_mismatch_result(out: &mut String) -> fmt::Result {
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
    use super::{kept, short_name};

    #[test]
    fn kept_answers_leave_out_zero() {
        for (limits, panics, conditional, expected) in [
            (0, 1, 1, "1 conditional `no_panic`"),
            (0, 2, 2, "2 conditional `no_panic`"),
            (0, 2, 1, "1 conditional `no_panic`, 1 unconditional"),
            (1, 1, 1, "1 conditional `no_panic`, 1 stack limit met"),
            (
                2,
                3,
                1,
                "1 conditional `no_panic`, 2 unconditional, 2 stack limits met",
            ),
            (1, 0, 0, "1 stack limit holds"),
            (0, 1, 0, "1 `no_panic` holds"),
            (2, 2, 0, "2 stack limits and 2 `no_panic` hold"),
        ] {
            let text = kept(limits, panics, conditional);
            assert_eq!(text, format!("{expected} in this file"));
        }
    }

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
