//! Resolution of the selected package and target through Cargo metadata

use std::{collections::HashSet, fs, io, process::Command};

use cargo_metadata::{
    CrateType, DependencyKind, Metadata, MetadataCommand, PackageId, TargetKind as CargoKind,
    semver::Version,
};
use thiserror::Error;

use super::{
    arguments::{FeatureSelection, Selection, TargetSelector},
    process::{self, Deadline, ProcessError},
    run_directory::RunDirectory,
    toolchain::Toolchain,
};
use crate::policy::{
    DuplicateFeature, FeatureName, FeatureSet, InvalidValue, PackageName, Target, TargetKind,
    TargetName,
};

const CHECKER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Selection that Cargo cannot resolve to one supported target
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SelectionError {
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
         or install the matching checker with `cargo +{channel} install bloodlust-checker --version {library} --all-features --locked`"
    )]
    LibraryVersion {
        /// Selected package
        package: PackageName,
        /// Version of the direct dependency
        library: Version,
        /// Pinned compiler channel for the installation command
        channel: String,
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
        "the library of `{0}` is not a Rust library, only crate types `lib` and `rlib` can be checked"
    )]
    UnsupportedLibrary(PackageName),
    /// Cargo returned a name outside the supported form
    #[error("cargo metadata returned an unsupported name")]
    Name(#[from] InvalidValue),
    /// Cargo returned an invalid feature list
    #[error(transparent)]
    Features(#[from] FeatureListError),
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
    /// Upper bound of the features, because Cargo resolves the whole workspace at once here
    pub(super) resolved_features: FeatureSet,
    /// Cargo can replay scripts from immutable registry releases under its build contract
    pub(super) registry: HashSet<PackageId>,
    pub(super) workspace: std::path::PathBuf,
}

impl SelectedUnit {
    /// Asks Cargo for the locked workspace and finds the selected target in it
    pub(super) fn resolve(
        selection: &Selection,
        toolchain: &Toolchain,
        run: &RunDirectory,
        deadline: Deadline,
    ) -> Result<Self, SelectionError> {
        let mut command = toolchain.cargo();
        command
            .args(["metadata", "--format-version", "1", "--locked"])
            .args(["--filter-platform", toolchain.pin.host.as_str()])
            .arg("--manifest-path")
            .arg(&selection.manifest_path)
            // no code is compiled here, and a configured wrapper must not run
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "");
        selection.features.apply(&mut command);

        let output = run.path("metadata.json");
        process::run("cargo metadata", &mut command, &output, deadline)
            .map_err(SelectionError::Metadata)?;
        let metadata = MetadataCommand::parse(fs::read_to_string(output)?)?;

        Self::find(selection, &metadata, &toolchain.pin.channel)
    }

    fn find(
        selection: &Selection,
        metadata: &Metadata,
        channel: &str,
    ) -> Result<Self, SelectionError> {
        let name = &selection.package;
        let packages = metadata
            .workspace_packages()
            .into_iter()
            .filter(|package| package.name.as_str() == name.as_str())
            .collect::<Vec<_>>();
        let package = match packages.as_slice() {
            [package] => *package,
            [] => return Err(SelectionError::MissingPackage(name.clone())),
            _ => return Err(SelectionError::AmbiguousPackage(name.clone())),
        };

        let targets = package
            .targets
            .iter()
            .filter(|target| selection.target.selects(target))
            .collect::<Vec<_>>();
        let cargo_target = match targets.as_slice() {
            [target] => *target,
            [] => {
                return Err(SelectionError::MissingTarget {
                    package: name.clone(),
                    target: selection.target.describe(),
                });
            }
            _ => {
                return Err(SelectionError::AmbiguousTarget {
                    package: name.clone(),
                    target: selection.target.describe(),
                });
            }
        };
        let kind = selection.target.kind();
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
                    channel: channel.to_owned(),
                });
            }
        }

        Ok(Self {
            package_id: package.id.clone(),
            package: name.clone(),
            target: Target {
                kind,
                name: TargetName::try_from(cargo_target.name.clone())?,
            },
            cargo_target: cargo_target.clone(),
            resolved_features: parse_features(node.features.iter().map(ToString::to_string))?,
            workspace: metadata.workspace_root.clone().into_std_path_buf(),
            registry: metadata
                .packages
                .iter()
                .filter(|p| {
                    p.source
                        .as_ref()
                        .is_some_and(cargo_metadata::Source::is_crates_io)
                })
                .map(|p| p.id.clone())
                .collect(),
        })
    }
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
    fn selects(&self, target: &cargo_metadata::Target) -> bool {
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
