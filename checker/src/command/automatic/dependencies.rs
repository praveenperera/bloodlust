//! Match Cargo 1.101's actual unit graphs, including build scripts and proc macros
//!
//! Cargo metadata unifies features across workspace members. Only the fingerprints of
//! the artifacts selected by this compilation describe the units that rustc received.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::{Path, PathBuf},
};

use cargo_metadata::Artifact;
use serde::Deserialize;

use crate::{command::unit::UnitOptions, policy::Profile};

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
struct Record {
    path: u64,
    target: u64,
    features: String,
    deps: Vec<(u64, String, bool, u64)>,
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
        let record: Record = serde_json::from_slice(&fs::read(path)?)?;
        // run-custom-build has no features of its own and points at the compiled build script
        let features = if record.features.is_empty() && record.path == 0 && record.target == 0 {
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

pub(in crate::command) fn compare(
    options: &UnitOptions,
    artifact: &Artifact,
    host: &str,
) -> io::Result<()> {
    let output = options
        .output
        .as_deref()
        .ok_or_else(|| io::Error::other("missing --out-dir"))?;
    let file = artifact
        .filenames
        .first()
        .ok_or_else(|| io::Error::other("missing analysis artifact"))?;
    let inner_output = parent(file.as_std_path())?;
    let inner = Graph::open(inner_output, Some(host))?;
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
    if let Some(dir) = env::var_os("OUT_DIR") {
        roots.insert(
            "build_script_build".into(),
            fingerprint(&adjacent(Path::new(&dir))?)?,
        );
    }
    let mut work = Vec::new();
    for (_, name, _, hash) in Node::read(&adjacent(inner_output)?)?.record.deps {
        let actual = roots
            .remove(&name)
            .ok_or_else(|| io::Error::other(format!("missing dependency {name} in cargo check")))?;
        work.push((name, actual, hash));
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
        if a.package != b.package
            || a.record.path != b.record.path
            || a.record.target != b.record.target
            || a.features != b.features
        {
            return Err(io::Error::other(format!(
                "cargo check built {} with features {:?}, analysis built {} with features {:?}",
                a.package, a.features, b.package, b.features
            )));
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
    Ok(())
}
