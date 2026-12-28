//! Follows the instructions of one function through all of its blocks

use std::{
    collections::{BTreeMap, BTreeSet, btree_map},
    ops::Range,
};

use iced_x86::{Decoder, DecoderOptions};

use super::{
    gap::GapReason,
    image::Image,
    state::State,
    step::{Exit, Flow, Machine, unsupported},
    value::StackAddress,
};

/// Most stack pointers at one block, which allows a probe loop to reserve four megabytes
const MAX_DEPTHS: usize = 1024;

/// Rounds of a loop before numbers that still change count as unknown
const MAX_ROUNDS: usize = 16;

/// Way through the code of one function, which its reader decides at every call
pub struct Walk<'image, 'data> {
    image: &'image Image<'data>,
    machine: Machine<'image, 'data>,
    blocks: BTreeMap<Position, Block>,
    waiting: BTreeSet<Position>,
    visited: BTreeMap<u64, BTreeSet<StackAddress>>,
    /// Instruction to go on with before any other block
    current: Option<(u64, State)>,
    path: Path,
    /// Blocks that were followed, counting each round of a loop
    pub followed: usize,
    /// Most of these blocks
    limit: usize,
    /// Addresses of all instructions on the way
    pub code: BTreeSet<u64>,
    /// Range that straight-line code outside it may not fall through into
    forbid_entry: Option<Range<u64>>,
    /// Address of the last instruction that left `straight`, used by `resume`
    last_ip: Option<u64>,
    /// Deferred gap from `resume` crossing into `forbid_entry`
    pending_stuck: Option<Stuck>,
}

/// End of a straight piece of code
pub struct End {
    /// Address of its last instruction
    pub address: u64,
    /// Address after that instruction
    pub next: u64,
    pub exit: Exit,
}

/// Instruction that cannot be followed
pub struct Stuck {
    pub address: u64,
    pub reason: GapReason,
}

/// Start of a block, where the stack pointer belongs to the position
///
/// A loop that moves the stack pointer is therefore followed round by round
type Position = (u64, StackAddress, Path);

/// How the reader got here. Only an assumed return limits the code it can follow
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Path {
    Direct,
    AfterGap,
    Assumed { end: Option<u64> },
}

struct Block {
    state: State,
    rounds: usize,
}

impl<'image, 'data> Walk<'image, 'data> {
    /// Starts at the first instruction of a function
    ///
    /// `limit` is the largest number of blocks, counting each round of a loop
    pub fn new(image: &'image Image<'data>, start: u64, limit: usize) -> Self {
        Self::from_state(image, start, limit, State::entry())
    }

    /// Starts with the argument locations tracked by this reader
    pub fn from_state(image: &'image Image<'data>, start: u64, limit: usize, entry: State) -> Self {
        let mut walk = Self {
            image,
            machine: Machine::new(image),
            blocks: BTreeMap::new(),
            waiting: BTreeSet::new(),
            visited: BTreeMap::new(),
            current: None,
            path: Path::Direct,
            followed: 0,
            limit,
            code: BTreeSet::new(),
            forbid_entry: None,
            last_ip: None,
            pending_stuck: None,
        };
        walk.enter(start, entry);

        walk
    }

    /// Refuses straight-line fallthrough from outside `range` into `range`
    pub fn forbid_entry(&mut self, range: Range<u64>) {
        self.forbid_entry = Some(range);
    }

    fn crosses_entry(&self, from: u64, to: u64) -> bool {
        self.forbid_entry
            .as_ref()
            .is_some_and(|range| !range.contains(&from) && range.contains(&to))
    }

    /// Most bytes below the entry address that the followed instructions can use or reserve
    pub fn depth(&self) -> u64 {
        self.machine.depth
    }

    /// Whether the instructions use memory other than to return
    pub fn uses_memory(&self) -> bool {
        self.machine.uses_memory
    }

    /// Goes on after a call, before any other block
    pub fn resume(&mut self, address: u64, state: State) {
        if let Some(from) = self.last_ip
            && self.crosses_entry(from, address)
        {
            self.pending_stuck = Some(Stuck {
                address: from,
                reason: GapReason::Reentry,
            });
            return;
        }
        self.current = Some((address, state));
    }

    /// Follows a possible return only where the file still shows code of the caller
    pub fn assume_return(&mut self, next: u64, end: u64, state: State) {
        if next < end {
            self.path = Path::Assumed { end: Some(end) };
            self.resume(next, state);
        }
    }

    /// A callee with a gap can also have an observed return on another path
    pub fn mark_gap(&mut self) {
        self.path = self.path.max(Path::AfterGap);
    }

    /// How the current block was reached
    pub fn path(&self) -> Path {
        self.path
    }

    /// Follows the next straight piece of code, or returns nothing when all are done
    ///
    /// Without [`Self::enter`] or [`Self::resume`], nothing after the returned end is followed
    pub fn advance(&mut self) -> Option<Result<End, Stuck>> {
        if let Some(stuck) = self.pending_stuck.take() {
            return Some(Err(stuck));
        }
        let (address, state) = match self.current.take() {
            Some(current) => current,
            None => {
                let position = self.waiting.pop_first()?;
                self.path = position.2;
                if let Err(stuck) = self.count(position) {
                    self.waiting.clear();
                    return Some(Err(stuck));
                }
                (position.0, self.blocks[&position].state.clone())
            }
        };

        Some(self.straight(address, state))
    }

    fn count(&mut self, (address, stack_pointer, _): Position) -> Result<(), Stuck> {
        let reason = GapReason::Limit;
        if self.followed == self.limit {
            return Err(Stuck { address, reason });
        }
        self.followed += 1;
        let depths = self.visited.entry(address).or_default();
        depths.insert(stack_pointer);
        if depths.len() > MAX_DEPTHS {
            return Err(Stuck { address, reason });
        }

        Ok(())
    }

    fn straight(&mut self, start: u64, mut state: State) -> Result<End, Stuck> {
        let stuck = |address, reason| Stuck { address, reason };
        let mut code = self
            .image
            .code(start)
            .ok_or_else(|| stuck(start, GapReason::InvalidCode))?;
        let limit = match self.path {
            Path::Assumed { end } => end,
            _ => None,
        };
        if let Some(end) = limit {
            code = &code[..code.len().min(end.saturating_sub(start) as usize)];
        }
        let mut decoder = Decoder::with_ip(64, code, start, DecoderOptions::NONE);
        let mut other_decoder = Decoder::with_ip(64, code, start, DecoderOptions::AMD);
        loop {
            let instruction = decoder.decode();
            let address = instruction.ip();
            let elsewhere = other_decoder.decode();
            if instruction.is_invalid() {
                return Err(stuck(address, GapReason::InvalidCode));
            }
            // with a size prefix, AMD jumps and returns with 16 bits where Intel uses 64
            if !instruction.eq_all_bits(&elsewhere) {
                return Err(stuck(address, unsupported(&instruction)));
            }
            self.code.insert(address);
            // the taken branch has a target even when the next byte is outside this function
            let next = instruction.next_ip();
            let fallthrough = (limit != Some(next)).then_some(next);
            let flow = self.machine.run(&instruction, state, fallthrough);
            match flow.map_err(|reason| stuck(address, reason))? {
                Flow::Next(next_state) => {
                    if self.crosses_entry(address, next) {
                        return Err(stuck(address, GapReason::Reentry));
                    }
                    state = next_state;
                }
                Flow::Leave(exit) => {
                    self.last_ip = Some(address);
                    return Ok(End {
                        address,
                        next,
                        exit,
                    });
                }
            }
        }
    }

    /// Adds a way to reach a block, which has to be followed again when it brings something new
    pub fn enter(&mut self, address: u64, state: State) {
        let Some(stack_pointer) = state.stack_pointer() else {
            unreachable!("every instruction that loses the stack pointer is refused");
        };
        // a tail jump changes the range but cannot turn an assumed return into an observed one
        let path = match self.path {
            Path::Assumed { .. } => Path::Assumed {
                end: self.image.code_end(address),
            },
            path => path,
        };
        let position = (address, stack_pointer, path);
        match self.blocks.entry(position) {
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
        self.waiting.insert(position);
    }
}
