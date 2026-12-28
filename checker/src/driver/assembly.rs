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
    /// Pure, and the block also leaves the stack alone
    Registers,
    /// The block has no side effects and writes to no memory that other code can see
    Pure,
    /// The block can do anything
    Opaque,
}

impl Assembly {
    pub(super) fn read(options: InlineAsmOptions) -> Self {
        // the compiler rejects `pure` without one of the two, which the walk does not rely on
        if !options.contains(InlineAsmOptions::PURE)
            || !options.intersects(InlineAsmOptions::NOMEM | InlineAsmOptions::READONLY)
        {
            Self::Opaque
        } else if options.contains(InlineAsmOptions::NOSTACK) {
            Self::Registers
        } else {
            Self::Pure
        }
    }

    /// What the walk still does not know after the block
    ///
    /// Outputs that depend only on the inputs rule out a service and the heap. The compiler does
    /// not rule out an instruction that stops the processor for a while, so waiting stays open. An
    /// input can be an address, and an instruction can name the processor that it runs on, so
    /// variation stays open as well
    pub(super) const fn hidden(self) -> &'static [UnknownDimension] {
        match self {
            Self::Registers | Self::Pure => {
                &[UnknownDimension::Waiting, UnknownDimension::Variation]
            }
            Self::Opaque => &[super::rules::UNKNOWN_DIMENSION],
        }
    }

    /// Facts about counts and steps that stay unknown after the block
    ///
    /// A pure block cannot change an allocator or a buffer of the program. The memory promises
    /// cover only what other code can see, so without `nostack` the block can still copy a buffer
    /// into its own frame and move the contents there. It must return, but it can loop over its
    /// input for as long as it likes, so no promise gives a step
    pub(super) fn events(self) -> Vec<Event> {
        let hidden: &[Fact] = match self {
            Self::Registers => &[Fact::Steps],
            Self::Pure => &[
                Fact::Count(Metric::Copy),
                Fact::Count(Metric::Relocation),
                Fact::Steps,
            ],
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
