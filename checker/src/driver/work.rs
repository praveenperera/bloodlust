//! Boundaries of the step proof for reviewed library calls

use bloodlust_checker::{
    bounds::{Event, Fact},
    graph::UnknownReason,
};

use super::rules::{
    RuleMatch,
    facts::{Loops, Reviewed},
};

/// Keeps a rule that hides unreviewed loops from completing a proof
pub(super) fn record_rule(rule: &RuleMatch, events: &mut Vec<Event>) {
    if rule.loops() == Reviewed::Unreviewed {
        events.push(Event::Unknown(Fact::Steps, UnknownReason::OpaqueDependency));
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
    let Reviewed::As(Loops::Bounded(assumption)) = rule.loops() else {
        return None;
    };

    Some(Boundary {
        site,
        kind: Kind::Library {
            operation: rule.operation.clone(),
            assumption,
        },
    })
}
