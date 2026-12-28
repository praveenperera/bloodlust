//! One writer per selection. Only a fully checked generation can become the next build directory

use std::{
    collections::{BTreeMap, BTreeSet},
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
use cargo_metadata::{Artifact, PackageId, Target};
use serde::{Deserialize, Serialize};

use super::{
    environment, output, process::Deadline, run_directory::RunDirectory, selection::BuildPlan,
    sources::Reuse, toolchain::Toolchain,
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

/// Cargo can leave more than one profile's artifacts in a single directory
#[derive(Default, Serialize, Deserialize)]
struct Inventory {
    outputs: BTreeMap<PathBuf, Dependency>,
    scripts: BTreeSet<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Dependency {
    package: PackageId,
    target: Target,
    inputs: Inputs,
    supplies_runtime: bool,
}

#[derive(Serialize, Deserialize)]
enum Inputs {
    Registry,
    Selected,
    ExpandAgain,
    Tracked { paths: Vec<PathBuf>, digest: String },
}

impl Inputs {
    fn capture(
        workspace: &Path,
        artifact: &Artifact,
        path: &Path,
        reuse: Reuse,
    ) -> io::Result<Self> {
        match reuse {
            Reuse::Cargo if artifact.target.name != "bloodlust" => return Ok(Self::Registry),
            Reuse::Rebuild => return Ok(Self::ExpandAgain),
            Reuse::Track | Reuse::Cargo => {}
        }
        let invalid = || io::Error::other("cannot identify all inputs of a dependency");
        let info = fs::read_to_string(dep_info(path).ok_or_else(invalid)?)?;
        // rustc emits an empty Make target for each input and escapes spaces only
        let mut paths = info
            .lines()
            .filter_map(|line| line.strip_suffix(':'))
            .map(|file| workspace.join(file.replace("\\ ", " ")))
            .collect::<Vec<_>>();
        if !paths
            .iter()
            .any(|p| p == artifact.target.src_path.as_std_path())
        {
            return Err(invalid());
        }
        // proc-macro-crate can read either manifest, including inherited dependencies
        let manifest = artifact.manifest_path.as_std_path();
        paths.push(manifest.to_owned());
        paths.push(workspace.join("Cargo.toml"));
        let checksums = manifest.with_file_name(".cargo-checksum.json");
        if checksums.try_exists()? {
            #[derive(Deserialize)]
            struct Checksums {
                files: BTreeMap<String, String>,
            }
            let entries: Checksums = serde_json::from_slice(&fs::read(&checksums)?)?;
            let dir = manifest.parent().ok_or_else(invalid)?;
            paths.extend(entries.files.keys().map(|name| dir.join(name)));
            paths.push(checksums);
        }
        let digest = Self::hash(&paths)?;
        Ok(Self::Tracked { paths, digest })
    }

    fn hash(inputs: &[PathBuf]) -> io::Result<String> {
        let mut hash = Hasher::new();
        for path in inputs {
            let mut file = Hasher::new();
            file.update_reader(File::open(path)?)?;
            hash.update(file.finalize().as_bytes());
            hash.update(&[u8::from(has_rival(path)?)]);
        }
        Ok(hash.finalize().to_hex().to_string())
    }

    fn stale(&self) -> io::Result<bool> {
        match self {
            Self::Registry | Self::Selected => Ok(false),
            Self::ExpandAgain => Ok(true),
            Self::Tracked { paths, digest } => match Self::hash(paths) {
                Ok(current) => Ok(current != *digest),
                // a moved or deleted file changes only the crate that read it
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
                Err(error) => Err(error),
            },
        }
    }
}

/// Looks for the second file that `mod name;` could mean, which makes the compiler refuse both
///
/// Nothing else reports a new one, because a build lists only the files that it has read
fn has_rival(source: &Path) -> io::Result<bool> {
    if source.extension() != Some(OsStr::new("rs")) {
        return Ok(false);
    }
    let rival = if source.file_name() == Some(OsStr::new("mod.rs")) {
        source
            .parent()
            .map(|module| module.with_added_extension("rs"))
    } else {
        Some(source.with_extension("").join("mod.rs"))
    };
    match rival.map(|path| path.try_exists()).transpose() {
        // a file has the name of the module directory
        Err(error) if error.kind() == io::ErrorKind::NotADirectory => Ok(false),
        exists => Ok(exists?.unwrap_or(false)),
    }
}

pub(super) fn dep_info(path: &Path) -> Option<PathBuf> {
    let name = path.file_stem()?.to_str()?.strip_prefix("lib")?;
    Some(path.with_file_name(format!("{name}.d")))
}

impl Inventory {
    fn refresh(root: &Path, plan: &BuildPlan) -> io::Result<Self> {
        let mut inventory: Self = serde_json::from_slice(&fs::read(root.join("inputs.json"))?)?;
        for dir in &inventory.scripts {
            if !dir.starts_with(root)
                || !dir.ends_with("out")
                || dir.components().any(|c| c == path::Component::ParentDir)
                || !dir.symlink_metadata()?.is_dir()
                || !dir.canonicalize()?.starts_with(root.canonicalize()?)
            {
                return Err(io::Error::other("invalid build script output directory"));
            }
            // discard both Cargo directives and untracked generated files
            output::discard(&dir.with_file_name("output"))?;
            fs::remove_dir_all(dir)?;
        }
        let mut changed = BTreeSet::new();
        let mut records = Vec::new();
        let mut invalidate_runtime = !inventory.scripts.is_empty();
        for (path, dep) in &inventory.outputs {
            let inputs = &dep.inputs;
            check_output(root, path)?;
            let record = path.with_added_extension("bloodlust");
            if record.try_exists()? {
                // a selected runtime must earn a new record even if rustc emits identical bytes
                invalidate_runtime |= matches!(inputs, Inputs::Selected);
                records.push((record, path.clone()));
            }
            // only selected outputs depend on the old request file. A library built
            // as a dependency must produce its first report when the selection grows
            let newly_selected = !matches!(inputs, Inputs::Selected)
                && plan
                    .units
                    .iter()
                    .any(|unit| unit.matches(&dep.package, &dep.target));
            if newly_selected
                || (!inventory.scripts.is_empty() && matches!(inputs, Inputs::Tracked { .. }))
                || inputs.stale()?
            {
                invalidate_runtime |= dep.supplies_runtime;
                changed.insert(path.clone());
            }
        }
        if invalidate_runtime {
            // a changed crate may itself supply code to the reviewed runtime
            for (record, path) in records {
                fs::remove_file(record)?;
                changed.insert(path);
            }
        }
        // missing outputs invalidate downstream units even with a restored timestamp
        for path in changed {
            inventory.outputs.remove(&path);
            fs::remove_file(path)?;
        }
        Ok(inventory)
    }

    fn register(
        &mut self,
        root: &Path,
        plan: &BuildPlan,
        artifact: &Artifact,
        reuse: Option<Reuse>,
    ) -> io::Result<()> {
        for output in &artifact.filenames {
            let path = output.as_std_path();
            check_output(root, path)?;
            let inputs = match reuse {
                Some(policy) => Inputs::capture(&plan.workspace, artifact, path, policy)?,
                None => Inputs::Selected,
            };
            self.outputs.insert(
                path.to_owned(),
                Dependency {
                    package: artifact.package_id.clone(),
                    target: artifact.target.clone(),
                    inputs,
                    supplies_runtime: plan.sources.supplies_runtime(&artifact.package_id),
                },
            );
        }
        Ok(())
    }

    /// A Rust library can leave a metadata sidecar that Cargo does not list separately
    fn covers(&self, path: &Path) -> bool {
        self.outputs.contains_key(path)
            || (path.extension() == Some(OsStr::new("rmeta"))
                && self.outputs.contains_key(&path.with_extension("rlib")))
    }
}

fn check_output(root: &Path, path: &Path) -> io::Result<()> {
    if !path.starts_with(root)
        || path.components().any(|c| c == path::Component::ParentDir)
        || !path.symlink_metadata()?.is_file()
        || !path.canonicalize()?.starts_with(root.canonicalize()?)
    {
        return Err(io::Error::other("invalid dependency output"));
    }
    Ok(())
}

/// Cache that this run cannot use
pub(super) enum Refused {
    /// Only the place is unusable, so a temporary build can replace it
    Unavailable(io::Error),
    /// The user has to act, or the content is suspicious
    Failed(io::Error),
}

impl From<io::Error> for Refused {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Self::Unavailable(error)
            }
            _ => Self::Failed(error),
        }
    }
}

/// Directory of all cache entries and who decided on it
enum Location {
    /// Value of `BLOODLUST_CACHE_DIR`, where a mistake must not go unnoticed
    Chosen(PathBuf),
    /// Usual place, which a service or CI job may not have
    Usual(PathBuf),
}

impl Location {
    fn find(environment: &environment::CargoEnvironment) -> Result<Self, Refused> {
        if let Some(path) = environment.var(DIRECTORY) {
            return Ok(Self::Chosen(path.into()));
        }
        environment
            .var("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(environment.var("HOME")?).join(".cache")))
            .map(|cache| Self::Usual(cache.join("bloodlust")))
            .ok_or_else(|| {
                Refused::Unavailable(io::Error::other("set BLOODLUST_CACHE_DIR or HOME"))
            })
    }

    /// Creates the entry `name` and returns its only absolute path, without links or `..`
    fn prepare(self, name: &str) -> Result<PathBuf, Refused> {
        let (Self::Chosen(root) | Self::Usual(root)) = &self;
        create_entry(root, name).map_err(|error| {
            let error = io::Error::new(error.kind(), format!("`{}`: {error}", root.display()));
            match self {
                Self::Chosen(_) => error.into(),
                Self::Usual(_) => Refused::Unavailable(error),
            }
        })
    }
}

fn create_entry(root: &Path, name: &str) -> io::Result<PathBuf> {
    let mut private = DirBuilder::new();
    private.mode(0o700).recursive(true).create(root)?;
    let entry = root.canonicalize()?.join(name);

    match private.recursive(false).create(&entry) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(entry),
    }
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
    inventory: Inventory,
}

impl Build {
    /// Select a private generation from Cargo arguments and other stable build inputs
    pub(super) fn acquire(
        command: &Command,
        toolchain: &Toolchain,
        run: &RunDirectory,
        deadline: Deadline,
        plan: &BuildPlan,
    ) -> Result<Self, Refused> {
        let mut context = Hasher::new();
        field(&mut context, env::current_dir()?.as_os_str().as_bytes());
        for arg in command.get_args() {
            field(&mut context, arg.as_bytes());
        }
        let slot = Location::find(&toolchain.environment)?
            .prepare(context.finalize().to_hex().as_str())?;
        context.update(plan.sources.key.as_bytes());
        if !slot.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("the cache entry must be a directory").into());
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
                    )
                    .into());
                }
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }

        // cargo tracks env!, option_env! and rerun-if-env-changed per unit
        for (key, value) in toolchain.environment.entries() {
            if !build_setting(key) {
                continue;
            }
            field(&mut context, key.as_bytes());
            field(&mut context, value.as_bytes());
        }
        // the host linker and compiler can change a build script or procedural macro
        // reordering unrelated PATH entries must not discard the whole build
        for tool in ["cc", "c++", "ar", "ld", "clang", "gcc"] {
            let path = toolchain
                .environment
                .search_path(tool)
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
            run.metadata(),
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
        let reuse = ready.and_then(|record| {
            let root = slot.join(record.generation.as_str());
            if digest(&context, &root, None).ok()? != record.digest {
                return None;
            }
            Some((record.generation, Inventory::refresh(&root, plan).ok()?))
        });
        let (generation, inventory) = match reuse {
            Some(previous) => previous,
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
                (run.id().clone(), Inventory::default())
            }
        };
        Ok(Self {
            _lock: lock,
            slot,
            generation,
            context,
            inventory,
        })
    }

    pub(super) fn root(&self) -> PathBuf {
        self.slot.join(self.generation.as_str())
    }

    /// Retain every surviving artifact even if this run chose another profile override
    pub(super) fn publish(
        mut self,
        run: &RunDirectory,
        plan: &BuildPlan,
        artifacts: &[(Artifact, Reuse)],
        targets: &[Artifact],
        scripts: &[PathBuf],
    ) -> io::Result<()> {
        // a waiting run continues at once, and Cargo would reuse the targets as long as this exists
        output::discard(&run.request())?;
        let root = self.root();
        self.inventory.outputs.retain(|path, _| path.exists());
        self.inventory.scripts = scripts.iter().cloned().collect();
        for (artifact, policy) in artifacts {
            // a local script can change a source after rustc has already read it
            let policy = if !scripts.is_empty()
                && (*policy != Reuse::Cargo || artifact.target.name == "bloodlust")
            {
                Reuse::Rebuild
            } else {
                *policy
            };
            self.inventory
                .register(&root, plan, artifact, Some(policy))?;
        }
        for target in targets {
            self.inventory.register(&root, plan, target, None)?;
        }
        fs::write(
            root.join("inputs.json"),
            serde_json::to_vec(&self.inventory)?,
        )?;
        let record = Ready {
            digest: digest(&self.context, &root, Some(&self.inventory))?,
            generation: self.generation,
        };
        output::replace(&self.slot.join("ready.json"), &serde_json::to_vec(&record)?)
    }
}

fn field(hasher: &mut Hasher, bytes: &[u8]) {
    hasher.update(&bytes.len().to_le_bytes()).update(bytes);
}

/// Cover Cargo fingerprints, build script output, runtime records and artifacts together
fn digest(context: &Hasher, root: &Path, inventory: Option<&Inventory>) -> io::Result<String> {
    fn visit(
        hash: &mut Hasher,
        root: &Path,
        path: &Path,
        inventory: Option<&Inventory>,
    ) -> io::Result<()> {
        let meta = path.symlink_metadata()?;
        if meta.is_dir() {
            let mut children = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
            children.sort_unstable_by_key(|entry| entry.file_name());
            hash.update(b"d").update(&children.len().to_le_bytes());
            for child in children {
                field(hash, child.file_name().as_bytes());
                visit(hash, root, &child.path(), inventory)?;
            }
        } else if meta.is_file() {
            if let Some(index) = inventory
                && matches!(
                    path.extension().and_then(OsStr::to_str),
                    Some("rmeta" | "rlib" | "so")
                )
                && dep_info(path).is_some_and(|info| info.exists())
                && !index.covers(path)
            {
                return Err(io::Error::other(format!(
                    "missing input record for {}",
                    path.display()
                )));
            }
            hash.update(b"f").update(&meta.len().to_le_bytes());
            hash.update_reader(File::open(path)?)?;
        } else if meta.is_symlink() {
            // the ordinary tree walk hashes the referent, even for directory links
            if path == root || !path.canonicalize()?.starts_with(root.canonicalize()?) {
                return Err(io::Error::other("link leaves the build directory"));
            }
            hash.update(b"l");
            field(hash, fs::read_link(path)?.as_os_str().as_bytes());
        } else {
            return Err(io::Error::other("non-regular file in the build directory"));
        }
        Ok(())
    }
    let mut hash = context.clone();
    field(&mut hash, root.as_os_str().as_bytes());
    visit(&mut hash, root, root, inventory)?;
    Ok(hash.finalize().to_hex().to_string())
}
