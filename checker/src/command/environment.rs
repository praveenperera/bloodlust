//! Variables that the command reads, and those that would change what it analyzes

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt, process::parent_id},
    path::{Path, PathBuf},
    process::Command,
};

use thiserror::Error;

use crate::{
    machine::MACHINE_REQUEST_ENV,
    report::{EMIT_MARKERS_ENV, REQUEST_ENV},
};

/// Only the command and driver can select a request or enable marker expansion
pub(super) const RESERVED: [&str; 4] = [
    REQUEST_ENV,
    MACHINE_REQUEST_ENV,
    EMIT_MARKERS_ENV,
    "BLOODLUST_MARKER_TOOL",
];

/// Pinned compiler to use instead of searching for one
pub(super) const PIN_RUSTC: &str = "BLOODLUST_PIN_RUSTC";

/// Cargo to use together with [`PIN_RUSTC`]
pub(super) const PIN_CARGO: &str = "BLOODLUST_PIN_CARGO";

/// Rustup home that holds the pinned toolchain
pub(super) const PIN_HOME: &str = "BLOODLUST_PIN_HOME";

/// Compiler driver to use instead of the one next to the command
pub(super) const DRIVER: &str = "BLOODLUST_DRIVER";

/// Wrappers that would run instead of the driver or around it
const WRAPPERS: [&str; 4] = [
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
];

/// Flags that could undo the MIR settings of the driver
const COMPILER_FLAGS: [&str; 3] = [
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
];

/// Environment variable that the command cannot work with
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum EnvironmentError {
    /// Another compiler wrapper is requested
    #[error(
        "wrapper conflict: `{0}` is set, but the compiler must run under bloodlust-driver. Unset it for this command"
    )]
    WrapperConflict(&'static str),
    /// Compiler flags are set
    #[error(
        "flag conflict: `{0}` is set and could undo the analysis settings. Unset it for this command"
    )]
    FlagConflict(String),
}

/// Reads a variable, treating an empty one as absent like Cargo does
pub(super) fn var(name: &str) -> Option<OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

/// Inputs to Cargo before it applies project configuration or runs any build script
pub(super) struct CargoEnvironment {
    values: BTreeMap<OsString, OsString>,
    parent_exe: Option<PathBuf>,
}

impl CargoEnvironment {
    pub(super) fn current() -> Self {
        Self {
            values: env::vars_os().collect(),
            parent_exe: None,
        }
    }

    // Cargo starts its workspace wrapper directly. A unit can replace even CARGO and PATH
    pub(super) fn parent() -> io::Result<Self> {
        let parent = PathBuf::from(format!("/proc/{}", parent_id()));
        let exe = parent.join("exe");
        if fs::read_link(&exe)?.file_name() != Some(OsStr::new("cargo")) {
            return Err(io::Error::other(
                "the workspace wrapper must be a direct child of Cargo",
            ));
        }
        let bytes = fs::read(parent.join("environ"))?;
        let values = parse(&bytes)?;
        Ok(Self {
            values,
            parent_exe: Some(exe),
        })
    }

    pub(super) fn verify_parent(&self, cargo: &Path) -> io::Result<()> {
        if let Some(exe) = &self.parent_exe {
            let parent = fs::metadata(exe)?;
            let expected = fs::metadata(cargo)?;
            if (parent.dev(), parent.ino()) != (expected.dev(), expected.ino()) {
                return Err(io::Error::other(
                    "the wrapper's parent is not the Cargo of the verified toolchain",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn get(&self, name: &str) -> Option<&OsStr> {
        self.values.get(OsStr::new(name)).map(OsString::as_os_str)
    }

    pub(super) fn var(&self, name: &str) -> Option<&OsStr> {
        self.get(name).filter(|value| !value.is_empty())
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = (&OsString, &OsString)> {
        self.values.iter()
    }

    pub(super) fn command(&self, path: &Path) -> Command {
        let mut command = Command::new(path);
        command.env_clear().envs(&self.values);
        command
    }

    // command() starts from env_clear(), so get_envs includes the full child environment
    pub(super) fn changes(&self, command: &Command) -> BTreeSet<OsString> {
        let child: BTreeMap<_, _> = command
            .get_envs()
            .filter_map(|(name, value)| Some((name, value?)))
            .collect();
        self.values
            .keys()
            .map(OsString::as_os_str)
            .chain(child.keys().copied())
            .filter(|name| {
                self.values.get(*name).map(OsString::as_os_str) != child.get(name).copied()
            })
            .map(OsStr::to_owned)
            .collect()
    }

    pub(super) fn search_path(&self, tool: impl AsRef<Path>) -> Option<PathBuf> {
        env::split_paths(self.var("PATH")?)
            .map(|directory| directory.join(&tool))
            .find(|candidate| candidate.is_file())
    }

    pub(super) fn reject_wrappers(&self) -> Result<(), EnvironmentError> {
        if let Some(name) = WRAPPERS.into_iter().find(|name| self.var(name).is_some()) {
            return Err(EnvironmentError::WrapperConflict(name));
        }
        Ok(())
    }
}

fn parse(bytes: &[u8]) -> io::Result<BTreeMap<OsString, OsString>> {
    let invalid = || io::Error::other("invalid or incomplete Cargo environment");
    let mut values = BTreeMap::new();
    for entry in bytes
        .strip_suffix(&[0])
        .ok_or_else(invalid)?
        .split(|&b| b == 0)
    {
        let at = entry.iter().position(|&b| b == b'=').ok_or_else(invalid)?;
        let name = OsStr::from_bytes(&entry[..at]);
        let value = OsStr::from_bytes(&entry[at + 1..]);
        if name.is_empty() || values.insert(name.to_owned(), value.to_owned()).is_some() {
            return Err(invalid());
        }
    }
    Ok(values)
}

pub(super) fn reject_flags() -> Result<(), EnvironmentError> {
    if let Some(name) = COMPILER_FLAGS.into_iter().find(|name| var(name).is_some()) {
        return Err(EnvironmentError::FlagConflict(name.to_owned()));
    }

    // Cargo also reads `CARGO_TARGET_<TRIPLE>_RUSTFLAGS`
    let target_flags = env::vars_os()
        .filter(|(_, value)| !value.is_empty())
        .filter_map(|(name, _)| name.into_string().ok())
        .find(|name| name.starts_with("CARGO_TARGET_") && name.ends_with("_RUSTFLAGS"));

    match target_flags {
        Some(name) => Err(EnvironmentError::FlagConflict(name)),
        None => Ok(()),
    }
}
