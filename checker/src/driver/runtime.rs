//! Provenance of the library that supplies the reviewed budget guards

use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_metadata::creader::CStore;
use rustc_middle::ty::TyCtxt;
use rustc_session::{
    config::{OutFileName, OutputType},
    output::out_filename,
};
use rustc_span::{
    FileName, SourceFileHash, SourceFileHashAlgorithm::Sha256, def_id::LOCAL_CRATE,
    edition::Edition, sym,
};

use super::from_sysroot;

// a path dependency can declare the same package name and version as the published library
const REVIEWED: &[(&str, &str)] = &[
    (
        "lib.rs",
        "sha256=8f2c7e9308c67766acff04a5d8c07789eb3395ee6f2fb7884fd04789745054ec",
    ),
    (
        "linear.rs",
        "sha256=3f8b7cc74041596a2bbabdb5d60401371ec0be6bfa0ea1d18e23c7528159e300",
    ),
    (
        "meter.rs",
        "sha256=0177ad50c8c79ee5889396c2323017a0fa5ea422289c3af13d970a7a9753fb59",
    ),
    (
        "meter/state.rs",
        "sha256=da2da67d459ea29ad6a4c30d8d7917b92a8ff4b9704760f5f434bc981d35a8a8",
    ),
    (
        "scratch.rs",
        "sha256=e677bc03eb7d1b2bd727b0f8e3669a0848f8b0a15cf203d26407b8ceb0225f95",
    ),
    (
        "scratch/fallible.rs",
        "sha256=afba2f296e74e080237875080a541afc6ec943e491a7236d170bf52639982e9b",
    ),
    (
        "scratch/scopes.rs",
        "sha256=33d49457a27b47a562d7f4e9d2fb200b6cc919204e1d563cd33230e803e88912",
    ),
];

fn reviewed(tcx: TyCtxt<'_>) -> Option<()> {
    let root = tcx.sess.io.input.opt_path()?;
    if tcx.sess.edition() != Edition::Edition2024
        || tcx.sess.config.contains(&(sym::test, None))
        || !tcx.sess.opts.unstable_opts.crate_attr.is_empty()
        || !root.ends_with("src/lib.rs")
    {
        return None;
    }
    let base = root.parent()?;
    let mut found_root = false;
    for file in tcx.sess.source_map().files().iter() {
        if file.is_imported() {
            continue;
        }
        let FileName::Real(name) = &file.name else {
            continue;
        };
        let path = name.local_path()?;
        let relative = path.strip_prefix(base).ok()?;
        let (_, expected) = REVIEWED
            .iter()
            .find(|(name, _)| relative == Path::new(name))?;
        let hash = SourceFileHash::new_in_memory(Sha256, file.src.as_ref()?.as_bytes());
        if hash.to_string() != *expected {
            return None;
        }
        found_root |= path == root;
    }
    found_root.then_some(())
}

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
    fn config(&mut self, config: &mut Config) {
        super::configure_mir(config);
    }

    fn after_analysis<'tcx>(&mut self, _compiler: &Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        if tcx.dcx().has_errors().is_none()
            && reviewed(tcx).is_some()
            && reviewed_dependencies(tcx)
            && let Err(error) = self.prepare(tcx)
        {
            tcx.dcx()
                .err(format!("cannot prepare runtime identity: {error}"));
            return Compilation::Stop;
        }
        Compilation::Continue
    }
}

/// Checks both the extern prelude and what rustc actually loaded through it
fn reviewed_dependencies(tcx: TyCtxt<'_>) -> bool {
    const MACROS: &str = "bloodlust_macros";
    // an extra --extern can replace a standard crate or go unused and never be loaded
    let externs = &tcx.sess.opts.externs;
    if !tcx.sess.config.iter().any(|(name, value)| {
        *name == sym::feature && value.is_some_and(|s| s.as_str() == "contract")
    }) {
        return externs.iter().next().is_none()
            && tcx.crates(()).iter().all(|k| from_sysroot(tcx, *k));
    }
    if externs.iter().len() != 1
        || !externs
            .get(MACROS)
            .and_then(|entry| entry.files())
            .is_some_and(|files| files.count() == 1)
    {
        return false;
    }
    let mut external = tcx
        .crates(())
        .iter()
        .copied()
        .filter(|&krate| !from_sysroot(tcx, krate));
    let Some(macros) = external.next() else {
        return false;
    };
    external.next().is_none()
        && tcx.crate_name(macros).as_str() == MACROS
        && CStore::from_tcx(tcx)
            .all_proc_macro_def_ids(tcx)
            .any(|id| id.krate == macros)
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
    Ok(format!(
        "bloodlust {} inputs-v2 {hash}",
        env!("CARGO_PKG_VERSION")
    ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reviewed_runtime_sources_match_the_library() {
        fn inspect(base: &Path, dir: &Path, changes: &mut Vec<String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    inspect(base, &path, changes);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let relative = path.strip_prefix(base).unwrap().to_str().unwrap();
                    let source = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
                    let hash = SourceFileHash::new_in_memory(Sha256, source.as_bytes()).to_string();
                    if !REVIEWED.contains(&(relative, hash.as_str())) {
                        changes.push(format!("src/{relative} = {hash}"));
                    }
                }
            }
        }
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src");
        let mut changes = Vec::new();
        inspect(&base, &base, &mut changes);
        for (relative, _) in REVIEWED {
            if !base.join(relative).exists() {
                changes.push(format!("remove src/{relative}"));
            }
        }
        assert!(
            changes.is_empty(),
            "Review the meter rules before updating REVIEWED in checker/src/driver/runtime.rs:\n{}",
            changes.join("\n")
        );
    }
}
