//! Match Cargo 1.101's actual unit graphs, including build scripts and proc macros
//!
//! Cargo metadata unifies features across workspace members. Only the fingerprints of
//! the artifacts selected by this compilation describe the units that rustc received.

mod native;

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use cargo_metadata::Artifact;
use serde::{Deserialize, Deserializer};

use super::{OuterUnit, UnitEnvironment};
use crate::{command::unit::CompilerInputs, policy::Profile};

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other(format!("invalid Cargo path {}", path.display())))
}

// <build-dir>/[<triple>/]<profile>/build/<package>/<unit>/out
fn profile_dir(output: &Path) -> io::Result<&Path> {
    let build = parent(parent(parent(output)?)?)?;
    if !output.ends_with("out") || !build.ends_with("build") {
        return Err(io::Error::other(format!(
            "unsupported Cargo output layout {}",
            output.display()
        )));
    }
    parent(build)
}

pub(super) fn profile(output: &Path) -> io::Result<Profile> {
    // recognize the older deps layout long enough to diagnose an unsupported rustc
    let dir = if output.ends_with("deps") {
        parent(output)?
    } else {
        profile_dir(output)?
    };
    match dir.file_name().and_then(|name| name.to_str()) {
        Some("debug") => Ok(Profile::Dev),
        Some("release") => Ok(Profile::Release),
        _ => Err(io::Error::other(
            "use cargo check with the dev or release profile",
        )),
    }
}

// Cargo's DepFingerprint serializes a package ID, extern name, visibility and fingerprint
#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Record {
    rustc: u64,
    path: u64,
    target: u64,
    features: String,
    declared_features: String,
    profile: u64,
    rustflags: Vec<String>,
    config: u64,
    compile_kind: u64,
    local: Vec<LocalInput>,
    deps: Vec<(u64, String, bool, u64)>,
}

// LocalFingerprint stores output locations relative to different build directories.
// Keep the inputs, including the value of every rerun-if-env-changed directive.
#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
enum LocalInput {
    Precalculated(String),
    #[serde(skip)]
    ScriptOutput(blake3::Hash),
    CheckDepInfo {
        #[serde(deserialize_with = "location")]
        dep_info: (),
        fingerprint: String,
    },
    RerunIfChanged {
        #[serde(deserialize_with = "location")]
        output: (),
        paths: Vec<PathBuf>,
    },
    RerunIfEnvChanged {
        var: String,
        val: Option<String>,
    },
}

fn location<'de, D: Deserializer<'de>>(input: D) -> Result<(), D::Error> {
    PathBuf::deserialize(input).map(drop)
}

// PathSource::fingerprint is the newest package file's mtime and name. Even a
// redirected Cargo log can change it between runs. Other Precalculated values
// include source revisions and build script override hashes and must match
fn package_mtime(value: &str) -> bool {
    let Some((time, _)) = value.strip_suffix(')').and_then(|s| s.split_once("s (")) else {
        return false;
    };
    let Some((seconds, nanos)) = time.split_once('.') else {
        return false;
    };
    seconds.parse::<i64>().is_ok() && nanos.len() == 9 && nanos.bytes().all(|b| b.is_ascii_digit())
}

impl Record {
    // Cargo's calculate_run_custom_build sets no source, target or features.
    // The edge name comes from the script's file name and can also be an extern alias
    fn script_execution(&self) -> bool {
        self.features.is_empty() && self.path == 0 && self.target == 0
    }

    fn tracks_reruns(&self) -> bool {
        self.local.iter().any(|input| {
            matches!(
                input,
                LocalInput::RerunIfChanged { .. } | LocalInput::RerunIfEnvChanged { .. }
            )
        })
    }

    fn difference(&self, other: &Self) -> Option<&'static str> {
        [
            ("compiler", self.rustc != other.rustc),
            ("source path", self.path != other.path),
            ("target", self.target != other.target),
            (
                "declared features",
                self.declared_features != other.declared_features,
            ),
            ("rustflags", self.rustflags != other.rustflags),
            ("profile", self.profile != other.profile),
            ("configuration", self.config != other.config),
            ("compile kind", self.compile_kind != other.compile_kind),
            ("local inputs", self.local != other.local),
        ]
        .into_iter()
        .find_map(|(name, differs)| differs.then_some(name))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Node {
    package: String,
    features: Vec<String>,
    record: Record,
    inputs: Inputs,
}

#[derive(Debug, PartialEq, Eq)]
enum Inputs {
    ScriptRun(BTreeSet<OsString>),
    Compilation {
        output: PathBuf,
        reads: BTreeMap<String, Option<String>>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptOwner {
    Selected,
    Dependency,
}

impl Node {
    fn read(path: &Path, owner: ScriptOwner) -> io::Result<Self> {
        let package = parent(parent(parent(path)?)?)?
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| io::Error::other("missing Cargo package directory"))?
            .to_owned();
        let mut record: Record = serde_json::from_slice(&fs::read(path)?)?;
        // run-custom-build has no features of its own and points at the compiled build script
        let (features, inputs) = if record.script_execution() {
            let timestamp = matches!(record.local.as_slice(), [LocalInput::Precalculated(value)] if package_mtime(value));
            // Cargo overrides have no compiled script dependency or saved stdout
            let mut names = BTreeSet::new();
            if timestamp || (owner == ScriptOwner::Selected && !record.deps.is_empty()) {
                let unit = parent(parent(path)?)?;
                let stdout = fs::read(unit.join("run/stdout"))?;
                let script = native::script_output(&stdout, &unit.join("out"), owner);
                names = script.names;
                if timestamp {
                    record.local[0] = LocalInput::ScriptOutput(script.digest);
                }
            }
            (Vec::new(), Inputs::ScriptRun(names))
        } else {
            let output = parent(parent(path)?)?.join("out");
            let reads = recorded_reads(&output)?;
            (
                serde_json::from_str(&record.features)?,
                Inputs::Compilation { output, reads },
            )
        };
        Ok(Self {
            package,
            features,
            record,
            inputs,
        })
    }
}

// Only follow edges from the current --extern files. Other builds can leave any
// number of units with the same name and different features in this directory.
struct Graph {
    files: BTreeMap<u64, Vec<PathBuf>>,
}

impl Graph {
    fn open(output: &Path, host: Option<&str>) -> io::Result<Self> {
        let dir = profile_dir(output)?;
        let mut dirs = vec![dir.join("build")];
        if let Some(host) = host {
            let target = parent(dir)?;
            if !target.ends_with(host) {
                return Err(io::Error::other("cannot locate Cargo host dependencies"));
            }
            let profile = dir
                .file_name()
                .ok_or_else(|| io::Error::other("missing profile"))?;
            dirs.push(parent(target)?.join(profile).join("build"));
        }
        let mut files = BTreeMap::<_, Vec<_>>::new();
        for root in dirs {
            if !root.try_exists()? {
                continue;
            }
            for package in fs::read_dir(root)? {
                let package = package?;
                if !package.file_type()?.is_dir() {
                    continue;
                }
                for unit in fs::read_dir(package.path())? {
                    let dir = unit?.path().join("fingerprint");
                    if !dir.is_dir() {
                        continue;
                    }
                    for file in fs::read_dir(dir)? {
                        let path = file?.path();
                        if path.extension().is_some_and(|ext| ext == "json")
                            && let Ok(hash) = fingerprint(&path)
                        {
                            files.entry(hash).or_default().push(path);
                        }
                    }
                }
            }
        }
        Ok(Self { files })
    }

    fn lookup(&self, name: &str, hash: u64, owner: ScriptOwner) -> io::Result<Node> {
        let Some((first, others)) = self.files.get(&hash).and_then(|paths| paths.split_first())
        else {
            return Err(io::Error::other(format!(
                "missing Cargo fingerprint for {name}"
            )));
        };
        let node = Node::read(first, owner)?;
        for path in others {
            if Node::read(path, owner)? != node {
                return Err(io::Error::other(format!(
                    "ambiguous Cargo fingerprint for {name}"
                )));
            }
        }
        Ok(node)
    }
}

// Cargo writes the little-endian bytes of the hash in hex next to its JSON
fn fingerprint(path: &Path) -> io::Result<u64> {
    let text = fs::read_to_string(path.with_extension(""))?;
    if text.len() != 16 {
        return Err(io::Error::other("incomplete Cargo fingerprint"));
    }
    u64::from_str_radix(&text, 16)
        .map(u64::swap_bytes)
        .map_err(io::Error::other)
}

fn adjacent(output: &Path) -> io::Result<PathBuf> {
    let dir = parent(output)?.join("fingerprint");
    let mut records = Vec::new();
    for file in fs::read_dir(&dir)? {
        let path = file?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            records.push(path);
        }
    }
    match records.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(io::Error::other(format!(
            "expected one Cargo record in {}",
            dir.display()
        ))),
    }
}

// keep the referring variable for diagnostics until the walk verifies the script pair
type ScriptPaths = BTreeMap<(u64, u64), Option<String>>;

fn compare_arguments(
    outer: &[String],
    inner: &[String],
    outer_output: &Path,
    inner_output: &Path,
) -> io::Result<ScriptPaths> {
    let mut scripts = ScriptPaths::new();
    for index in 0..outer.len().max(inner.len()) {
        if let (Some(left), Some(right)) = (outer.get(index), inner.get(index)) {
            if left == right {
                continue;
            }
            if index > 0
                && outer[index - 1] == "-L"
                && let (Some(left), Some(right)) =
                    (left.strip_prefix("native="), right.strip_prefix("native="))
                && let Some(pair) = native::Search::pair(left, right, outer_output, inner_output)
            {
                scripts.insert(pair, None);
                continue;
            }
        }
        let describe = |args: &[String]| match args.get(index) {
            None => "end of arguments".into(),
            Some(arg)
                if matches!(arg.as_str(), "-C" | "--cfg" | "--check-cfg")
                    && index + 1 < args.len() =>
            {
                format!("{arg} {:?}", args[index + 1])
            }
            Some(arg) => format!("{arg:?}"),
        };
        return Err(io::Error::other(format!(
            "rustc argument {} differs: cargo check {}, analysis {}",
            index + 1,
            describe(outer),
            describe(inner)
        )));
    }
    Ok(scripts)
}

// Reverse rustc_interface::passes::escape_dep_env without conflating an empty
// variable, a missing one, or a literal backslash followed by an n
fn unescape(value: &str) -> io::Result<String> {
    let mut decoded = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        decoded.push(if c == '\\' {
            match chars.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('\\') => '\\',
                _ => return Err(io::Error::other("invalid env-dep escape")),
            }
        } else {
            c
        });
    }
    Ok(decoded)
}

// Cargo 1.101 gives each compiler invocation its own output directory, including
// build script compilations which do not have a lib*.rmeta artifact
fn recorded_reads(output: &Path) -> io::Result<BTreeMap<String, Option<String>>> {
    let mut path = None;
    for file in fs::read_dir(output)? {
        let file = file?.path();
        if file.extension().is_some_and(|ext| ext == "d") && path.replace(file).is_some() {
            return Err(io::Error::other("ambiguous rustc dep-info"));
        }
    }
    let info = fs::read_to_string(path.ok_or_else(|| io::Error::other("missing rustc dep-info"))?)?;
    let mut reads = BTreeMap::new();
    for line in info
        .lines()
        .filter_map(|line| line.strip_prefix("# env-dep:"))
    {
        let (key, value) = match line.split_once('=') {
            Some((key, value)) => (unescape(key)?, Some(unescape(value)?)),
            None => (unescape(line)?, None),
        };
        if reads.insert(key, value).is_some() {
            return Err(io::Error::other(
                "duplicate environment read in rustc dep-info",
            ));
        }
    }
    Ok(reads)
}

fn differs(key: &OsStr) -> io::Error {
    io::Error::other(format!(
        "environment variable {} differs. If a build script changes this value on each build, use the explicit check",
        key.to_string_lossy()
    ))
}

fn compare_environment(
    outer: &UnitEnvironment,
    inner: Vec<(OsString, [u8; 32])>,
    changes: &BTreeSet<OsString>,
    script_names: &BTreeSet<OsString>,
) -> io::Result<()> {
    let ignored = |name: &OsStr| per_build(name, changes) || script_names.contains(name);
    let mut remaining: BTreeMap<_, _> = outer.0.iter().collect();
    for (name, digest) in inner {
        let value = remaining.remove(&name);
        if !ignored(&name) && value.is_none_or(|v| blake3::hash(v.as_bytes()).as_bytes() != &digest)
        {
            return Err(differs(&name));
        }
    }
    if let Some(name) = remaining.keys().find(|name| !ignored(name)) {
        return Err(differs(name));
    }
    Ok(())
}

fn per_build(name: &OsStr, changes: &BTreeSet<OsString>) -> bool {
    // derive the command's settings from the actual child environment
    changes.contains(name)
        || matches!(
            name.to_str(),
            // each script run owns a separate directory
            Some("OUT_DIR")
        // Cargo passes its own job server descriptors
        | Some("CARGO_MAKEFLAGS")
        // the outer check can select a dependent package
        | Some("CARGO_PRIMARY_PACKAGE")
        // Cargo sets its library path before [env], which never replaces a Cargo setting
        | Some("LD_LIBRARY_PATH")
        )
}

fn compare_reads(outer: &Inputs, inner: &Inputs, required: &mut ScriptPaths) -> io::Result<()> {
    let (
        Inputs::Compilation {
            output: left,
            reads: a,
        },
        Inputs::Compilation {
            output: right,
            reads: b,
        },
    ) = (outer, inner)
    else {
        return Err(io::Error::other("expected matching compiler invocations"));
    };
    for name in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
        let (one, two) = (a.get(name), b.get(name));
        if one == two {
            continue;
        }
        if let (Some(Some(x)), Some(Some(y))) = (one, two)
            && let Some(pair) = native::Search::pair(x, y, left, right)
        {
            required.insert(pair, Some(name.clone()));
        } else {
            return Err(differs(OsStr::new(name)));
        }
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub(in crate::command) enum ComparisonError {
    #[error(
        "different build script records for dependency {0}. Run the same command again. Cargo can keep the previous record for one build after a script removes its last rerun directive"
    )]
    ScriptRecord(String),
    #[error(
        "{0}. Put settings in the workspace root configuration or environment, or run cargo bloodlust check for the selected package"
    )]
    Other(#[from] io::Error),
}

pub(in crate::command) fn compare(
    unit: &OuterUnit,
    artifact: &Artifact,
    inputs: &Path,
    changes: &BTreeSet<OsString>,
) -> Result<(), ComparisonError> {
    let options = &unit.options;
    let output = options
        .output
        .as_deref()
        .ok_or_else(|| io::Error::other("missing --out-dir"))?;
    let file = artifact
        .filenames
        .first()
        .ok_or_else(|| io::Error::other("missing analysis artifact"))?;
    let inner_output = parent(file.as_std_path())?;
    let inputs: CompilerInputs =
        serde_json::from_slice(&fs::read(inputs)?).map_err(io::Error::other)?;
    let mut scripts =
        compare_arguments(&options.arguments, &inputs.arguments, output, inner_output)?;
    let selected = Node::read(&adjacent(inner_output)?, ScriptOwner::Selected)?;
    let Inputs::Compilation { reads, .. } = &selected.inputs else {
        return Err(io::Error::other("missing selected compilation").into());
    };
    let inner = Graph::open(inner_output, options.target())?;
    let outer = Graph::open(output, options.target())?;
    let mut roots = BTreeMap::new();
    for arg in &options.externs {
        let (name, path) = arg
            .split_once('=')
            .ok_or_else(|| io::Error::other(format!("unsupported --extern {arg}")))?;
        let dir = parent(Path::new(path))?;
        if roots
            .insert(name.to_owned(), fingerprint(&adjacent(dir)?)?)
            .is_some()
        {
            return Err(io::Error::other(format!("duplicate --extern {name}")).into());
        }
    }
    let mut script = unit
        .environment
        .get("OUT_DIR")
        .map(|dir| fingerprint(&adjacent(Path::new(dir))?))
        .transpose()?;
    let mut work = Vec::new();
    let mut seen = BTreeSet::new();
    let mut script_names = BTreeSet::new();
    // only a direct script edge can supply the selected crate's environment
    for (_, name, _, hash) in selected.record.deps {
        let b = inner.lookup(&name, hash, ScriptOwner::Selected)?;
        let actual = if b.record.script_execution() {
            script.take()
        } else {
            roots.remove(&name)
        }
        .ok_or_else(|| io::Error::other(format!("missing dependency {name} in cargo check")))?;
        let a = outer.lookup(&name, actual, ScriptOwner::Selected)?;
        if let (Inputs::ScriptRun(left), Inputs::ScriptRun(right)) = (&a.inputs, &b.inputs) {
            script_names = left.intersection(right).cloned().collect();
        }
        if seen.insert((actual, hash)) {
            work.push(((actual, hash), a, b));
        }
    }
    compare_environment(
        &unit.environment,
        inputs.environment,
        changes,
        &script_names,
    )?;
    // even a per-build value must match exactly when the selected crate reads it
    for (name, value) in reads {
        if unit.environment.get(name) != value.as_deref().map(OsStr::new) {
            return Err(differs(OsStr::new(name)).into());
        }
    }
    if script.is_some() {
        return Err(io::Error::other("extra build script in cargo check").into());
    }
    if let Some((name, hash)) = roots.first_key_value() {
        let extra = outer.lookup(name, *hash, ScriptOwner::Dependency)?;
        return Err(io::Error::other(format!(
            "extra dependency {} with features {:?}",
            extra.package, extra.features
        ))
        .into());
    }
    let mut matched = BTreeSet::new();
    while let Some((pair, a, b)) = work.pop() {
        if a.package != b.package || a.features != b.features {
            return Err(io::Error::other(format!(
                "cargo check built {} with features {:?}, analysis built {} with features {:?}. With --all-targets, dev-dependencies can add features. Try cargo check without --all-targets or set rust-analyzer.check.allTargets to false",
                a.package, a.features, b.package, b.features
            )).into());
        }
        if a.record.script_execution()
            && b.record.script_execution()
            && a.record.tracks_reruns() != b.record.tracks_reruns()
        {
            return Err(ComparisonError::ScriptRecord(a.package));
        }
        if let Some(field) = a.record.difference(&b.record) {
            return Err(io::Error::other(format!(
                "different {field} for dependency {}",
                a.package
            ))
            .into());
        }
        if matches!(
            (&a.inputs, &b.inputs),
            (Inputs::ScriptRun(_), Inputs::ScriptRun(_))
        ) {
            matched.insert(pair);
        } else {
            compare_reads(&a.inputs, &b.inputs, &mut scripts)?;
        }
        if a.record.deps.len() != b.record.deps.len() {
            return Err(
                io::Error::other(format!("different dependencies of {}", a.package)).into(),
            );
        }
        for ((id, alias, public, left), (other_id, other_alias, other_public, right)) in
            a.record.deps.into_iter().zip(b.record.deps)
        {
            if (id, &alias, public) != (other_id, &other_alias, other_public) {
                return Err(io::Error::other(format!(
                    "different dependency {alias} of {}",
                    a.package
                ))
                .into());
            }
            if seen.insert((left, right)) {
                let a = outer.lookup(&alias, left, ScriptOwner::Dependency)?;
                let b = inner.lookup(&alias, right, ScriptOwner::Dependency)?;
                work.push(((left, right), a, b));
            }
        }
    }
    if let Some((_, name)) = scripts.iter().find(|(pair, _)| !matched.contains(pair)) {
        let source = name.as_ref().map_or_else(
            || "native search paths".to_owned(),
            |name| format!("paths in environment variable {name}"),
        );
        return Err(io::Error::other(format!(
            "{source} do not refer to matching build scripts in these builds",
        ))
        .into());
    }
    Ok(())
}
