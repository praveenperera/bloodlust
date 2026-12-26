//! Discovery and verification of the pinned toolchain and the driver

use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{self, Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::{
    environment::{self, DRIVER, PIN_CARGO, PIN_HOME, PIN_RUSTC},
    process::{self, Deadline, ProcessError},
    run_directory::RunDirectory,
};
use crate::policy::{CompilerCommit, HostTriple};

const PIN: &str = include_str!("../../toolchain-pin.json");

const DRIVER_NAME: &str = "bloodlust-driver";

/// Installation guide, by address because an installed command has no copy of it
const GUIDE: &str = "https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md";

/// Toolchain or driver that cannot run a check
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ToolchainError {
    /// The pin compiled into this command is broken
    #[error("the built-in toolchain pin is invalid")]
    InvalidPin(#[source] serde_json::Error),
    /// The pinned toolchain is not installed where the command looks
    #[error(
        "the pinned toolchain {channel} was not found in {searched}. Nothing is installed automatically, see {GUIDE}"
    )]
    NotInstalled {
        /// Channel of the pin
        channel: String,
        /// Places that were searched
        searched: String,
    },
    /// A tool of the toolchain is missing
    #[error("`{}` does not exist", .0.display())]
    MissingTool(PathBuf),
    /// A Cargo was named without its compiler
    #[error("`{PIN_CARGO}` needs `{PIN_RUSTC}`")]
    CargoWithoutCompiler,
    /// The compiler is not the pinned one
    #[error("`{}` is not the pinned compiler: expected {field} {expected}, found {found}", rustc.display())]
    WrongCompiler {
        /// Compiler that was asked
        rustc: PathBuf,
        /// Property that differs
        field: &'static str,
        /// Value in the pin
        expected: String,
        /// Value that the compiler reported
        found: String,
    },
    /// The driver is not installed
    #[error(
        "`{DRIVER_NAME}` was not found next to cargo-bloodlust or on PATH. Build it with the pinned toolchain, see {GUIDE}"
    )]
    MissingDriver,
    /// A release command must only start the driver it was built to use
    #[error("wrong or damaged driver at `{}` for Rust {channel}. Reinstall the matching Bloodlust archive, see {GUIDE}", path.display())]
    DriverMismatch {
        /// Location of the rejected driver
        path: PathBuf,
        /// Required release
        channel: String,
    },
    /// The driver starts but does not pass compiler requests on
    #[error("`{}` did not forward a version request to the pinned compiler", .0.display())]
    BrokenDriver(PathBuf),
    /// The location of a tool cannot be used
    #[error("cannot resolve the path of {tool}")]
    Resolve {
        /// Tool that was resolved
        tool: &'static str,
        /// Cause
        source: io::Error,
    },
    /// A tool did not answer
    #[error(transparent)]
    Process(#[from] ProcessError),
}

/// Exact toolchain that the driver was written for
#[derive(Debug, Deserialize)]
pub(super) struct Pin {
    pub(super) channel: String,
    pub(super) commit: CompilerCommit,
    pub(super) host: HostTriple,
}

impl Pin {
    pub(super) fn load() -> Result<Self, ToolchainError> {
        serde_json::from_str(PIN).map_err(ToolchainError::InvalidPin)
    }

    /// Returns `rustc` of the pin below a rustup home, when it is installed there
    fn rustc_in(&self, home: &Path) -> Option<PathBuf> {
        let toolchain = format!("{}-{}", self.channel, self.host);
        let rustc = home.join("toolchains").join(toolchain).join("bin/rustc");

        rustc.is_file().then_some(rustc)
    }

    /// Fails unless `version`, the output of `rustc -Vv`, describes this pin
    fn verify(&self, rustc: &Path, version: &str) -> Result<(), ToolchainError> {
        let expected = [
            ("commit-hash", self.commit.as_str()),
            ("host", self.host.as_str()),
        ];
        for (field, expected) in expected {
            let found = version_field(version, field);
            if found != Some(expected) {
                return Err(ToolchainError::WrongCompiler {
                    rustc: rustc.to_owned(),
                    field,
                    expected: expected.to_owned(),
                    found: found.unwrap_or("nothing").to_owned(),
                });
            }
        }

        Ok(())
    }
}

/// Pinned toolchain and driver, verified for this run
#[derive(Debug)]
pub(super) struct Toolchain {
    pub(super) pin: Pin,
    rustc: PathBuf,
    cargo: PathBuf,
    sysroot: PathBuf,
    pub(super) driver: PathBuf,
}

impl Toolchain {
    /// Finds the pinned compiler, proves its identity, then finds Cargo and the driver
    pub(super) fn discover(run: &RunDirectory, deadline: Deadline) -> Result<Self, ToolchainError> {
        let pin = Pin::load()?;
        let source = CompilerSource::find(&pin)?;
        let candidate = absolute("rustc", source.rustc())?;

        let ask = |program, command: &mut Command| -> Result<String, ToolchainError> {
            // rustup would otherwise answer a request for a missing toolchain by installing it
            command.env("RUSTUP_AUTO_INSTALL", "0");
            let output = run.path("probe.txt");
            process::run(program, command, &output, deadline)?;

            fs::read_to_string(&output).map_err(|source| ToolchainError::Resolve {
                tool: program,
                source,
            })
        };

        let version = ask("rustc", Command::new(&candidate).arg("-Vv"))?;
        pin.verify(&candidate, &version)?;
        let sysroot = ask(
            "rustc",
            Command::new(&candidate).args(["--print", "sysroot"]),
        )?;
        let sysroot = PathBuf::from(sysroot.trim_end());

        let (rustc, cargo) = match source {
            CompilerSource::Explicit { cargo, .. } => (candidate, cargo),
            CompilerSource::Home(_) => (candidate, None),
            // the entry on PATH can be a rustup proxy, which picks a toolchain by directory
            CompilerSource::SearchPath(_) => (sysroot.join("bin/rustc"), None),
        };
        let cargo = absolute("cargo", &cargo.unwrap_or_else(|| sysroot.join("bin/cargo")))?;
        for tool in [&rustc, &cargo] {
            if !tool.is_file() {
                return Err(ToolchainError::MissingTool(tool.clone()));
            }
        }

        let toolchain = Self {
            driver: find_driver()?,
            pin,
            rustc,
            cargo,
            sysroot,
        };

        toolchain.verify_driver()?;

        // a driver without its compiler libraries fails here with a clear cause
        let mut probe = Command::new(&toolchain.driver);
        probe.arg(&toolchain.rustc).arg("-vV");
        toolchain.apply(&mut probe);
        let version = ask(DRIVER_NAME, &mut probe)?;
        if toolchain.pin.verify(&toolchain.driver, &version).is_err() {
            return Err(ToolchainError::BrokenDriver(toolchain.driver));
        }

        Ok(toolchain)
    }

    fn verify_driver(&self) -> Result<(), ToolchainError> {
        // source installs build both binaries together and have no distribution digest
        if let Some(expected) = option_env!("BLOODLUST_DRIVER_SHA256") {
            let bytes = fs::read(&self.driver).map_err(|source| ToolchainError::Resolve {
                tool: DRIVER_NAME,
                source,
            })?;
            if format!("{:x}", Sha256::digest(bytes)) != expected {
                return Err(ToolchainError::DriverMismatch {
                    path: self.driver.clone(),
                    channel: self.pin.channel.clone(),
                });
            }
        }
        Ok(())
    }

    /// Returns the pinned Cargo with the pinned compiler
    pub(super) fn cargo(&self) -> Command {
        let mut command = Command::new(&self.cargo);
        self.apply(&mut command);

        command
    }

    fn apply(&self, command: &mut Command) {
        let mut libraries = OsString::from(self.sysroot.join("lib"));
        if let Some(inherited) = environment::var("LD_LIBRARY_PATH") {
            libraries.push(":");
            libraries.push(inherited);
        }

        command
            .env("RUSTC", &self.rustc)
            .env("CARGO", &self.cargo)
            .env("SYSROOT", &self.sysroot)
            .env("LD_LIBRARY_PATH", libraries)
            .env("RUSTUP_AUTO_INSTALL", "0");
    }
}

/// Where the compiler came from, which decides how its Cargo is found
#[derive(Debug)]
enum CompilerSource {
    /// Named by the caller
    Explicit {
        rustc: PathBuf,
        cargo: Option<PathBuf>,
    },
    /// Installed in a rustup home
    Home(PathBuf),
    /// First `rustc` on `PATH`
    SearchPath(PathBuf),
}

impl CompilerSource {
    fn find(pin: &Pin) -> Result<Self, ToolchainError> {
        let not_installed = |searched: String| ToolchainError::NotInstalled {
            channel: pin.channel.clone(),
            searched,
        };

        let cargo = environment::var(PIN_CARGO).map(PathBuf::from);
        if let Some(rustc) = environment::var(PIN_RUSTC).map(PathBuf::from) {
            return if rustc.is_file() {
                Ok(Self::Explicit { rustc, cargo })
            } else {
                Err(ToolchainError::MissingTool(rustc))
            };
        }
        if cargo.is_some() {
            return Err(ToolchainError::CargoWithoutCompiler);
        }

        // a home chosen for the pin must contain it, so a typo cannot select another toolchain
        if let Some(home) = environment::var(PIN_HOME).map(PathBuf::from) {
            return pin
                .rustc_in(&home)
                .map(Self::Home)
                .ok_or_else(|| not_installed(format!("`{}`", home.display())));
        }

        let home = environment::var("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(environment::var("HOME")?).join(".rustup")));
        if let Some(rustc) = home.and_then(|home| pin.rustc_in(&home)) {
            return Ok(Self::Home(rustc));
        }

        search_path("rustc")
            .map(Self::SearchPath)
            .ok_or_else(|| not_installed(format!("`{PIN_HOME}`, the rustup home or PATH")))
    }

    fn rustc(&self) -> &Path {
        match self {
            Self::Explicit { rustc, .. } | Self::Home(rustc) | Self::SearchPath(rustc) => rustc,
        }
    }
}

fn find_driver() -> Result<PathBuf, ToolchainError> {
    if let Some(driver) = environment::var(DRIVER).map(PathBuf::from) {
        return if driver.is_file() {
            absolute(DRIVER_NAME, &driver)
        } else {
            Err(ToolchainError::MissingTool(driver))
        };
    }

    let sibling = env::current_exe()
        .map_err(|source| ToolchainError::Resolve {
            tool: "cargo-bloodlust",
            source,
        })?
        .with_file_name(DRIVER_NAME);
    let driver = Some(sibling)
        .filter(|driver| driver.is_file())
        .or_else(|| search_path(DRIVER_NAME))
        .ok_or(ToolchainError::MissingDriver)?;

    absolute(DRIVER_NAME, &driver)
}

fn search_path(tool: &str) -> Option<PathBuf> {
    env::split_paths(&environment::var("PATH")?)
        .map(|directory| directory.join(tool))
        .find(|candidate| candidate.is_file())
}

/// Cargo runs compilers from other directories, so no path may depend on the current one
fn absolute(tool: &'static str, path: &Path) -> Result<PathBuf, ToolchainError> {
    path::absolute(path).map_err(|source| ToolchainError::Resolve { tool, source })
}

fn version_field<'a>(version: &'a str, field: &str) -> Option<&'a str> {
    version
        .lines()
        .find_map(|line| line.strip_prefix(field)?.strip_prefix(": "))
        .map(str::trim)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Pin, ToolchainError};

    #[test]
    fn only_the_exact_compiler_matches_the_pin() {
        let pin = Pin::load().unwrap();
        let version = |commit: &str, host: &str| {
            format!("rustc 1.101.0\nbinary: rustc\ncommit-hash: {commit}\nhost: {host}\n")
        };
        let verify = |version: String| pin.verify(Path::new("rustc"), &version);
        let commit = "4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25";

        verify(version(commit, "x86_64-unknown-linux-gnu")).unwrap();
        assert!(matches!(
            verify(version(commit, "aarch64-unknown-linux-gnu")),
            Err(ToolchainError::WrongCompiler { field: "host", .. })
        ));
        assert!(matches!(
            verify(version("unknown", "x86_64-unknown-linux-gnu")),
            Err(ToolchainError::WrongCompiler { field: "commit-hash", found, .. }) if found == "unknown"
        ));
        assert!(matches!(
            verify("rustc 1.101.0\n".to_owned()),
            Err(ToolchainError::WrongCompiler { found, .. }) if found == "nothing"
        ));
    }
}
