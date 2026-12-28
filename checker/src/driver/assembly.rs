//! What the checker takes from the options of an `asm!` block
//!
//! The service walk and the count projection both read this type, so they cannot disagree about
//! the same block

use bloodlust_checker::{
    bounds::{Event, Fact, Metric},
    graph::{UnknownDimension, UnknownReason},
};
use rustc_ast::InlineAsmOptions;

/// Promise that the author of a block made to the compiler
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Assembly {
    /// The block writes nothing but its outputs and has no side effects
    Pure,
    /// The block can do anything
    Opaque,
}

impl Assembly {
    pub(super) fn read(options: InlineAsmOptions) -> Self {
        // the compiler rejects `pure` without one of the two, which the walk does not rely on
        if options.contains(InlineAsmOptions::PURE)
            && options.intersects(InlineAsmOptions::NOMEM | InlineAsmOptions::READONLY)
        {
            Self::Pure
        } else {
            Self::Opaque
        }
    }

    /// What the walk still does not know after the block
    ///
    /// Outputs that depend only on the inputs rule out a service and the heap. The compiler does
    /// not rule out an instruction that stops the processor for a while, so waiting stays open
    pub(super) const fn hidden(self) -> UnknownDimension {
        match self {
            Self::Pure => UnknownDimension::Waiting,
            Self::Opaque => super::rules::UNKNOWN_DIMENSION,
        }
    }

    /// Facts about counts and steps that stay unknown after the block
    ///
    /// A pure block cannot write to a buffer or change the state of an allocator. It must return,
    /// but it can loop over its input for as long as it likes, so the promise gives no step
    pub(super) fn events(self) -> Vec<Event> {
        let hidden: &[Fact] = match self {
            Self::Pure => &[Fact::Steps],
            Self::Opaque => &[
                Fact::Count(Metric::Allocation),
                Fact::Count(Metric::Copy),
                Fact::Count(Metric::Relocation),
                Fact::Steps,
            ],
        };
        hidden
            .iter()
            .map(|&fact| Event::Unknown(fact, UnknownReason::InlineAssembly))
            .collect()
    }
}
