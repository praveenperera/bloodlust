use thiserror::Error;

use crate::graph::{Graph, NodeId, SourceLocation, UnknownReason};

/// Index in one function's block list, starting at zero
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockId {
    /// Instance that owns this block
    pub function: NodeId,
    /// Position in [`Body::blocks`]
    pub index: usize,
}

/// Quantity to bound
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    /// One request to the heap
    Allocation,
    /// One logical buffer copy
    Copy,
    /// One movement of buffer contents
    Relocation,
}

/// Fact that a missing rule can hide
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fact {
    /// A specific event count
    Count(Metric),
    /// Whether the operation itself can run a cycle without a charge
    Steps,
}

/// An operation before the block's final transfer
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// One occurrence
    Count(Metric),
    /// Emit one per affected fact, and include all possible successors
    Unknown(Fact, UnknownReason),
}

/// Local control transfer, including a cleanup after an operation that can panic
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// Ordinary successor
    Normal(BlockId),
    /// Unwind successor
    Unwind(BlockId),
}

impl Edge {
    pub(super) fn target(self) -> BlockId {
        match self {
            Self::Normal(id) | Self::Unwind(id) => id,
        }
    }
}

/// Last operation of a block
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Return to the normal continuation
    Return,
    /// Resume unwinding in the caller
    Unwind,
    /// Stop execution without returning or unwinding
    Stop,
    /// One or more possible successors
    Branch(Edge, Vec<Edge>),
    /// Charge the caller's budget only on success
    Tick {
        /// At least one unit was spent
        success: BlockId,
        /// No unit was spent
        failure: BlockId,
    },
    /// Invoke another instance, including a destructor
    Call {
        /// Instance in the same graph
        callee: NodeId,
        /// Successor after a normal return, absent for a diverging call
        normal: Option<BlockId>,
        /// Cleanup, or an explicit unwind or stop block
        unwind: BlockId,
    },
}

/// A straight line of events ending in a control transfer
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Source position of the transfer when available
    pub site: Option<SourceLocation>,
    /// Events in execution order
    pub events: Vec<Event>,
    /// How this block ends
    pub end: End,
}

/// Description of one function instance
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    /// Block zero is the entry
    pub blocks: Vec<Block>,
    /// Enforced request limit covering the entire normal return, if established
    ///
    /// Supply only for the guarded region. Expose work outside it separately, including
    /// parameter drops. Include possible guard panics as unwind paths in the region
    pub return_budget: Option<u64>,
}

/// Error while resolving descriptions in one instance namespace
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum InputError {
    /// No such instance in the graph
    #[error("unknown instance {0:?}")]
    Foreign(NodeId),
    /// An instance must have only one description
    #[error("duplicate body for {0:?}")]
    Duplicate(NodeId),
    /// A description needs an entry
    #[error("missing entry in {0:?}")]
    Empty(NodeId),
    /// The destination is missing or belongs to a different function
    #[error("invalid local transfer from {0:?} to {1:?}")]
    Target(BlockId, BlockId),
}

/// Immutable, resolved input with one slot per graph instance
pub struct Program {
    pub(super) entries: Vec<Option<usize>>,
    pub(super) blocks: Vec<(BlockId, Option<Block>)>,
    pub(super) budgets: Vec<Option<u64>>,
}

impl Program {
    /// Resolves every transfer and gives each absent instance an unknown summary
    ///
    /// Use handles from a single [`Graph`]. Like the graph itself, handles identify instances
    /// by index, so equal indices from different graphs cannot be distinguished.
    ///
    /// # Errors
    ///
    /// Rejects repeated or empty bodies, out-of-range instances and invalid local transfers
    pub fn new(
        graph: &Graph,
        bodies: impl IntoIterator<Item = (NodeId, Body)>,
    ) -> Result<Self, InputError> {
        let size = graph.nodes().len();
        let mut slots = vec![None; size];
        let mut referenced = vec![None; size];
        for (function, body) in bodies {
            let slot = slots
                .get_mut(function.index())
                .ok_or(InputError::Foreign(function))?;
            if slot.is_some() {
                return Err(InputError::Duplicate(function));
            }
            if body.blocks.is_empty() {
                return Err(InputError::Empty(function));
            }
            for (index, block) in body.blocks.iter().enumerate() {
                let from = BlockId { function, index };
                let local = |to: BlockId| {
                    if to.function == function && to.index < body.blocks.len() {
                        Ok(())
                    } else {
                        Err(InputError::Target(from, to))
                    }
                };
                match &block.end {
                    End::Branch(first, rest) => {
                        local(first.target())?;
                        for edge in rest {
                            local(edge.target())?;
                        }
                    }
                    End::Tick { success, failure } => {
                        local(*success)?;
                        local(*failure)?;
                    }
                    End::Call {
                        callee,
                        normal,
                        unwind,
                    } => {
                        *referenced
                            .get_mut(callee.index())
                            .ok_or(InputError::Foreign(*callee))? = Some(*callee);
                        if let Some(target) = normal {
                            local(*target)?;
                        }
                        local(*unwind)?;
                    }
                    End::Return | End::Unwind | End::Stop => {}
                }
            }
            *slot = Some((function, body));
        }
        let mut entries = vec![None; size];
        let mut budgets = vec![None; size];
        let mut blocks = Vec::new();
        for (i, slot) in slots.into_iter().enumerate() {
            if let Some((function, body)) = slot {
                entries[i] = Some(blocks.len());
                budgets[i] = body.return_budget;
                blocks.extend(
                    body.blocks
                        .into_iter()
                        .enumerate()
                        .map(|(index, block)| (BlockId { function, index }, Some(block))),
                );
            } else if let Some(function) = referenced[i] {
                // a missing call can return or unwind and can hide every kind of event
                entries[i] = Some(blocks.len());
                blocks.push((BlockId { function, index: 0 }, None));
            }
        }
        Ok(Self {
            entries,
            blocks,
            budgets,
        })
    }

    /// Resolves a witness position, returning nothing for a missing description
    pub fn block(&self, id: BlockId) -> Option<&Block> {
        let base = (*self.entries.get(id.function.index())?)?;
        let (actual, block) = self.blocks.get(base.checked_add(id.index)?)?;
        (*actual == id).then_some(block.as_ref()).flatten()
    }

    pub(super) fn entry(&self, id: NodeId) -> usize {
        self.entries[id.index()].expect("resolved instance")
    }
}
