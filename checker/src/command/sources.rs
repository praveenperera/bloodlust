//! Cargo retains the crates.io source ID when a project replaces it with editable files

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

use cargo_metadata::{Metadata, Package, PackageId, TargetKind};

use super::{
    process::{self, Deadline},
    run_directory::RunDirectory,
    toolchain::Toolchain,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Registry,
    Editable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reuse {
    Cargo,
    Track,
    Rebuild,
}

#[derive(Debug)]
pub(super) struct Sources {
    packages: HashMap<PathBuf, bool>,
    origins: HashMap<PackageId, Origin>,
    expanders: HashSet<PackageId>,
    runtime_inputs: HashSet<PackageId>,
    names: HashMap<PackageId, String>,
    pub(super) key: blake3::Hash,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Proximity {
    Checked,
    Workspace,
    External,
}

impl Sources {
    pub(super) fn new(
        metadata: &Metadata,
        toolchain: &Toolchain,
        run: &RunDirectory,
        deadline: Deadline,
    ) -> Self {
        let registry = toolchain
            .environment
            .var("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(toolchain.environment.var("HOME")?).join(".cargo")))
            .and_then(|home| home.join("registry/src").canonicalize().ok());
        let origins = metadata
            .packages
            .iter()
            .map(|package| {
                let from_registry = package
                    .source
                    .as_ref()
                    .is_some_and(cargo_metadata::Source::is_crates_io)
                    && registry.as_ref().is_some_and(|root| {
                        package
                            .manifest_path
                            .canonicalize()
                            .is_ok_and(|path| path.starts_with(root))
                    });
                let origin = if from_registry {
                    Origin::Registry
                } else {
                    Origin::Editable
                };
                (package.id.clone(), origin)
            })
            .collect::<HashMap<_, _>>();

        // a macro can be re-exported without being expanded in the crate that imports it
        let mut reverse = HashMap::<_, Vec<_>>::new();
        for node in metadata.resolve.iter().flat_map(|graph| &graph.nodes) {
            for dep in &node.deps {
                reverse.entry(&dep.pkg).or_default().push(&node.id);
            }
        }
        // invalidate runtime records only for changes in the runtime dependency graph
        let mut runtime_inputs = HashSet::new();
        let mut pending = metadata
            .packages
            .iter()
            .filter(|p| p.name.as_str() == "bloodlust")
            .map(|p| &p.id)
            .collect::<Vec<_>>();
        while let Some(id) = pending.pop() {
            if runtime_inputs.insert(id.clone())
                && let Some(node) = metadata
                    .resolve
                    .iter()
                    .flat_map(|graph| &graph.nodes)
                    .find(|node| node.id == *id)
            {
                pending.extend(node.deps.iter().map(|dep| &dep.pkg));
            }
        }
        let mut expanders = HashSet::new();
        let mut reviewed = HashSet::new();
        for package in &metadata.packages {
            if origins[&package.id] == Origin::Registry
                || !package
                    .targets
                    .iter()
                    .any(|t| t.kind.contains(&TargetKind::ProcMacro))
            {
                continue;
            }
            let users = if reviewed_macro(package, metadata, &origins) {
                &mut reviewed
            } else {
                &mut expanders
            };
            let mut pending = vec![&package.id];
            while let Some(id) = pending.pop() {
                for &user in reverse.get(id).into_iter().flatten() {
                    if users.insert(user.clone()) {
                        pending.push(user);
                    }
                }
            }
        }

        // the metadata digest fixes this ordering. Also bind reuse to the classification
        // in case a symlink changes which source a manifest actually names
        let mut key = blake3::Hasher::new();
        for package in &metadata.packages {
            let id = &package.id;
            if reviewed.contains(id)
                && !metadata.workspace_members.contains(id)
                && !expanders.contains(id)
            {
                // a path dependency may belong to a different workspace. Ask the same
                // Cargo question as proc-macro-crate before accepting its expansion
                if let Some(digest) = workspace_manifest(package, toolchain, run, deadline) {
                    key.update(digest.as_bytes());
                } else {
                    expanders.insert(id.clone());
                }
            }
            key.update(&[
                u8::from(origins[id] == Origin::Registry),
                u8::from(expanders.contains(id)),
            ]);
        }
        let names = metadata
            .packages
            .iter()
            .map(|package| (package.id.clone(), package.name.to_string()))
            .collect();
        Self {
            packages: metadata
                .packages
                .iter()
                .filter_map(|package| {
                    let directory = package.manifest_path.parent()?.as_std_path().to_owned();
                    Some((directory, metadata.workspace_members.contains(&package.id)))
                })
                .collect(),
            origins,
            expanders,
            runtime_inputs,
            names,
            key: key.finalize(),
        }
    }

    /// Uses the innermost package so a member inside the root package keeps its identity
    pub(super) fn proximity(&self, workspace: &Path, checked: &Path, file: &str) -> Proximity {
        for directory in workspace.join(file).ancestors() {
            if directory == checked {
                return Proximity::Checked;
            }
            if let Some(&member) = self.packages.get(directory) {
                return if member {
                    Proximity::Workspace
                } else {
                    Proximity::External
                };
            }
        }
        Proximity::External
    }

    pub(super) fn supplies_runtime(&self, id: &PackageId) -> bool {
        self.runtime_inputs.contains(id) || !self.origins.contains_key(id)
    }

    // only a known package name can rule out the driver's runtime version check
    pub(super) fn may_be_runtime(&self, id: &PackageId) -> bool {
        self.names.get(id).is_none_or(|name| name == "bloodlust")
    }

    pub(super) fn reuse(&self, id: &PackageId) -> Reuse {
        if self.expanders.contains(id) {
            Reuse::Rebuild
        } else if self.origins.get(id) == Some(&Origin::Registry) {
            Reuse::Cargo
        } else {
            Reuse::Track
        }
    }

    /// Returns the name for people, or the whole ID of a package that the metadata does not list
    pub(super) fn name<'a>(&'a self, id: &'a PackageId) -> &'a str {
        self.names.get(id).unwrap_or(&id.repr)
    }
}

fn workspace_manifest(
    package: &Package,
    toolchain: &Toolchain,
    run: &RunDirectory,
    deadline: Deadline,
) -> Option<blake3::Hash> {
    let mut command = toolchain.cargo();
    command
        .args([
            "locate-project",
            "--workspace",
            "--message-format=plain",
            "--manifest-path",
        ])
        .arg(&package.manifest_path);
    let path = run.path("workspace.txt");
    process::run("cargo locate-project", &mut command, &path, deadline).ok()?;
    let manifest = fs::read_to_string(path).ok()?;
    Some(blake3::hash(&fs::read(manifest.strip_suffix('\n')?).ok()?))
}

// the only editable macro whose expansion inputs we track. In addition to its tokens
// it uses proc-macro-crate to read the consumer's manifest and its workspace manifest
fn reviewed_macro(
    package: &Package,
    metadata: &Metadata,
    origins: &HashMap<PackageId, Origin>,
) -> bool {
    if package.name.as_str() != "bloodlust-macros"
        || package.version.to_string() != env!("CARGO_PKG_VERSION")
    {
        return false;
    }
    let Some(dir) = package.manifest_path.parent() else {
        return false;
    };
    let Some(graph) = metadata.resolve.as_ref() else {
        return false;
    };
    let Some(node) = graph.nodes.iter().find(|n| n.id == package.id) else {
        return false;
    };
    let runtime = metadata.packages.iter().any(|p| {
        p.name.as_str() == "bloodlust"
            && p.version == package.version
            && p.manifest_path.parent() == dir.parent()
            && graph
                .nodes
                .iter()
                .any(|n| n.id == p.id && n.deps.iter().any(|d| d.pkg == package.id))
    });
    // aliases can otherwise supply different expansion code under the same name
    let helpers = ["proc_macro_crate", "proc_macro2", "quote", "syn"];
    let verified_helpers = node.deps.len() == helpers.len()
        && helpers.into_iter().all(|name| {
            node.deps.iter().any(|dep| {
                dep.name == name
                    && origins.get(&dep.pkg) == Some(&Origin::Registry)
                    && metadata.packages.iter().any(|p| {
                        p.id == dep.pkg
                            && p.name.as_str().replace('-', "_") == name
                            && (name != "proc_macro_crate" || p.version.to_string() == "3.5.0")
                    })
            })
        });
    runtime
        && package.targets.iter().all(|t| {
            !t.kind.contains(&TargetKind::CustomBuild)
                && (!t.kind.contains(&TargetKind::ProcMacro)
                    || t.src_path == dir.join("src/lib.rs"))
        })
        && verified_helpers
        && macro_digest(dir.as_std_path()).is_ok_and(|digest| digest == REVIEWED)
}

const REVIEWED: &str = "94fd990bb1fa2ecaf028f5597d75c28f3202ae61d8575acc89d964f30ba3bee9";

fn macro_digest(dir: &Path) -> io::Result<String> {
    let mut hash = blake3::Hasher::new();
    for name in [
        "lib.rs",
        "expand.rs",
        "function.rs",
        "policy.rs",
        "condition.rs",
        "condition/witness.rs",
    ] {
        hash.update(blake3::hash(&fs::read(dir.join("src").join(name))?).as_bytes());
    }
    Ok(hash.finalize().to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::{Path, REVIEWED, macro_digest};

    #[test]
    fn reviewed_macro_tracks_only_package_and_workspace_manifests() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bloodlust-macros");
        let actual = macro_digest(&dir).unwrap();
        assert_eq!(
            REVIEWED, actual,
            "Review the files read by the macro before setting REVIEWED in command/sources.rs to {actual}"
        );
    }
}
