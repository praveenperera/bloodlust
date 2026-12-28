//! Words for the result of the crate-wide check, shared by the terminal and compiler messages

use std::fmt::{self, Write};

use super::{
    DISPLAY_PLACES,
    summary::{describe_site, position, wire_name},
};
use crate::{
    graph::duty::{Escape, LossReason},
    policy::{Followed, MustFinish, Watch},
    report::{LostValue, ObligationOutcome, Obligations},
};

/// Collections that keep a drop path even when nothing is left inside
const COLLECTIONS: [&str; 7] = [
    "::vec::Vec<",
    "::vec::Vec::<",
    "::IntoIter<",
    "::Drain<",
    "::VecDeque<",
    "::BTreeMap<",
    "::HashMap<",
];

/// Problem and advice for one finding
pub struct Loss {
    /// What happens to the value
    pub problem: String,
    /// What to write instead
    pub advice: &'static str,
}

/// Explains why a value can be lost
pub fn describe_loss(lost: &LostValue) -> Loss {
    let operation = lost.operation.as_str();
    let is_collection = lost
        .steps
        .iter()
        .any(|step| COLLECTIONS.iter().any(|name| step.contains(name)));
    let (problem, advice) = match lost.reason {
        LossReason::Dropped if is_collection => (
            format!("can drop a collection with an unfinished value ({operation})"),
            "a collection drops what is left in it, also after a loop took everything out. Empty a vector with `bloodlust::linear::drain`, or keep the values in a `bloodlust::linear::Queue`",
        ),
        LossReason::Dropped if lost.subject == Followed::Library(MustFinish::BufWriter) => (
            format!("can drop a writer and hide the error of its last write ({operation})"),
            "end it with `bloodlust::linear::finish_writer`, or handle the error of `into_inner` with `into_parts`",
        ),
        LossReason::Dropped if lost.subject == Followed::Library(MustFinish::JoinHandle) => (
            format!("can drop the handle of a thread that nobody joined ({operation})"),
            "call `join` on every path, or return the handle to the caller",
        ),
        LossReason::Dropped => (
            format!("can drop an unfinished value ({operation})"),
            "finish the value on every path, also before `?`, or return it to the caller together with the error",
        ),
        LossReason::Escaped(escape) => (
            format!("gives an unfinished value away ({operation})"),
            match escape {
                Escape::Forgotten | Escape::Leaked | Escape::RawOwnership => {
                    "nothing runs at the end of the value from here on. Move the value itself instead"
                }
                Escape::TypeErasure => {
                    "a trait object no longer says that its value must be finished. Use a generic parameter or an enum"
                }
                Escape::SharedOwnership => {
                    "a shared value can live forever. Give it one owner, such as a scoped thread or a `bloodlust::linear::Queue`"
                }
                Escape::Static => {
                    "a static or a pointer in a constant can keep the value forever. Create it in the function that finishes it"
                }
            },
        ),
        LossReason::Unknown(reason) => (
            format!(
                "hands an unfinished value to code that cannot be followed, because of `{}` ({operation})",
                wire_name(&reason)
            ),
            match reason {
                crate::graph::UnknownReason::Coroutine => {
                    "create and finish the value in a function that is not async, even if you finish it before the first `await`"
                }
                _ => {
                    "finish the value first, or replace the operation with a direct call that can be followed"
                }
            },
        ),
    };

    Loss { problem, advice }
}

/// Lists the values of the crate-wide check, or says that there are none
pub(super) fn describe_watch(watch: Option<&Watch>) -> String {
    watch.map_or_else(|| "nothing".to_owned(), Watch::to_string)
}

pub(super) fn write(out: &mut String, result: &Obligations) -> fmt::Result {
    let label = match result.outcome() {
        ObligationOutcome::Pass => "pass",
        ObligationOutcome::NoOwner => "NOT JUDGED",
        ObligationOutcome::Fail => "FAIL",
    };
    writeln!(out, "{label} whole crate, must finish: {}", result.watch())?;
    match result.outcome() {
        ObligationOutcome::NoOwner => writeln!(
            out,
            "  note: no function of this crate holds such a value, so there was nothing to judge"
        )?,
        ObligationOutcome::Pass => writeln!(
            out,
            "  proven: no value is lost on a normal path, in {} of {} functions that hold one",
            result.owners(),
            result.functions()
        )?,
        ObligationOutcome::Fail => {}
    }
    for lost in result.findings() {
        write_loss(out, lost)?;
    }
    for open in result.open() {
        let operations = open.operations.iter().cloned().collect::<Vec<_>>();
        writeln!(
            out,
            "  note: {} is generic and leaves this to its caller: {}. The checker found no use with such a value in this crate",
            open.function,
            operations.join(", ")
        )?;
    }

    Ok(())
}

fn write_loss(out: &mut String, lost: &LostValue) -> fmt::Result {
    let Loss { problem, advice } = describe_loss(lost);
    writeln!(
        out,
        "  {}: {} {problem}{}",
        lost.reason.code().as_str(),
        lost.function,
        describe_site(lost.site.as_ref())
    )?;
    if let Some(origin) = &lost.origin {
        writeln!(out, "    created or received{}", position(origin))?;
    }
    write_way(out, "reached through", &lost.callers)?;
    write_way(out, "lost inside", &lost.steps)?;

    writeln!(out, "    help: {advice}")
}

/// Shows both ends of a long way, because the start is in the crate and the end is the loss
fn write_way(out: &mut String, label: &str, names: &[String]) -> fmt::Result {
    if names.is_empty() {
        return Ok(());
    }
    writeln!(out, "    {label}")?;
    let (start, rest) = names.split_at(names.len().min(DISPLAY_PLACES));
    let (omitted, end) = rest.split_at(rest.len().saturating_sub(1));
    for name in start {
        writeln!(out, "      {name}")?;
    }
    if !omitted.is_empty() {
        writeln!(out, "      {} more", omitted.len())?;
    }
    for name in end {
        writeln!(out, "      {name}")?;
    }

    Ok(())
}
