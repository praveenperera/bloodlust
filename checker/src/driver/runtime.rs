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
        "sha256=9f663077d3fcf089a3ea8e78caeb9367e405a452ef0e24fb0f8f29f0862f3c62",
    ),
    (
        "linear.rs",
        "sha256=2b4db62d49a06ceb4c87ea16f95d3b8a7e27a3864d17338bd413ddf395b2c1df",
    ),
    (
        "linear/drain.rs",
        "sha256=a644f349a640206a04fbabb994b9cdc7abe5d7fba4130df5b57a136f5ca8d3c6",
    ),
    (
        "linear/duty.rs",
        "sha256=9f82840cbbd8e019bc5853a34825889d115b6670698c8144fbb945e3953dfd6c",
    ),
    (
        "linear/queue.rs",
        "sha256=d5232ee56151833913c035ff12a53dce1bfba20a9598b53c18503e1cfe4c4404",
    ),
    (
        "linear/writer.rs",
        "sha256=721c02b3d21eb75368954592c8cd8786748ada153e959b0411eeb349739cd002",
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
        "sha256=5fed75b23d74c1624ed6ee1cc2b7f83cce494b41145c09b6e87ef22602a3e63c",
    ),
    (
        "scratch/fallible.rs",
        "sha256=50f5bd2cf52a9135e6fd364bcf1b3783b5cdd0b212d16a9b844691160c6a38db",
    ),
    (
        "scratch/proofs.rs",
        "sha256=8ffe2cc86476339f1b75105ad71e1da337bd8883baa2f04cd846e487b8425263",
    ),
    (
        "scratch/proofs/blocks.rs",
        "sha256=e9cd22084ab51b00dec979515697e19df23232368e9cea11e95b03c027f3a5ed",
    ),
    (
        "scratch/proofs/contents.rs",
        "sha256=a2ad7238051405fa3b67be93a2bb5913f563ad8214ccc31937c754a64884b9b4",
    ),
    (
        "scratch/proofs/levels.rs",
        "sha256=283180757882767715150f641722706ddd8638ec22f0f08714b1b8eb0227dc52",
    ),
    (
        "scratch/proofs/lists.rs",
        "sha256=f50c92de21f73e1fe9b3774061d9a9128cb14169ba4082671890cd5e1085758b",
    ),
    (
        "scratch/proofs/recorded.rs",
        "sha256=d2ffcf04921fbf679463431e8cd756fdc47dbc6679427348da3458eea6cfffb5",
    ),
    (
        "scratch/proofs/reservations.rs",
        "sha256=e763aa66f3ad685adb30299b0df5b4483ceb24e4699b8ddd69c0a08572d8ddc6",
    ),
    (
        "scratch/proofs/slots.rs",
        "sha256=3ee0da3f08f6adfd43c639476c342bbd1ac28bc074ac30ea7139cb15946d7efa",
    ),
    (
        "scratch/proofs/values.rs",
        "sha256=090c36b5eeee0145b83ad805b4c634f85e2cfe069073fa13ee7274e07e811a93",
    ),
    (
        "scratch/scopes.rs",
        "sha256=91cd25b6c6720f0c6374bf09a7dcc56d8db95dc302f33ef0c1e9fad6ddc24f64",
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
