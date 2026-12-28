//! Follows the code of one entry and everything it calls, and adds up the stack

use std::{
    collections::{BTreeMap, BTreeSet, btree_map},
    fmt::{self, Display, Formatter},
};

use iced_x86::{Decoder, DecoderOptions, Register};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{
    image::Image,
    state::{CALLEE_SAVED, State},
    step::{Flow, Machine, unsupported},
    value::StackAddress,
};

/// Bytes of a return address
const RETURN_ADDRESS: u64 = 8;

/// Most functions between the entry and the deepest one
const MAX_CALLS: usize = 128;

/// Most blocks that are followed in one function, counting each round of a loop
const MAX_BLOCKS: usize = 100_000;

/// Most stack pointers at one block, which allows a probe loop to reserve four megabytes
const MAX_DEPTHS: usize = 1024;

/// Rounds of a loop before numbers that still change count as unknown
const MAX_ROUNDS: usize = 16;

/// Bytes that one function can use below the stack pointer at its entry
///
/// The return address of the entry itself belongs to the caller and does not count
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum StackBound {
    /// No execution uses more
    Within {
        /// Largest use
        bytes: u64,
        /// Calls that lead there, whose bytes add up to the bound
        path: Vec<Frame>,
    },
    /// Some code could not be followed, so nothing limits the use
    Unknown(Gap),
}

/// Function on the path to the deepest point
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    /// Function name, or its address in a stripped executable
    pub function: String,
    /// Bytes that it uses at this point, including the return address of the call that it makes
    pub bytes: u64,
}

/// First code that could not be followed
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    /// What is missing
    pub reason: GapReason,
    /// Address of the instruction, as the linker laid out the file
    pub address: u64,
    /// Functions from the entry to that instruction
    pub path: Vec<String>,
}

/// Why no bound exists
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "detail",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub enum GapReason {
    /// Code in a dynamic library
    #[error("`{0}` comes from another file")]
    Import(String),
    /// Call through a value with unknown targets
    #[error("the targets of this call are not known")]
    IndirectCall,
    /// Jump through a value with unknown targets
    #[error("the targets of this jump are not known")]
    IndirectJump,
    /// Function that is active more than once
    #[error("the function can call itself")]
    Recursion,
    /// Change of the stack pointer by an unknown number of bytes
    #[error("the stack pointer changes by an unknown amount")]
    StackPointer,
    /// Instruction whose effect on the stack is not modeled
    #[error("the effect of `{0}` is not known")]
    Instruction(String),
    /// Bytes that are no instruction or not executable
    #[error("no valid instruction is here")]
    InvalidCode,
    /// Return with something left on the stack
    #[error("the function returns with another stack pointer than it started with")]
    UnbalancedReturn,
    /// Call that breaks the promise of the ABI to the callee
    #[error("the stack is not aligned at this call")]
    MisalignedCall,
    /// Write over the address that the function returns to
    #[error("the function writes over its return address")]
    ReturnAddress,
    /// More code than the limits of the reader allow
    #[error("the code is too large to follow")]
    Limit,
    /// Frame record of the compiler that contradicts the instructions
    #[error("the compiler recorded a frame of {record} bytes, but the instructions use {bytes}")]
    Record {
        /// Bytes in the record of LLVM
        record: u64,
        /// Bytes that the instructions of this function use
        bytes: u64,
    },
}

/// Answer to the question whether an entry stays within a limit
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Judgment {
    /// No execution uses more than the limit
    Pass,
    /// The bound is larger than the limit, although no execution has to reach it
    Exceeded,
    /// There is no bound
    Unknown,
}

impl StackBound {
    /// Compares the bound with a limit in bytes
    pub fn judge(&self, limit: u64) -> Judgment {
        match self {
            Self::Within { bytes, .. } if *bytes <= limit => Judgment::Pass,
            Self::Within { .. } => Judgment::Exceeded,
            Self::Unknown(_) => Judgment::Unknown,
        }
    }
}

impl Display for Gap {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let path = self.path.join(" -> ");
        write!(f, "{} at {:#x} in {path}", self.reason, self.address)
    }
}

/// Follows one entry and returns its bound with the addresses of all instructions on the way
pub fn bound(image: &Image<'_>, entry: u64) -> (StackBound, BTreeSet<u64>) {
    let mut explorer = Explorer {
        image,
        finished: BTreeMap::new(),
        active: Vec::new(),
        code: BTreeSet::new(),
    };
    let bound = match explorer.function(entry) {
        Ok(()) => StackBound::Within {
            bytes: explorer.finished[&entry].bytes,
            path: explorer.path(entry),
        },
        Err(gap) => StackBound::Unknown(gap),
    };

    (bound, explorer.code)
}

struct Explorer<'image, 'data> {
    image: &'image Image<'data>,
    finished: BTreeMap<u64, Summary>,
    /// Functions whose calls are being followed, to find recursion
    active: Vec<u64>,
    code: BTreeSet<u64>,
}

/// What a caller has to know about a function
#[derive(Debug)]
struct Summary {
    /// Most bytes below the stack pointer at its entry, with everything it calls
    bytes: u64,
    /// Call that leads to the deepest point, absent when the function itself reaches it
    deepest: Option<Call>,
    /// Registers of the caller that every return gives back
    preserved: Vec<Register>,
    returns: bool,
}

#[derive(Debug, Clone, Copy)]
struct Call {
    callee: u64,
    /// Bytes from the entry of the caller to the entry of the callee
    bytes: u64,
}

/// Start of a block, where the stack pointer belongs to the position
///
/// A loop that moves the stack pointer is therefore followed round by round
type Position = (u64, StackAddress);

struct Block {
    state: State,
    rounds: usize,
}

impl Explorer<'_, '_> {
    /// Follows a function that has no summary yet
    fn function(&mut self, start: u64) -> Result<(), Gap> {
        if self.finished.contains_key(&start) {
            return Ok(());
        }
        let refused = if self.active.contains(&start) {
            Some(GapReason::Recursion)
        } else if self.active.len() == MAX_CALLS {
            Some(GapReason::Limit)
        } else {
            None
        };
        self.active.push(start);
        if let Some(reason) = refused {
            return Err(self.gap(reason, start));
        }
        let summary = self.summary(start)?;
        self.active.pop();
        self.finished.insert(start, summary);

        Ok(())
    }

    /// Describes a problem inside of the active function
    fn gap(&self, reason: GapReason, address: u64) -> Gap {
        let path = self.active.iter().map(|&start| self.image.name(start));
        Gap {
            reason,
            address,
            path: path.collect(),
        }
    }

    fn summary(&mut self, start: u64) -> Result<Summary, Gap> {
        let mut machine = Machine::new(self.image);
        let mut blocks = BTreeMap::<Position, Block>::new();
        let mut waiting = BTreeSet::new();
        let mut visited = BTreeMap::new();
        let mut preserved = CALLEE_SAVED.to_vec();
        let mut returns = false;
        let mut deepest = None::<(u64, Call)>;
        enter(&mut blocks, &mut waiting, start, State::entry());

        for followed in 0.. {
            let Some((address, stack_pointer)) = waiting.pop_first() else {
                break;
            };
            if followed == MAX_BLOCKS {
                return Err(self.gap(GapReason::Limit, address));
            }
            let depths = visited.entry(address).or_insert_with(BTreeSet::new);
            depths.insert(stack_pointer);
            if depths.len() > MAX_DEPTHS {
                return Err(self.gap(GapReason::Limit, address));
            }
            let mut state = blocks[&(address, stack_pointer)].state.clone();
            let code = self
                .image
                .code(address)
                .ok_or_else(|| self.gap(GapReason::InvalidCode, address))?;
            let mut decoder = Decoder::with_ip(64, code, address, DecoderOptions::NONE);
            let mut other_decoder = Decoder::with_ip(64, code, address, DecoderOptions::AMD);
            loop {
                let instruction = decoder.decode();
                let ip = instruction.ip();
                let elsewhere = other_decoder.decode();
                if instruction.is_invalid() {
                    return Err(self.gap(GapReason::InvalidCode, ip));
                }
                // with a size prefix, AMD jumps and returns with 16 bits where Intel uses 64
                if !instruction.eq_all_bits(&elsewhere) {
                    return Err(self.gap(unsupported(&instruction), ip));
                }
                self.code.insert(ip);
                let flow = machine
                    .run(&instruction, state)
                    .map_err(|reason| self.gap(reason, ip))?;
                match flow {
                    Flow::Next(next) => state = next,
                    Flow::Jump(targets) => {
                        for (target, state) in targets {
                            enter(&mut blocks, &mut waiting, target, state);
                        }
                        break;
                    }
                    Flow::Call(callees, mut after) => {
                        let stack_pointer = after
                            .stack_pointer()
                            .ok_or_else(|| self.gap(GapReason::StackPointer, ip))?;
                        if !stack_pointer.is_call_aligned() {
                            return Err(self.gap(GapReason::MisalignedCall, ip));
                        }
                        let bytes = stack_pointer.depth() + RETURN_ADDRESS;
                        let mut kept = CALLEE_SAVED.to_vec();
                        let mut comes_back = false;
                        for callee in callees {
                            self.function(callee)?;
                            let summary = &self.finished[&callee];
                            let total = bytes + summary.bytes;
                            if deepest.is_none_or(|(most, _)| total > most) {
                                deepest = Some((total, Call { callee, bytes }));
                            }
                            // a function that never returns says nothing about later code
                            if summary.returns {
                                comes_back = true;
                                kept.retain(|register| summary.preserved.contains(register));
                            }
                        }
                        if !comes_back {
                            break;
                        }
                        after.call(ip, |register| kept.contains(&register));
                        state = after;
                    }
                    Flow::Return(state) => {
                        returns = true;
                        preserved.retain(|&register| state.is_restored(register));
                        break;
                    }
                    Flow::Stop => break,
                }
            }
        }

        let own = machine.depth;
        // the record leaves out the red zone, so it can only be smaller
        if let Some(record) = self
            .image
            .stack_record(start)
            .filter(|&record| record > own)
        {
            let reason = GapReason::Record { record, bytes: own };
            return Err(self.gap(reason, start));
        }
        let deepest = deepest.filter(|&(total, _)| total > own);

        Ok(Summary {
            bytes: deepest.map_or(own, |(total, _)| total),
            deepest: deepest.map(|(_, call)| call),
            preserved,
            returns,
        })
    }

    /// Lists the calls from an entry to its deepest point
    fn path(&self, entry: u64) -> Vec<Frame> {
        let mut path = Vec::new();
        let mut start = entry;
        loop {
            let summary = &self.finished[&start];
            let bytes = summary.deepest.map_or(summary.bytes, |call| call.bytes);
            path.push(Frame {
                function: self.image.name(start),
                bytes,
            });
            let Some(call) = summary.deepest else {
                return path;
            };
            start = call.callee;
        }
    }
}

/// Adds a way to reach a block, which has to be followed again when it brings something new
fn enter(
    blocks: &mut BTreeMap<Position, Block>,
    waiting: &mut BTreeSet<Position>,
    address: u64,
    state: State,
) {
    let Some(stack_pointer) = state.stack_pointer() else {
        unreachable!("every instruction that loses the stack pointer is refused");
    };
    let position = (address, stack_pointer);
    match blocks.entry(position) {
        btree_map::Entry::Vacant(entry) => {
            entry.insert(Block { state, rounds: 0 });
        }
        btree_map::Entry::Occupied(mut entry) => {
            let block = entry.get_mut();
            let joined = block
                .state
                .join(&state, address, block.rounds >= MAX_ROUNDS);
            if joined == block.state {
                return;
            }
            block.state = joined;
            block.rounds += 1;
        }
    }
    waiting.insert(position);
}
