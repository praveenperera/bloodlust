//! Resolution of the selected package and target through Cargo metadata

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use cargo_metadata::{
    CrateType, DependencyKind, Metadata, MetadataCommand, PackageId, TargetKind as CargoKind,
    semver::Version,
};
use serde::Deserialize;
use thiserror::Error;

use super::{
    arguments::{BuildArguments, FeatureSelection, Packages, Selection, TargetSelector},
    process::{self, Deadline, ProcessError},
    run_directory::RunDirectory,
    sources::Sources,
    toolchain::Toolchain,
};
use crate::policy::{
    DuplicateFeature, FeatureName, FeatureSet, InvalidValue, MustFinish, PackageName, Target,
    TargetKind, TargetName, parse_must_finish,
};

const CHECKER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Selection that Cargo cannot resolve to one supported target
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SelectionError {
    /// No member provides the requested kind of target
    #[error("no selected package has a {0} target")]
    MissingAcrossPackages(String),
    /// No targets were selected
    #[error("no library or binary was selected")]
    NoTargets,
    /// Cargo could not describe the workspace
    #[error("cannot resolve the workspace. The lockfile must exist and be up to date")]
    Metadata(#[source] ProcessError),
    /// The output of Cargo could not be read
    #[error("cannot read the output of cargo metadata")]
    Read(#[from] io::Error),
    /// The output of Cargo is malformed
    #[error("cargo metadata printed invalid data")]
    Parse(#[from] cargo_metadata::Error),
    /// The output of Cargo has no resolved graph for the package
    #[error("cargo metadata did not resolve the features of `{0}`")]
    Unresolved(PackageName),
    /// The selected target uses a library from another release
    #[error(
        "`{package}` uses bloodlust {library}, but bloodlust-checker is {CHECKER_VERSION}. \
         Allow {CHECKER_VERSION} in Cargo.toml and run `cargo update -p bloodlust@{library} --precise {CHECKER_VERSION}`, \
         or install checker {library} as described at https://crates.io/crates/bloodlust-checker/{library}"
    )]
    LibraryVersion {
        /// Selected package
        package: PackageName,
        /// Version of the direct dependency
        library: Version,
    },
    /// No workspace member has this name
    #[error("the workspace has no package `{0}`")]
    MissingPackage(PackageName),
    /// Several workspace members have this name
    #[error("the workspace has more than one package `{0}`")]
    AmbiguousPackage(PackageName),
    /// The package has no such target
    #[error("package `{package}` has no {target} target")]
    MissingTarget {
        /// Selected package
        package: PackageName,
        /// Selected target
        target: String,
    },
    /// The package has several such targets
    #[error("package `{package}` has more than one {target} target")]
    AmbiguousTarget {
        /// Selected package
        package: PackageName,
        /// Selected target
        target: String,
    },
    /// The library is not an ordinary Rust library
    #[error(
        "cannot check the library of `{0}`. Add the `rlib` crate type or select other packages with `-p`"
    )]
    UnsupportedLibrary(PackageName),
    /// Cargo returned a name outside the supported form
    #[error("cargo metadata returned an unsupported name")]
    Name(#[from] InvalidValue),
    /// Cargo returned an invalid feature list
    #[error(transparent)]
    Features(#[from] FeatureListError),
    /// The manifest of a selected package asks for something else than this release can check
    #[error("`[package.metadata.bloodlust]` of `{package}` is invalid")]
    Manifest {
        /// Selected package
        package: PackageName,
        /// Cause
        source: serde_json::Error,
    },
    /// A table that nothing reads would look like a request that holds
    #[error(
        "`[workspace.metadata.bloodlust]` is not supported. Use `[package.metadata.bloodlust]` in each package"
    )]
    WorkspaceManifest,
}

/// Feature list of Cargo that is malformed
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum FeatureListError {
    /// A name has an unsupported form
    #[error("cargo returned an unsupported feature name")]
    Name(#[from] InvalidValue),
    /// A name appears twice
    #[error("cargo returned a repeated feature")]
    Repeated(#[from] DuplicateFeature),
}

/// Target under analysis as Cargo identifies it
#[derive(Debug)]
pub(super) struct SelectedUnit {
    pub(super) package_id: PackageId,
    pub(super) package: PackageName,
    pub(super) target: Target,
    /// Cargo's own description, compared with the built artifact
    pub(super) cargo_target: cargo_metadata::Target,
    /// Directory of the manifest, as Cargo passes it to the compiler
    pub(super) directory: PathBuf,
    /// Workspace features for early rejection of impossible single-target expectations only
    pub(super) resolved_features: FeatureSet,
    pub(super) requirement: Requirement,
    pub(super) must_finish: BTreeSet<MustFinish>,
    pub(super) can_receive_duty: bool,
}

/// Table `[package.metadata.bloodlust]` of a manifest
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Settings {
    #[serde(deserialize_with = "must_finish")]
    must_finish: BTreeSet<MustFinish>,
}

fn must_finish<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeSet<MustFinish>, D::Error> {
    use serde::de::Error as _;

    let names = Vec::<MustFinish>::deserialize(deserializer)?;
    if names.is_empty() {
        return Err(D::Error::custom("`must-finish` needs at least one type"));
    }

    parse_must_finish(names).map_err(D::Error::custom)
}

/// Reads what the manifest of a package asks for
fn requested(
    package: &cargo_metadata::Package,
    name: &PackageName,
) -> Result<BTreeSet<MustFinish>, SelectionError> {
    let Some(table) = package.metadata.get("bloodlust") else {
        return Ok(BTreeSet::new());
    };

    Settings::deserialize(table)
        .map(|settings| settings.must_finish)
        .map_err(|source| SelectionError::Manifest {
            package: name.clone(),
            source,
        })
}

/// Target that Cargo can leave out of the build, with the reason why it cannot be judged
#[derive(Debug)]
pub(super) struct RefusedTarget {
    pub(super) package_id: PackageId,
    pub(super) cargo_target: cargo_metadata::Target,
    pub(super) reason: Arc<SelectionError>,
}

/// Only Cargo knows which dependency features enable a default binary
#[derive(Debug)]
pub(super) enum Requirement {
    Required,
    IfBuilt,
}

pub(super) struct UnsupportedLibrary {
    pub(super) package: PackageName,
    pub(super) target: Target,
    pub(super) features: FeatureSet,
    pub(super) contracts: ContractAccess,
}

/// Whether a library that the driver cannot inspect can declare a contract or ask for the crate-wide
/// check
pub(super) enum ContractAccess {
    Absent,
    Possible,
}

impl UnsupportedLibrary {
    fn resolve(
        metadata: &Metadata,
        id: &PackageId,
        package: PackageName,
        name: TargetName,
    ) -> Result<Self, SelectionError> {
        let unresolved = || SelectionError::Unresolved(package.clone());
        let graph = metadata.resolve.as_ref().ok_or_else(unresolved)?;
        let node = graph
            .nodes
            .iter()
            .find(|node| node.id == *id)
            .ok_or_else(unresolved)?;
        Ok(Self {
            contracts: ContractAccess::resolve(metadata, graph, node).ok_or_else(unresolved)?,
            package,
            target: Target {
                kind: TargetKind::Lib,
                name,
            },
            features: parse_features(node.features.iter().map(ToString::to_string))?,
        })
    }
}

impl ContractAccess {
    fn resolve<'a>(
        metadata: &Metadata,
        graph: &'a cargo_metadata::Resolve,
        node: &'a cargo_metadata::Node,
    ) -> Option<Self> {
        // start with edges, since the macro crate cannot use its own attribute
        let mut pending = vec![node];
        let mut visited = BTreeSet::new();
        while let Some(current) = pending.pop() {
            for dep in &current.deps {
                if !dep
                    .dep_kinds
                    .iter()
                    .any(|kind| kind.kind == DependencyKind::Normal)
                    || !visited.insert(&dep.pkg)
                {
                    continue;
                }
                // resolve the package ID because a dependency can be renamed or re-exported
                let dependency = metadata.packages.iter().find(|p| p.id == dep.pkg)?;
                if matches!(dependency.name.as_str(), "bloodlust" | "bloodlust-macros") {
                    return Some(Self::Possible);
                }
                pending.push(graph.nodes.iter().find(|n| n.id == dep.pkg)?);
            }
        }
        Some(Self::Absent)
    }
}

/// Dependencies that Cargo links into a selected target itself
///
/// Each of them brings only its normal dependencies
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Linked {
    /// Those of a library or binary
    Normal,
    /// Those of its test harness, which also gets the development dependencies
    Harness,
}

impl Linked {
    fn contains(self, kind: DependencyKind) -> bool {
        match kind {
            DependencyKind::Normal => true,
            DependencyKind::Development => self == Self::Harness,
            _ => false,
        }
    }
}

pub(super) struct BuildPlan {
    pub(super) units: Vec<SelectedUnit>,
    pub(super) packages: Vec<PackageId>,
    pub(super) unsupported: Vec<UnsupportedLibrary>,
    /// A binary may need its package library even when only binaries were requested
    pub(super) other_libraries: Vec<(PackageId, cargo_metadata::Target)>,
    /// Targets that no run can judge. They only matter when Cargo builds one
    pub(super) refused: Vec<RefusedTarget>,
    /// Binaries among them that Cargo leaves out of an ordinary build
    pub(super) gated: Vec<(PackageName, Target)>,
    /// Cargo can replay scripts from immutable registry releases under its build contract
    pub(super) sources: Sources,
    pub(super) workspace: PathBuf,
}

/// Asks Cargo for the packages and features of the workspace, without a change to the lockfile
fn locked_metadata(
    manifest: &Path,
    features: &FeatureSelection,
    toolchain: &Toolchain,
    run: &RunDirectory,
    deadline: Deadline,
) -> Result<Metadata, SelectionError> {
    let mut command = toolchain.cargo();
    command
        .args(["metadata", "--format-version", "1", "--locked"])
        .args(["--filter-platform", toolchain.pin.host.as_str()])
        .arg("--manifest-path")
        .arg(manifest)
        // no code is compiled here, and a configured wrapper must not run
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "");
    features.apply(&mut command);

    let output = run.metadata();
    process::run("cargo metadata", &mut command, &output, deadline)
        .map_err(SelectionError::Metadata)?;

    let metadata = MetadataCommand::parse(fs::read_to_string(output)?)?;
    if metadata.workspace_metadata.get("bloodlust").is_some() {
        return Err(SelectionError::WorkspaceManifest);
    }

    Ok(metadata)
}

/// One executable, with the libraries of the workspace that Cargo can build for it
pub(super) struct ExecutablePlan {
    pub(super) plan: BuildPlan,
    pub(super) executable: PackageId,
    /// Where Cargo puts the files of this workspace
    pub(super) target_directory: PathBuf,
}

impl ExecutablePlan {
    pub(super) fn resolve(
        arguments: &BuildArguments,
        toolchain: &Toolchain,
        run: &RunDirectory,
        deadline: Deadline,
    ) -> Result<Self, SelectionError> {
        let BuildArguments {
            manifest_path,
            package,
            bin,
            features,
            ..
        } = arguments;
        let metadata = locked_metadata(manifest_path, features, toolchain, run, deadline)?;
        let selector = TargetSelector::Bin(bin.clone());
        let mut units = Vec::new();
        let mut packages = Vec::new();
        let mut refused = Vec::new();
        let mut executable = None;
        for member in metadata.workspace_packages() {
            packages.push(member.id.clone());
            for target in &member.targets {
                let is_executable =
                    member.name.as_str() == package.as_str() && selector.selects(target);
                if is_executable && executable.replace(member.id.clone()).is_some() {
                    return Err(SelectionError::AmbiguousTarget {
                        package: package.clone(),
                        target: selector.describe(),
                    });
                }
                // Cargo builds another kind of library only for the build itself. If one ends up
                // in the program, it has no matching request and ends the run
                let is_library = target
                    .crate_types
                    .iter()
                    .any(|kind| matches!(kind, CrateType::Lib | CrateType::RLib))
                    && TargetSelector::Lib.selects(target);
                let (kind, requirement) = match (is_executable, is_library) {
                    (true, _) => (TargetKind::Bin, Requirement::Required),
                    (false, true) => (TargetKind::Lib, Requirement::IfBuilt),
                    (false, false) => continue,
                };
                let unit = PackageName::try_from(member.name.to_string())
                    .map_err(SelectionError::from)
                    .and_then(|name| {
                        let must_finish = requested(member, &name)?;
                        SelectedUnit::new(
                            &metadata,
                            member,
                            target,
                            kind,
                            requirement,
                            must_finish,
                            Linked::Normal,
                        )
                    });
                match unit {
                    Ok(unit) => units.push(unit),
                    Err(error) if is_executable => return Err(error),
                    // the program may not need this library at all
                    Err(error) => refused.push(RefusedTarget::new(member, target, error)),
                }
            }
        }
        let Some(executable) = executable else {
            return Err(SelectionError::MissingTarget {
                package: package.clone(),
                target: selector.describe(),
            });
        };

        Ok(Self {
            plan: BuildPlan {
                units,
                packages,
                unsupported: Vec::new(),
                other_libraries: Vec::new(),
                refused,
                gated: Vec::new(),
                sources: Sources::new(&metadata, toolchain, run, deadline),
                workspace: metadata.workspace_root.into_std_path_buf(),
            },
            executable,
            target_directory: metadata.target_directory.into_std_path_buf(),
        })
    }
}

impl BuildPlan {
    /// Asks Cargo for the locked workspace and finds the selected target in it
    pub(super) fn resolve(
        selection: &Selection,
        toolchain: &Toolchain,
        run: &RunDirectory,
        deadline: Deadline,
        linked: Linked,
    ) -> Result<Self, SelectionError> {
        let (manifest, features) = (&selection.manifest_path, &selection.features);
        let metadata = locked_metadata(manifest, features, toolchain, run, deadline)?;
        let members = metadata.workspace_packages();
        let names = match &selection.packages {
            Packages::Workspace => members
                .iter()
                .map(|p| PackageName::try_from(p.name.to_string()))
                .collect::<Result<_, _>>()?,
            Packages::Named(names) => names.clone(),
        };
        let mut missing = selection.targets.clone();
        let mut units = Vec::new();
        let mut unsupported = Vec::new();
        let mut other_libraries = Vec::new();
        let mut refused = Vec::new();
        let mut gated = Vec::new();
        let mut packages = Vec::new();
        for name in &names {
            let mut matching = members
                .iter()
                .copied()
                .filter(|p| p.name.as_str() == name.as_str());
            let package = matching
                .next()
                .ok_or_else(|| SelectionError::MissingPackage(name.clone()))?;
            if matching.next().is_some() {
                return Err(SelectionError::AmbiguousPackage(name.clone()));
            }
            packages.push(package.id.clone());
            let must_finish = requested(package, name)?;
            let mut seen = BTreeSet::new();
            for target in &package.targets {
                let selector = if TargetSelector::Lib.selects(target) {
                    TargetSelector::Lib
                } else if target.kind.contains(&CargoKind::Bin) {
                    TargetSelector::Bin(TargetName::try_from(target.name.clone())?)
                } else {
                    continue;
                };
                if !selection.targets.is_empty() && !selection.targets.contains(&selector) {
                    if selector == TargetSelector::Lib {
                        other_libraries.push((package.id.clone(), target.clone()));
                    }
                    continue;
                }
                if !seen.insert(selector.clone()) {
                    return Err(SelectionError::AmbiguousTarget {
                        package: name.clone(),
                        target: selector.describe(),
                    });
                }
                missing.remove(&selector);
                let is_gated = selection.targets.is_empty()
                    && matches!(selector, TargetSelector::Bin(_))
                    && !target.required_features.is_empty();
                let requirement = if is_gated {
                    Requirement::IfBuilt
                } else {
                    Requirement::Required
                };
                let unit = match SelectedUnit::new(
                    &metadata,
                    package,
                    target,
                    selector.kind(),
                    requirement,
                    must_finish.clone(),
                    linked,
                ) {
                    Err(SelectionError::UnsupportedLibrary(name)) if selection.is_batch() => {
                        other_libraries.push((package.id.clone(), target.clone()));
                        let mut library = UnsupportedLibrary::resolve(
                            &metadata,
                            &package.id,
                            name,
                            TargetName::try_from(target.name.clone())?,
                        )?;
                        if !must_finish.is_empty() {
                            library.contracts = ContractAccess::Possible;
                        }
                        unsupported.push(library);
                        continue;
                    }
                    // without its features the binary is no part of the build
                    Err(error @ SelectionError::LibraryVersion { .. }) if is_gated => {
                        gated.push((
                            name.clone(),
                            Target {
                                kind: selector.kind(),
                                name: TargetName::try_from(target.name.clone())?,
                            },
                        ));
                        refused.push(RefusedTarget::new(package, target, error));
                        continue;
                    }
                    other => other?,
                };
                units.push(unit);
            }
        }
        if let Some(target) = missing.first() {
            if let Some(name) = names.first().filter(|_| names.len() == 1) {
                return Err(SelectionError::MissingTarget {
                    package: name.clone(),
                    target: target.describe(),
                });
            }
            return Err(SelectionError::MissingAcrossPackages(target.describe()));
        }
        // Cargo only runs for a target that can be judged, so without one nothing would find
        // out whether it builds a refused target
        if units.is_empty() && (unsupported.is_empty() || !refused.is_empty()) {
            let first = refused.drain(..).next();
            let reason = first.and_then(|target| Arc::into_inner(target.reason));
            return Err(reason.unwrap_or(SelectionError::NoTargets));
        }
        Ok(Self {
            packages,
            unsupported,
            other_libraries,
            refused,
            gated,
            sources: Sources::new(&metadata, toolchain, run, deadline),
            workspace: metadata.workspace_root.into_std_path_buf(),
            units,
        })
    }
}

impl RefusedTarget {
    fn new(
        package: &cargo_metadata::Package,
        cargo_target: &cargo_metadata::Target,
        error: SelectionError,
    ) -> Self {
        Self {
            package_id: package.id.clone(),
            cargo_target: cargo_target.clone(),
            reason: Arc::new(error),
        }
    }
}

/// Cargo can return different settings for the same target in metadata and build messages
pub(super) fn same_target(
    expected: &cargo_metadata::Target,
    target: &cargo_metadata::Target,
) -> bool {
    target.name == expected.name
        && target.kind == expected.kind
        && target.src_path == expected.src_path
}

impl SelectedUnit {
    pub(super) fn matches(&self, package: &PackageId, target: &cargo_metadata::Target) -> bool {
        self.package_id == *package && same_target(&self.cargo_target, target)
    }

    fn new(
        metadata: &Metadata,
        package: &cargo_metadata::Package,
        cargo_target: &cargo_metadata::Target,
        kind: TargetKind,
        requirement: Requirement,
        must_finish: BTreeSet<MustFinish>,
        linked: Linked,
    ) -> Result<Self, SelectionError> {
        let name = &PackageName::try_from(package.name.to_string())?;
        let is_rust_library = cargo_target
            .crate_types
            .iter()
            .any(|kind| matches!(kind, CrateType::Lib | CrateType::RLib));
        if kind == TargetKind::Lib && !is_rust_library {
            return Err(SelectionError::UnsupportedLibrary(name.clone()));
        }

        let node = metadata
            .resolve
            .iter()
            .flat_map(|resolve| &resolve.nodes)
            .find(|node| node.id == package.id)
            .ok_or_else(|| SelectionError::Unresolved(name.clone()))?;

        // the edge name can be an alias, and other packages can use a different release
        for library in metadata
            .packages
            .iter()
            .filter(|p| p.name.as_str() == "bloodlust")
        {
            let direct = node.deps.iter().any(|dep| {
                dep.pkg == library.id
                    && dep
                        .dep_kinds
                        .iter()
                        .any(|kind| kind.kind == DependencyKind::Normal)
            });
            if direct && library.version.to_string() != CHECKER_VERSION {
                return Err(SelectionError::LibraryVersion {
                    package: name.clone(),
                    library: library.version.clone(),
                });
            }
        }

        let can_receive_duty = links_user_of_runtime(metadata, package, node, kind, linked)
            .ok_or_else(|| SelectionError::Unresolved(name.clone()))?;

        Ok(Self {
            package_id: package.id.clone(),
            requirement,
            must_finish,
            can_receive_duty,
            directory: package
                .manifest_path
                .parent()
                .map(|directory| directory.as_std_path().to_owned())
                .unwrap_or_default(),
            package: name.clone(),
            target: Target {
                kind,
                name: TargetName::try_from(cargo_target.name.clone())?,
            },
            cargo_target: cargo_target.clone(),
            resolved_features: parse_features(node.features.iter().map(ToString::to_string))?,
        })
    }
}

/// Returns whether Cargo links a crate into the target that uses the runtime itself, so that it can
/// create a `Duty`
///
/// These crates are the linked dependencies and, for a binary, the library of its own package
fn links_user_of_runtime(
    metadata: &Metadata,
    package: &cargo_metadata::Package,
    node: &cargo_metadata::Node,
    kind: TargetKind,
    linked: Linked,
) -> Option<bool> {
    let graph = metadata.resolve.as_ref()?;
    let links_own_library = kind == TargetKind::Bin
        && package
            .targets
            .iter()
            .any(|target| TargetSelector::Lib.selects(target));
    // the library has the same dependencies as the binary, including the runtime itself
    let mut has_user = links_own_library
        && matches!(
            ContractAccess::resolve(metadata, graph, node)?,
            ContractAccess::Possible
        );
    for dep in &node.deps {
        let package = metadata.packages.iter().find(|p| p.id == dep.pkg)?;
        let is_linked = dep.dep_kinds.iter().any(|kind| linked.contains(kind.kind));
        // the runtime creates none on its own
        if !is_linked || matches!(package.name.as_str(), "bloodlust" | "bloodlust-macros") {
            continue;
        }
        let dependency = graph.nodes.iter().find(|n| n.id == dep.pkg)?;
        has_user |= matches!(
            ContractAccess::resolve(metadata, graph, dependency)?,
            ContractAccess::Possible
        );
    }

    Some(has_user)
}

/// Reads a feature list written by Cargo
pub(super) fn parse_features(
    names: impl IntoIterator<Item = String>,
) -> Result<FeatureSet, FeatureListError> {
    let names = names
        .into_iter()
        .map(FeatureName::try_from)
        .collect::<Result<Vec<_>, _>>()?;

    Ok(FeatureSet::try_from(names)?)
}

impl TargetSelector {
    const fn kind(&self) -> TargetKind {
        match self {
            Self::Lib => TargetKind::Lib,
            Self::Bin(_) => TargetKind::Bin,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Lib => "library".to_owned(),
            Self::Bin(name) => format!("binary `{name}`"),
        }
    }

    /// Returns whether Cargo would build `target` for this selection
    pub(super) fn selects(&self, target: &cargo_metadata::Target) -> bool {
        match self {
            Self::Lib => target.kind.iter().any(|kind| {
                matches!(
                    kind,
                    CargoKind::Lib
                        | CargoKind::RLib
                        | CargoKind::DyLib
                        | CargoKind::CDyLib
                        | CargoKind::StaticLib
                        | CargoKind::ProcMacro
                )
            }),
            Self::Bin(name) => {
                target.kind.contains(&CargoKind::Bin) && target.name == name.as_str()
            }
        }
    }

    /// Adds the target option of Cargo
    pub(super) fn apply(&self, command: &mut Command) {
        match self {
            Self::Lib => command.arg("--lib"),
            Self::Bin(name) => command.args(["--bin", name.as_str()]),
        };
    }
}

impl FeatureSelection {
    /// Adds the feature options of Cargo
    pub(super) fn apply(&self, command: &mut Command) {
        match self {
            Self::All => {
                command.arg("--all-features");
            }
            Self::Listed { default, features } => {
                if !default {
                    command.arg("--no-default-features");
                }
                let names = features.iter().map(FeatureName::as_str).collect::<Vec<_>>();
                if !names.is_empty() {
                    command.arg("--features").arg(names.join(","));
                }
            }
        }
    }
}
