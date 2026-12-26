//! Provenance of the library that supplies the reviewed budget guards

use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::Compiler;
use rustc_middle::ty::TyCtxt;
use rustc_session::{
    config::{OutFileName, OutputType},
    output::out_filename,
};
use rustc_span::{FileName, SourceFileHash, SourceFileHashAlgorithm::Sha256, def_id::LOCAL_CRATE};

// a path dependency can declare the same package name and version as the published library
const REVIEWED: [&str; 4] = [
    "sha256=fac3465812460331e490f0dd0115adad31b63d1baefa0f57962ac90ac4d29667", // lib.rs
    "sha256=3f8b7cc74041596a2bbabdb5d60401371ec0be6bfa0ea1d18e23c7528159e300", // linear.rs
    "sha256=0177ad50c8c79ee5889396c2323017a0fa5ea422289c3af13d970a7a9753fb59", // meter.rs
    "sha256=da2da67d459ea29ad6a4c30d8d7917b92a8ff4b9704760f5f434bc981d35a8a8", // meter/state.rs
];

/// Outputs of a matching Cargo library whose sources rustc has read
#[derive(Debug, Default)]
pub struct Candidate {
    outputs: Vec<Pending>,
}

/// Holds the record closed to readers from before metadata emission until the build finishes
#[derive(Debug)]
struct Pending {
    path: PathBuf,
    record: File,
}

impl Pending {
    fn new(path: PathBuf) -> io::Result<Self> {
        // Cargo can start a consumer as soon as rustc reports the metadata file
        let record = File::create(record_path(&path))?;
        record.lock()?;
        Ok(Self { path, record })
    }
}

impl Callbacks for Candidate {
    fn after_analysis<'tcx>(&mut self, _compiler: &Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        if tcx.dcx().has_errors().is_none()
            && reviewed_sources(tcx)
            && let Err(error) = self.prepare(tcx)
        {
            tcx.dcx()
                .err(format!("cannot prepare runtime identity: {error}"));
            return Compilation::Stop;
        }
        Compilation::Continue
    }
}

/// Compares the compiler's actual inputs, even for a renamed dependency
fn reviewed_sources(tcx: TyCtxt<'_>) -> bool {
    let mut missing = REVIEWED.to_vec();
    for file in tcx.sess.source_map().files().iter() {
        if file.is_imported() || !matches!(file.name, FileName::Real(_)) {
            continue;
        }
        let Some(source) = &file.src else {
            return false;
        };
        let hash = SourceFileHash::new_in_memory(Sha256, source.as_bytes()).to_string();
        let Some(index) = missing.iter().position(|expected| *expected == hash) else {
            return false;
        };
        missing.swap_remove(index);
    }
    missing.is_empty()
}

impl Candidate {
    fn prepare(&mut self, tcx: TyCtxt<'_>) -> io::Result<()> {
        let outputs = tcx.output_filenames(());
        if outputs.outputs.contains_key(&OutputType::Metadata)
            && let OutFileName::Real(path) = outputs.path(OutputType::Metadata)
        {
            self.outputs.push(Pending::new(path)?);
        }
        if outputs.outputs.contains_key(&OutputType::Exe)
            && let [kind] = tcx.crate_types()
            && let OutFileName::Real(path) =
                out_filename(tcx.sess, *kind, outputs, tcx.crate_name(LOCAL_CRATE))
        {
            self.outputs.push(Pending::new(path)?);
        }
        Ok(())
    }

    /// Records only completed artifacts, beside the files Cargo can reuse
    pub fn record(self) -> io::Result<()> {
        for Pending { path, mut record } in self.outputs {
            record.write_all(identity(&path)?.as_bytes())?;
        }
        Ok(())
    }
}

fn record_path(path: &Path) -> PathBuf {
    path.with_added_extension("bloodlust")
}

fn identity(path: &Path) -> io::Result<String> {
    let hash = SourceFileHash::new(Sha256, File::open(path)?)?;
    Ok(format!("bloodlust {} {hash}", env!("CARGO_PKG_VERSION")))
}

fn matches_record(path: &Path) -> io::Result<bool> {
    let record = File::open(record_path(path))?;
    record.lock_shared()?;
    Ok(io::read_to_string(record)? == identity(path)?)
}

/// Requires a matching record for every artifact rustc loaded for this crate
pub fn verified<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> bool {
    let mut paths = paths.peekable();
    paths.peek().is_some() && paths.all(|path| matches!(matches_record(path), Ok(true)))
}
