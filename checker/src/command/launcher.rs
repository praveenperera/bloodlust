//! Cargo can replace the environment of a compiler, but it has already chosen the wrapper path

use std::{
    env,
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{ffi::OsStrExt, fs::symlink, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};

use super::{
    analysis::{AnalysisError, at},
    run_directory::RunDirectory,
    toolchain::Toolchain,
    unit::{DRIVER_LIB, RESERVED},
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

    // Cargo has already chosen the compiler, wrapper, output paths and compiler arguments
    // after env_clear(), a removed setting has no entry in get_envs()
    let settings = RESERVED
        .iter()
        .copied()
        .map(|name| {
            let value = command
                .get_envs()
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| value.map(OsString::from));
            (name.to_owned(), value)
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
        Ok(launch) => unit_driver(&launch.driver, &launch.sysroot)
            .args(args)
            .exec(),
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

pub(super) fn unit_driver(path: &Path, sysroot: &Path) -> Command {
    driver(
        Command::new(path),
        sysroot,
        env::var_os("LD_LIBRARY_PATH").as_deref(),
    )
}

/// Empty path entries would let the loader search the current directory
pub(super) fn driver(mut command: Command, sysroot: &Path, inherited: Option<&OsStr>) -> Command {
    let mut libraries = sysroot.join("lib").into_os_string();
    let mut saved = OsString::new();
    if let Some(inherited) = inherited {
        // glibc accepts both delimiters, even in a non-UTF-8 path
        for entry in inherited
            .as_bytes()
            .split(|byte| matches!(byte, b':' | b';'))
            .filter(|dir| !dir.is_empty())
        {
            libraries.push(":");
            libraries.push(OsStr::from_bytes(entry));
        }
        saved.push("=");
        saved.push(inherited);
    }
    command
        .env(DRIVER_LIB, saved)
        .env("LD_LIBRARY_PATH", libraries);
    command
}
