//! Match Cargo 1.101's actual unit graphs, including build scripts and proc macros
//!
//! Cargo metadata unifies features across workspace members. Only the fingerprints of
//! the artifacts selected by this compilation describe the units that rustc received.

mod native;

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

use cargo_metadata::Artifact;
use serde::{Deserialize, Deserializer};

use super::{OuterUnit, UnitEnvironment};
use crate::{command::cache::dep_info, policy::Profile};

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
}

impl Node {
    fn read(path: &Path) -> io::Result<Self> {
        let package = parent(parent(parent(path)?)?)?
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| io::Error::other("missing Cargo package directory"))?
            .to_owned();
        let mut record: Record = serde_json::from_slice(&fs::read(path)?)?;
        // run-custom-build has no features of its own and points at the compiled build script
        let features = if record.script_execution() {
            if let [LocalInput::Precalculated(value)] = record.local.as_slice()
                && package_mtime(value)
            {
                let unit = parent(parent(path)?)?;
                let stdout = fs::read(unit.join("run/stdout"))?;
                record.local[0] =
                    LocalInput::ScriptOutput(native::script_output(&stdout, &unit.join("out")));
            }
            Vec::new()
        } else {
            serde_json::from_str(&record.features)?
        };
        Ok(Self {
            package,
            features,
            record,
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

    fn lookup(&self, name: &str, hash: u64) -> io::Result<Node> {
        let Some((first, others)) = self.files.get(&hash).and_then(|paths| paths.split_first())
        else {
            return Err(io::Error::other(format!(
                "missing Cargo fingerprint for {name}"
            )));
        };
        let node = Node::read(first)?;
        for path in others {
            if Node::read(path)? != node {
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

fn compare_arguments(
    outer: &[String],
    path: &Path,
    outer_output: &Path,
    inner_output: &Path,
) -> io::Result<BTreeSet<(u64, u64)>> {
    let inner: Vec<String> = serde_json::from_slice(&fs::read(path)?)?;
    let mut scripts = BTreeSet::new();
    for index in 0..outer.len().max(inner.len()) {
        if let (Some(left), Some(right)) = (outer.get(index), inner.get(index)) {
            if left == right {
                continue;
            }
            if index > 0
                && outer[index - 1] == "-L"
                && let Some(pair) = native::Search::pair(left, right, outer_output, inner_output)
            {
                scripts.insert(pair);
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
            describe(&inner)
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

fn compare_environment(artifact: &Path, environment: &UnitEnvironment) -> io::Result<()> {
    let path = dep_info(artifact).ok_or_else(|| io::Error::other("missing rustc dep-info"))?;
    let info = fs::read_to_string(path)?;
    for line in info
        .lines()
        .filter_map(|line| line.strip_prefix("# env-dep:"))
    {
        let (key, value) = match line.split_once('=') {
            Some((key, value)) => (unescape(key)?, Some(unescape(value)?)),
            None => (unescape(line)?, None),
        };
        if environment.get(&key) != value.as_deref().map(OsStr::new) {
            return Err(io::Error::other(format!(
                "environment variable {key} differs"
            )));
        }
    }
    Ok(())
}

pub(in crate::command) fn compare(
    unit: &OuterUnit,
    artifact: &Artifact,
    arguments: &Path,
) -> io::Result<()> {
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
    let mut scripts = compare_arguments(&options.arguments, arguments, output, inner_output)?;
    compare_environment(file.as_std_path(), &unit.environment)?;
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
            return Err(io::Error::other(format!("duplicate --extern {name}")));
        }
    }
    let mut script = unit
        .environment
        .get("OUT_DIR")
        .map(|dir| fingerprint(&adjacent(Path::new(dir))?))
        .transpose()?;
    let mut work = Vec::new();
    for (_, name, _, hash) in Node::read(&adjacent(inner_output)?)?.record.deps {
        let actual = if inner.lookup(&name, hash)?.record.script_execution() {
            script.take()
        } else {
            roots.remove(&name)
        }
        .ok_or_else(|| io::Error::other(format!("missing dependency {name} in cargo check")))?;
        work.push((name, actual, hash));
    }
    if script.is_some() {
        return Err(io::Error::other("extra build script in cargo check"));
    }
    if let Some((name, hash)) = roots.first_key_value() {
        let extra = outer.lookup(name, *hash)?;
        return Err(io::Error::other(format!(
            "extra dependency {} with features {:?}",
            extra.package, extra.features
        )));
    }
    let mut seen = BTreeSet::new();
    while let Some((name, actual, analyzed)) = work.pop() {
        if !seen.insert((actual, analyzed)) {
            continue;
        }
        let a = outer.lookup(&name, actual)?;
        let b = inner.lookup(&name, analyzed)?;
        if a.package != b.package || a.features != b.features {
            return Err(io::Error::other(format!(
                "cargo check built {} with features {:?}, analysis built {} with features {:?}. With --all-targets, dev-dependencies can add features. Try cargo check without --all-targets or set rust-analyzer.check.allTargets to false",
                a.package, a.features, b.package, b.features
            )));
        }
        if let Some(field) = a.record.difference(&b.record) {
            return Err(io::Error::other(format!(
                "different {field} for dependency {}",
                a.package
            )));
        }
        if a.record.script_execution() && b.record.script_execution() {
            scripts.remove(&(actual, analyzed));
        }
        if a.record.deps.len() != b.record.deps.len() {
            return Err(io::Error::other(format!(
                "different dependencies of {}",
                a.package
            )));
        }
        for ((id, alias, public, left), (other_id, other_alias, other_public, right)) in
            a.record.deps.into_iter().zip(b.record.deps)
        {
            if (id, &alias, public) != (other_id, &other_alias, other_public) {
                return Err(io::Error::other(format!(
                    "different dependency {alias} of {}",
                    a.package
                )));
            }
            work.push((alias, left, right));
        }
    }
    if !scripts.is_empty() {
        return Err(io::Error::other(
            "native search paths do not refer to matching build scripts in these builds",
        ));
    }
    Ok(())
}
