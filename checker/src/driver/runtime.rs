//! Provenance of the library that supplies the reviewed budget guards

use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::Compiler;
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

// a path dependency may declare the same package name and version as the published library
const REVIEWED: &[(&str, &str)] = &[
    (
        "lib.rs",
        "sha256=b41a2b4822d9b9be14494f4f95cfc45840df756c950d47cc07b8ee09f65e089e",
    ),
    (
        "linear.rs",
        "sha256=3f8b7cc74041596a2bbabdb5d60401371ec0be6bfa0ea1d18e23c7528159e300",
    ),
    (
        "meter.rs",
        "sha256=f3b729e1ed8563ab76dc949ff9bd4ac6ffbefde586fa55828b894fabcc253263",
    ),
    (
        "meter/state.rs",
        "sha256=2ef06c1dab0d4934aadb9805cb59c7d0838b26c6b276401bd3c3922414fb7ec5",
    ),
    (
        "scratch.rs",
        "sha256=0ae12bfbc068788879e18972e4f625ef1c2c2e1e5ec6a20b55fef988572d1959",
    ),
    (
        "scratch/fallible.rs",
        "sha256=d91c27f19a72b270d3aa9c87d72c91d1c397ffa9b2b4eec49ef50c9f57580bcc",
    ),
    (
        "scratch/proofs.rs",
        "sha256=87d881888c0ac0d7a06cc1e0eee9f5c1ac71b5a705c4bcc3101d4805bdf68457",
    ),
    (
        "scratch/proofs/blocks.rs",
        "sha256=976479bc9b569e1299d959ad6f51caddaf24080d319dd3845a142b86b5ff1476",
    ),
    (
        "scratch/proofs/contents.rs",
        "sha256=a2ad7238051405fa3b67be93a2bb5913f563ad8214ccc31937c754a64884b9b4",
    ),
    (
        "scratch/proofs/levels.rs",
        "sha256=bf96257331f37347e72d1212e05c21317d4ad9bcffb37159bc63b92edb271213",
    ),
    (
        "scratch/proofs/lists.rs",
        "sha256=677fafc8311e452bcf4afdbadc929a4e1ec2040da46b8969748ac1784e1e1cc1",
    ),
    (
        "scratch/proofs/recorded.rs",
        "sha256=d2ffcf04921fbf679463431e8cd756fdc47dbc6679427348da3458eea6cfffb5",
    ),
    (
        "scratch/proofs/reservations.rs",
        "sha256=d8534f38cb760c3ed6b3bbabfab302aa657b4610b624117e0e22101a034fc6d7",
    ),
    (
        "scratch/proofs/slots.rs",
        "sha256=e75d010569c86e8c4b2850e0c053976067d148c4329bfee999b825825c96a32f",
    ),
    (
        "scratch/proofs/values.rs",
        "sha256=090c36b5eeee0145b83ad805b4c634f85e2cfe069073fa13ee7274e07e811a93",
    ),
    (
        "scratch/scopes.rs",
        "sha256=9b64f578d963f728130a744016f39840177f20cfd83749c82eee1c06e9f5a5fc",
    ),
    (
        "steps.rs",
        "sha256=88d65d052cb2d8677d16f89b0e5527727aa7df05889584fbc26baf3b7b98aef6",
    ),
    (
        "steps/proofs.rs",
        "sha256=2b7fc20d19ca2c0df361ec67be7e1e6218c2506253249735c895beea51bc2309",
    ),
];

fn reviewed(tcx: TyCtxt<'_>) -> Option<()> {
    let root = tcx.sess.io.input.opt_path()?;
    let base = root.parent()?;
    if tcx.sess.edition() != Edition::Edition2024
        || tcx.sess.config.contains(&(sym::test, None))
        || !tcx.sess.opts.unstable_opts.crate_attr.is_empty()
        || !root.ends_with("src/lib.rs")
    {
        return None;
    }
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
