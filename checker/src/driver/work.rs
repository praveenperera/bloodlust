//! Boundaries of the step proof for reviewed library calls

use bloodlust_checker::{
    bounds::{Event, Fact},
    graph::UnknownReason,
};

use super::rules::RuleMatch;

/// The UTF-8 scan advances by a byte or a word, and the substring search advances
/// either a needle index or the search window. Both inputs are finite slices
pub(super) fn review(rule: &RuleMatch, events: &mut Vec<Event>) -> Option<&'static str> {
    match rule.id.as_str() {
        // storage without a destructor runs only the initializer and displaced value edges
        "tls::register" if !rule.may_allocate => None,
        "alloc::string-clone" => Some("bounded by the byte length of the string"),
        "support::text-scan" => Some("bounded by the input slices"),
        "support::number-text" | "support::integer-arithmetic" => {
            Some("bounded by the integer width")
        }
        "support::memory-intrinsic"
            if matches!(
                rule.operation.as_str(),
                "core::intrinsics::copy"
                    | "core::intrinsics::copy_nonoverlapping"
                    | "core::intrinsics::write_bytes"
                    | "core::intrinsics::compare_bytes"
                    | "core::intrinsics::volatile_copy_memory"
                    | "core::intrinsics::volatile_copy_nonoverlapping_memory"
            ) =>
        {
            Some("bounded by the length argument")
        }
        "support::memory-intrinsic"
        | "support::zero-sized"
        | "format::argument"
        | "support::panic-machinery"
        | "support::storage-exhaustion"
        | "support::process-termination"
        | "support::deallocate"
        | "support::error-kind"
        | "support::cpu-features"
        | "support::time-arithmetic"
        | "alloc::global-alloc"
        | "alloc::global-alloc-zeroed"
        | "alloc::global-grow"
        | "alloc::global-realloc"
        | "alloc::global-shrink"
        | "alloc::box-new"
        | "alloc::system-alloc"
        | "alloc::system-alloc-zeroed"
        | "alloc::system-grow"
        | "alloc::system-realloc"
        | "meter::enter-budget"
        | "meter::budget-guard-drop" => None,
        _ => {
            events.push(Event::Unknown(Fact::Steps, UnknownReason::OpaqueDependency));
            None
        }
    }
}

#[derive(Debug)]
pub(super) struct Boundary {
    pub(super) site: Option<bloodlust_checker::graph::SourceLocation>,
    pub(super) kind: Kind,
}

#[derive(Debug)]
pub(super) enum Kind {
    Fresh,
    Library {
        operation: String,
        assumption: &'static str,
    },
}

pub(super) fn boundary(
    rule: &RuleMatch,
    site: Option<bloodlust_checker::graph::SourceLocation>,
) -> Option<Boundary> {
    let assumption = review(rule, &mut Vec::new())?;
    Some(Boundary {
        site,
        kind: Kind::Library {
            operation: rule.operation.clone(),
            assumption,
        },
    })
}
