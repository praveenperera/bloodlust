//! Facts about finished executables, read from the bytes that will run
//!
//! The compiler driver keeps every requested function in the executable and writes a
//! [`UnitRecord`] for each crate with requests. [`Artifact::open`] matches these records with the
//! file, and [`Artifact::stacks`] follows the machine code of each entry. Code that cannot be
//! followed completely has no bound, whatever the followed part needs

mod build;
mod evidence;
mod image;
mod stack;
mod state;
mod step;
mod value;

pub use self::{
    build::{
        BuildDigest, BuildInputs, ENTRY_SECTION, ENTRY_TABLE_MAGIC, FileDigest, LinkedCrate,
        MACHINE_REQUEST_ENV, MachineRequest, UnitBuild, UnitRecord, UnitRequest,
    },
    evidence::{Artifact, EntryStack, EvidenceError},
    image::ImageError,
    stack::{Frame, Gap, GapReason, Judgment, StackBound},
};
