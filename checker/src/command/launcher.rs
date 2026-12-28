//! Cargo can replace the environment of a compiler, but it has already chosen the wrapper path

use std::{
    env,
    ffi::OsString,
    fs, io,
    os::unix::{fs::symlink, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};

use super::{
    analysis::{AnalysisError, at},
    environment,
    run_directory::RunDirectory,
    toolchain::Toolchain,
    unit::DRIVER_LIB,
};

const WRAPPER: &str = "bloodlust-launch";
const SETTINGS: &str = "launch.json";

/// The verified driver and the settings that Cargo must pass through unchanged
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    driver: PathBuf,
    sysroot: PathBuf,
    settings: Vec<(String, Option<OsString>)>,
}

pub(super) fn install(
    command: &mut Command,
    toolchain: &Toolchain,
    run: &RunDirectory,
) -> Result<(), AnalysisError> {
    let wrapper = run.path(WRAPPER);
    let command_path = env::current_exe().map_err(at(&wrapper))?;
    symlink(command_path, &wrapper).map_err(at(&wrapper))?;
    command
        .env("RUSTC_WRAPPER", &wrapper)
        .env("CARGO_BUILD_RUSTC_WRAPPER", &wrapper)
        .env("RUSTC_WORKSPACE_WRAPPER", "");

    // Cargo has already chosen its executable and incremental mode before it starts a compiler
    let settings = command
        .get_envs()
        .filter_map(|(name, value)| {
            let name = name.to_str()?;
            (!matches!(name, "CARGO" | "CARGO_INCREMENTAL")
                && (value.is_some() || environment::RESERVED.contains(&name)))
            .then(|| (name.to_owned(), value.map(OsString::from)))
        })
        .collect();
    let launch = Launch {
        driver: toolchain.driver.clone(),
        sysroot: toolchain.sysroot.clone(),
        settings,
    };
    let path = run.path(SETTINGS);
    fs::write(
        &path,
        serde_json::to_vec(&launch).map_err(AnalysisError::Request)?,
    )
    .map_err(at(&path))
}

pub(super) fn path() -> Option<PathBuf> {
    let path = PathBuf::from(env::args_os().next()?);
    (path.file_name()? == WRAPPER).then(|| path.with_file_name(SETTINGS))
}

pub(super) fn exec(path: &Path, args: impl IntoIterator<Item = OsString>) -> io::Error {
    match Launch::read(path) {
        Ok(launch) => driver(&launch.driver, &launch.sysroot).args(args).exec(),
        Err(error) => error,
    }
}

impl Launch {
    fn read(path: &Path) -> io::Result<Self> {
        let launch: Self = serde_json::from_slice(&fs::read(path)?)?;
        for (name, expected) in &launch.settings {
            if env::var_os(name) != *expected {
                return Err(io::Error::other(format!(
                    "compiler setting `{name}` changed. Remove the conflicting rustc-env directive or Cargo environment override"
                )));
            }
        }
        Ok(launch)
    }
}

/// Only the loader needs the extra directory. The driver removes it before rustc starts
pub(super) fn driver(path: &Path, sysroot: &Path) -> Command {
    let lib = sysroot.join("lib");
    let mut libraries = lib.as_os_str().to_owned();
    if let Some(inherited) = env::var_os("LD_LIBRARY_PATH") {
        libraries.push(":");
        libraries.push(inherited);
    }
    let mut command = Command::new(path);
    command
        .env(DRIVER_LIB, lib)
        .env("LD_LIBRARY_PATH", libraries);
    command
}
