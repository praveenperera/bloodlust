//! One writer per selection. Only a fully checked generation can become the next build directory

use std::{
    env,
    ffi::OsStr,
    fs::{self, DirBuilder, File, TryLockError},
    io,
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::{self, Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

use blake3::Hasher;
use cargo_metadata::Artifact;
use serde::{Deserialize, Serialize};

use super::{
    environment, output, process::Deadline, run_directory::RunDirectory, toolchain::Toolchain,
};
use crate::policy::RunId;

const DIRECTORY: &str = "BLOODLUST_CACHE_DIR";

/// Keep build configuration that can affect host tools or how Cargo resolves a unit.
/// Cargo handles rustflags in configuration files, profiles and declared crate inputs.
/// The command overrides the compiler, wrappers, output paths and incremental mode.
/// Toolchain and checker locations are covered by the actual files below
fn build_setting(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    match name {
        "CARGO_HOME"
        | "RUSTFLAGS"
        | "CARGO_ENCODED_RUSTFLAGS"
        | "RUSTC_BOOTSTRAP"
        | "LD_LIBRARY_PATH" => true,
        "CARGO_BUILD_TARGET_DIR"
        | "CARGO_BUILD_BUILD_DIR"
        | "CARGO_BUILD_RUSTC"
        | "CARGO_BUILD_RUSTC_WRAPPER"
        | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
        | "CARGO_BUILD_INCREMENTAL"
        | "CARGO_BUILD_JOBS"
        | "CARGO_TARGET_DIR" => false,
        // source replacement, compiler configuration and target-specific tools
        _ => [
            "CARGO_BUILD_",
            "CARGO_TARGET_",
            "CARGO_SOURCE_",
            "CARGO_UNSTABLE_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix)),
    }
}

/// Inputs that rustc actually read, including modules and files outside the package
#[derive(Serialize, Deserialize)]
struct Dependency {
    inputs: Vec<PathBuf>,
    digest: String,
    outputs: Vec<PathBuf>,
}

impl Dependency {
    fn capture(root: &Path, workspace: &Path, artifact: &Artifact) -> io::Result<Self> {
        let invalid = || io::Error::other("cannot identify all inputs of a dependency");
        let outputs = artifact
            .filenames
            .iter()
            .map(|path| {
                let output = path.as_std_path();
                if !output.starts_with(root) || !output.is_file() {
                    return Err(invalid());
                }
                Ok(output.to_owned())
            })
            .collect::<io::Result<Vec<_>>>()?;
        let output = outputs.first().ok_or_else(invalid)?;
        let stem = output
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(invalid)?;
        let name = stem.strip_prefix("lib").ok_or_else(invalid)?;
        let info = fs::read_to_string(output.with_file_name(format!("{name}.d")))?;
        // rustc emits an empty Make target for each input and escapes spaces only
        let mut inputs = info
            .lines()
            .filter_map(|line| line.strip_suffix(':'))
            .map(|file| workspace.join(file.replace("\\ ", " ")))
            .collect::<Vec<_>>();
        if !inputs
            .iter()
            .any(|p| p == artifact.target.src_path.as_std_path())
        {
            return Err(invalid());
        }
        // Cargo metadata describes the resolved graph but omits some manifest settings
        inputs.push(artifact.manifest_path.clone().into_std_path_buf());
        let digest = Self::hash(&inputs)?;
        Ok(Self {
            inputs,
            digest,
            outputs,
        })
    }

    fn hash(inputs: &[PathBuf]) -> io::Result<String> {
        let mut hash = Hasher::new();
        for path in inputs {
            let mut file = Hasher::new();
            file.update_reader(File::open(path)?)?;
            hash.update(file.finalize().as_bytes());
        }
        Ok(hash.finalize().to_hex().to_string())
    }

    fn refresh(root: &Path) -> io::Result<()> {
        let deps: Vec<Self> = serde_json::from_slice(&fs::read(root.join("inputs.json"))?)?;
        let mut changed = Vec::new();
        let mut records = Vec::new();
        for dep in deps {
            let stale = Self::hash(&dep.inputs)? != dep.digest;
            for path in dep.outputs {
                if !path.starts_with(root)
                    || path.components().any(|c| c == path::Component::ParentDir)
                {
                    return Err(io::Error::other("invalid dependency output"));
                }
                let record = path.with_added_extension("bloodlust");
                if record.try_exists()? {
                    records.push((record, path.clone()));
                }
                if stale {
                    changed.push(path);
                }
            }
        }
        if !changed.is_empty() {
            // a changed crate may itself supply code to the reviewed runtime. Its previous
            // record must be gone before Cargo can start a new consumer of the metadata
            for (record, path) in records {
                fs::remove_file(record)?;
                changed.push(path);
            }
            // missing outputs invalidate downstream units even with a restored timestamp
            changed.sort_unstable();
            changed.dedup();
            for path in changed {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}

fn directory() -> io::Result<PathBuf> {
    let configured = environment::var(DIRECTORY).map(PathBuf::from);
    let root = configured.or_else(|| {
        environment::var("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(environment::var("HOME")?).join(".cache")))
            .map(|p| p.join("bloodlust"))
    });
    path::absolute(root.ok_or_else(|| io::Error::other("set BLOODLUST_CACHE_DIR or HOME"))?)
}

/// Only this file, written last and consumed before compilation, permits reuse
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    generation: RunId,
    digest: String,
}

/// A build in progress, including the lock that protects verification and publication
pub(super) struct Build {
    _lock: File,
    slot: PathBuf,
    generation: RunId,
    context: Hasher,
}

impl Build {
    /// Select a private generation from Cargo arguments and other stable build inputs
    pub(super) fn acquire(
        command: &mut Command,
        toolchain: &Toolchain,
        run: &RunDirectory,
        deadline: Deadline,
    ) -> io::Result<Self> {
        let mut context = Hasher::new();
        field(&mut context, env::current_dir()?.as_os_str().as_bytes());
        for arg in command.get_args() {
            field(&mut context, arg.as_bytes());
        }
        let slot = directory()?.join(context.finalize().to_hex().as_str());
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&slot)?;
        if !slot.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("the cache entry must be a directory"));
        }
        let lock = File::open(&slot)?;
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if !deadline.has_passed() => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out waiting for another check of this target",
                    ));
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }

        // cargo tracks env!, option_env! and rerun-if-env-changed per unit
        let mut environment = env::vars_os().collect::<Vec<_>>();
        environment.sort_unstable();
        for (key, value) in environment {
            if !build_setting(&key) {
                continue;
            }
            field(&mut context, key.as_bytes());
            field(&mut context, value.as_bytes());
        }
        // the host linker and compiler can change a build script or procedural macro
        // reordering unrelated PATH entries must not discard the whole build
        for tool in ["cc", "c++", "ar", "ld", "clang", "gcc"] {
            let path = super::toolchain::search_path(tool)
                .map(fs::canonicalize)
                .transpose()?
                .unwrap_or_default();
            field(&mut context, path.as_os_str().as_bytes());
        }
        for path in [
            env::current_exe()?,
            toolchain.driver.clone(),
            toolchain.rustc.clone(),
            toolchain.cargo.clone(),
            run.path("metadata.json"),
        ] {
            let mut file = Hasher::new();
            file.update_reader(File::open(path)?)?;
            context.update(file.finalize().as_bytes());
        }
        let stamp = slot.join("ready.json");
        let ready = fs::read(&stamp)
            .ok()
            .and_then(|s| serde_json::from_slice::<Ready>(&s).ok());
        output::discard(&stamp)?;
        let reuse = ready.filter(|record| {
            let root = slot.join(record.generation.as_str());
            digest(&context, &root).is_ok_and(|actual| actual == record.digest)
                && Dependency::refresh(&root).is_ok()
        });
        let generation = match reuse {
            Some(record) => record.generation,
            None => {
                // after interruption an orphaned Cargo may still write to the old absolute path
                for entry in fs::read_dir(&slot)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir()
                        && entry
                            .file_name()
                            .to_str()
                            .is_some_and(|name| name.parse::<RunId>().is_ok())
                    {
                        fs::remove_dir_all(entry.path())?;
                    }
                }
                fs::create_dir(slot.join(run.id().as_str()))?;
                run.id().clone()
            }
        };
        let root = slot.join(generation.as_str());
        command
            .env("CARGO_TARGET_DIR", root.join("target"))
            .env("CARGO_BUILD_BUILD_DIR", root.join("build"));

        Ok(Self {
            _lock: lock,
            slot,
            generation,
            context,
        })
    }

    /// Publish only after Cargo, the driver and the report agree on the checked target
    pub(super) fn publish(self, workspace: &Path, artifacts: &[Artifact]) -> io::Result<()> {
        let root = self.slot.join(self.generation.as_str());
        let inputs = artifacts
            .iter()
            .map(|artifact| Dependency::capture(&root, workspace, artifact))
            .collect::<io::Result<Vec<_>>>()?;
        fs::write(root.join("inputs.json"), serde_json::to_vec(&inputs)?)?;
        let record = Ready {
            digest: digest(&self.context, &root)?,
            generation: self.generation,
        };
        output::replace(&self.slot.join("ready.json"), &serde_json::to_vec(&record)?)
    }
}

fn field(hasher: &mut Hasher, bytes: &[u8]) {
    hasher.update(&bytes.len().to_le_bytes()).update(bytes);
}

/// Cover Cargo fingerprints, build script output, runtime records and artifacts together
fn digest(context: &Hasher, root: &Path) -> io::Result<String> {
    fn visit(hash: &mut Hasher, path: &Path) -> io::Result<()> {
        let meta = path.symlink_metadata()?;
        if meta.is_dir() {
            let mut children = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
            children.sort_unstable_by_key(|entry| entry.file_name());
            hash.update(b"d").update(&children.len().to_le_bytes());
            for child in children {
                field(hash, child.file_name().as_bytes());
                visit(hash, &child.path())?;
            }
        } else if meta.is_file() {
            hash.update(b"f").update(&meta.len().to_le_bytes());
            hash.update_reader(File::open(path)?)?;
        } else {
            return Err(io::Error::other("non-regular file in the build directory"));
        }
        Ok(())
    }
    let mut hash = context.clone();
    field(&mut hash, root.as_os_str().as_bytes());
    visit(&mut hash, root)?;
    Ok(hash.finalize().to_hex().to_string())
}
