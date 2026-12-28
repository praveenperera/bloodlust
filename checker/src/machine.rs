//! Facts about finished executables, read from the bytes that will run
//!
//! The compiler driver keeps every function with a contract about the executable in that file and
//! writes a [`UnitRecord`] for each selected crate. [`Artifact::open`] matches these records with
//! the file. [`Artifact::stacks`] and [`Artifact::panics`] follow the machine code of each entry.
//! Code that cannot be followed completely has no answer, whatever the followed part shows

mod build;
mod evidence;
mod gap;
mod image;
mod panic;
mod report;
mod stack;
mod state;
mod step;
mod value;
mod walk;

pub use self::{
    build::{
        BuildDigest, BuildInputs, ENTRY_SECTION, ENTRY_TABLE_MAGIC, FileDigest, InputGuard,
        LinkedCrate, MACHINE_MARKERS, MACHINE_REQUEST_ENV, MachineRequest, SourceCheck, UnitBuild,
        UnitRecord, UnitRequest,
    },
    evidence::{Artifact, EntryPanic, EntryStack, EvidenceError},
    gap::{Gap, GapReason},
    image::ImageError,
    panic::{CallerObligation, PanicAnswer, PanicSite},
    report::{
        BuildReport, ExecutableReport, ExecutableVerdict, PanicJudgment, RootPanic, RootStack,
        TargetAnswers, TargetIdentity, TargetMismatch, VerifyError,
    },
    stack::{Frame, Judgment, StackBound, StackEntry},
};
