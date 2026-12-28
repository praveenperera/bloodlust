//! Facts about finished executables, read from the bytes that will run
//!
//! The compiler driver keeps every function with a stack limit in the executable and writes a
//! [`UnitRecord`] for each selected crate. [`Artifact::open`] matches these records with the
//! file, and [`Artifact::stacks`] follows the machine code of each entry. Code that cannot be
//! followed completely has no bound, whatever the followed part needs

mod build;
mod evidence;
mod image;
mod report;
mod stack;
mod state;
mod step;
mod value;

pub use self::{
    build::{
        BuildDigest, BuildInputs, ENTRY_SECTION, ENTRY_TABLE_MAGIC, FileDigest, LinkedCrate,
        MACHINE_MARKERS, MACHINE_REQUEST_ENV, MachineRequest, SourceCheck, UnitBuild, UnitRecord,
        UnitRequest,
    },
    evidence::{Artifact, EntryStack, EvidenceError},
    image::ImageError,
    report::{
        BuildReport, ExecutableReport, RootStack, TargetIdentity, TargetMismatch, TargetStacks,
        VerifyError,
    },
    stack::{Frame, Gap, GapReason, Judgment, StackBound},
};
