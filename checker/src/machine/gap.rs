//! Code that could not be followed, for every question about an executable

use std::fmt::{self, Display, Formatter};

use serde::{Deserialize, Serialize};
use thiserror::Error;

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

/// Why the code from there on is not known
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
    /// Instruction that the processor refuses, which ends the program without a panic or replaces one
    ///
    /// The stack needs no more bytes there, so only `no_panic` stops at it
    #[error("the program stops itself here, and the machine code does not show why")]
    Trap,
    /// Handler that is not the one of the standard library
    ///
    /// Optimization can copy a short one into its callers, where nothing shows that it was a handler
    #[error("the program has its own panic handler, whose code can be part of any function")]
    PanicHandler,
    /// No concrete example of an input that passes the entry guard
    #[error("no input satisfying `requires` was found")]
    NoWitness,
    /// A nested call could reach the same entry check
    #[error("another invocation can reach this entry check again")]
    Reentry,
    /// No exact and unambiguous code range for this entry
    #[error("the executable has no unambiguous code range for this entry")]
    EntryRange,
    /// An implicit call could have been inlined into this entry
    #[error(
        "code generation can call the fixed-name Rust function `{0}` and inline it into the entry"
    )]
    FixedFunction(String),
    /// The search does not cover this parameter
    #[error("the input search does not support parameter `{0}`")]
    UnsupportedParameter(String),
    /// An operation could call the entry and has no reviewed body
    #[error("cannot rule out a call back into the entry through {0}")]
    Unresolved(String),
    /// The linker left no distinct address for the failure
    #[error("the input check does not have a distinct failure address")]
    SharedGuard,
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

impl Display for Gap {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let path = self.path.join(" -> ");
        write!(f, "{} at {:#x} in {path}", self.reason, self.address)
    }
}
