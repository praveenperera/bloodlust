//! Match the project compiler to a reviewed release and its driver

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{self, Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::{
    environment::{CargoEnvironment, DRIVER, PIN_CARGO, PIN_HOME, PIN_RUSTC},
    process::{self, Deadline, ProcessError},
    run_directory::RunDirectory,
    unit::RESERVED,
};
use crate::policy::{CompilerCommit, HostTriple};

const PIN: &str = include_str!("../../toolchain-pin.json");

const DRIVER_NAME: &str = "bloodlust-driver";
const ARCHIVE: Option<&str> = option_env!("BLOODLUST_DRIVERS");

/// Installation guide, by address because an installed command has no copy of it
const GUIDE: &str = "https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md";

/// Toolchain or driver that cannot run a check
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ToolchainError {
    /// Automatic mode must check the same build as its parent
    #[error("cannot verify parent Cargo: {0}. Run cargo bloodlust check directly")]
    Parent(io::Error),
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
    #[error("unsupported Rust {release} at `{}`: expected {field} {expected}, found {found}. Select an official reviewed release or install a matching Bloodlust archive, see {GUIDE}", rustc.display())]
    WrongCompiler {
        /// Reported release
        release: String,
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
        "missing {DRIVER_NAME} for Rust {0}. Install the matching Bloodlust archive, see {GUIDE}"
    )]
    MissingDriver(String),
    /// A driver or one of its compiler libraries could not start
    #[error(
        "cannot start the driver for Rust {0}. Reinstall rustc and the matching Bloodlust archive, see {GUIDE}"
    )]
    DriverProbe(String, #[source] Box<Self>),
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

/// The primary release is also used for development and for explicit isolated installs
#[derive(Deserialize)]
struct Releases {
    #[serde(flatten)]
    primary: Pin,
    additional: Vec<Pin>,
}

pub(super) fn primary_channel() -> Result<String, ToolchainError> {
    Ok(Releases::load()?.primary.channel)
}

impl Releases {
    fn load() -> Result<Self, ToolchainError> {
        serde_json::from_str(PIN).map_err(ToolchainError::InvalidPin)
    }

    fn select(self, rustc: &Path, version: &str) -> Result<Pin, ToolchainError> {
        let release = version_field(version, "release");
        let pin = self
            .additional
            .into_iter()
            .find(|pin| Some(pin.channel.as_str()) == release)
            .unwrap_or(self.primary);
        pin.verify(rustc, version)?;
        Ok(pin)
    }
}

impl Pin {
    /// Returns `rustc` of the pin below a rustup home, when it is installed there
    fn rustc_in(&self, home: &Path) -> Option<PathBuf> {
        let toolchain = format!("{}-{}", self.channel, self.host);
        let rustc = home.join("toolchains").join(toolchain).join("bin/rustc");

        rustc.is_file().then_some(rustc)
    }

    /// Fails unless `version`, the output of `rustc -Vv`, describes this pin
    fn verify(&self, rustc: &Path, version: &str) -> Result<(), ToolchainError> {
        let expected = [
            ("release", self.channel.as_str()),
            ("commit-hash", self.commit.as_str()),
            ("host", self.host.as_str()),
        ];
        for (field, expected) in expected {
            let found = version_field(version, field);
            if found != Some(expected) {
                return Err(ToolchainError::WrongCompiler {
                    release: version_field(version, "release")
                        .unwrap_or("unknown")
                        .to_owned(),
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
pub(super) struct Toolchain {
    pub(super) environment: CargoEnvironment,
    pub(super) pin: Pin,
    pub(super) rustc: PathBuf,
    pub(super) cargo: PathBuf,
    pub(super) sysroot: PathBuf,
    pub(super) driver: PathBuf,
}

impl Toolchain {
    /// Finds the pinned compiler, proves its identity, then finds Cargo and the driver
    pub(super) fn discover(
        run: &RunDirectory,
        deadline: Deadline,
        compiler: Option<&Path>,
        environment: CargoEnvironment,
    ) -> Result<Self, ToolchainError> {
        let releases = Releases::load()?;
        let source = match compiler {
            None => CompilerSource::find(&releases, &environment)?,
            Some(path) if path.is_file() => CompilerSource::SearchPath(path.to_owned()),
            Some(path) => CompilerSource::SearchPath(
                environment
                    .search_path(path)
                    .ok_or_else(|| ToolchainError::MissingTool(path.to_owned()))?,
            ),
        };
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

        let version = ask("rustc", environment.command(&candidate).arg("-Vv"))?;
        let pin = releases.select(&candidate, &version)?;
        let sysroot = ask(
            "rustc",
            environment.command(&candidate).args(["--print", "sysroot"]),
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

        environment
            .verify_parent(&cargo)
            .map_err(ToolchainError::Parent)?;
        let toolchain = Self {
            driver: find_driver(&pin, &environment)?,
            environment,
            pin,
            rustc,
            cargo,
            sysroot,
        };

        toolchain.verify_driver()?;

        // a driver without its compiler libraries fails here with a clear cause
        let mut command = toolchain.environment.command(&toolchain.driver);
        toolchain.apply(&mut command);
        let mut probe = super::launcher::driver(
            command,
            &toolchain.sysroot,
            toolchain.environment.get("LD_LIBRARY_PATH"),
        );
        probe.arg(&toolchain.rustc).arg("-vV");
        let version = ask(DRIVER_NAME, &mut probe).map_err(|error| {
            ToolchainError::DriverProbe(toolchain.pin.channel.clone(), Box::new(error))
        })?;
        if toolchain.pin.verify(&toolchain.driver, &version).is_err() {
            return Err(ToolchainError::BrokenDriver(toolchain.driver));
        }

        Ok(toolchain)
    }

    fn verify_driver(&self) -> Result<(), ToolchainError> {
        // source installs build both binaries together and have no distribution digest
        if let Some(manifest) = ARCHIVE {
            let drivers: BTreeMap<&str, &str> =
                serde_json::from_str(manifest).map_err(ToolchainError::InvalidPin)?;
            let bytes = fs::read(&self.driver).map_err(|source| ToolchainError::Resolve {
                tool: DRIVER_NAME,
                source,
            })?;
            let digest = format!("{:x}", Sha256::digest(bytes));
            if drivers.get(self.pin.commit.as_str()) != Some(&digest.as_str()) {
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
        let mut command = self.environment.command(&self.cargo);
        self.apply(&mut command);
        // Cargo only sets some variables on primary units and binaries. A dependency
        // must never inherit its caller's identity, even if both have the same name
        for (name, _) in self.environment.entries() {
            let Some(key) = name.to_str() else { continue };
            if matches!(
                key,
                "CARGO_PRIMARY_PACKAGE"
                    | "CARGO_CRATE_NAME"
                    | "CARGO_BIN_NAME"
                    | "OUT_DIR"
                    | "CARGO_TARGET_TMPDIR"
                    | "CARGO_SBOM_PATH"
            ) || ["CARGO_PKG_", "CARGO_MANIFEST_", "CARGO_BIN_EXE_"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
            {
                command.env_remove(name);
            }
        }
        // a nested Cargo must not wait for the jobserver permit held by its caller
        command
            .env_remove("CARGO_MAKEFLAGS")
            .env_remove("MAKEFLAGS");

        command
    }

    pub(super) fn diagnostic_driver(&self, report: &Path) -> Command {
        let mut command = super::launcher::unit_driver(&self.driver, &self.sysroot);
        // the diagnostic compilation belongs to the outer unit and must see its settings
        command
            .arg("--bloodlust-diagnostics")
            .arg(report)
            .arg(&self.rustc);
        command
    }

    fn apply(&self, command: &mut Command) {
        for name in RESERVED {
            command.env_remove(name);
        }
        command
            .env_remove("RUSTC_BOOTSTRAP")
            .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")
            .env("RUSTC", &self.rustc)
            .env("CARGO", &self.cargo)
            .env("SYSROOT", &self.sysroot)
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
    fn find(releases: &Releases, environment: &CargoEnvironment) -> Result<Self, ToolchainError> {
        let pin = &releases.primary;
        let not_installed = |searched: String| ToolchainError::NotInstalled {
            channel: pin.channel.clone(),
            searched,
        };

        let cargo = environment.var(PIN_CARGO).map(PathBuf::from);
        if let Some(rustc) = environment.var(PIN_RUSTC).map(PathBuf::from) {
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
        if let Some(home) = environment.var(PIN_HOME).map(PathBuf::from) {
            return pin
                .rustc_in(&home)
                .or_else(|| {
                    releases
                        .additional
                        .iter()
                        .find_map(|pin| pin.rustc_in(&home))
                })
                .map(Self::Home)
                .ok_or_else(|| not_installed(format!("`{}`", home.display())));
        }

        // consulting installed toolchains first would bypass rust-toolchain.toml
        environment
            .var("RUSTC")
            .map(PathBuf::from)
            .map_or_else(
                || environment.search_path("rustc"),
                |path| {
                    if path.is_file() {
                        Some(path)
                    } else {
                        environment.search_path(&path)
                    }
                },
            )
            .map(Self::SearchPath)
            .ok_or_else(|| not_installed(format!("`{PIN_HOME}`, RUSTC or PATH")))
    }

    fn rustc(&self) -> &Path {
        match self {
            Self::Explicit { rustc, .. } | Self::Home(rustc) | Self::SearchPath(rustc) => rustc,
        }
    }
}

fn find_driver(pin: &Pin, environment: &CargoEnvironment) -> Result<PathBuf, ToolchainError> {
    if let Some(driver) = environment.var(DRIVER).map(PathBuf::from) {
        return if driver.is_file() {
            absolute(DRIVER_NAME, &driver)
        } else {
            Err(ToolchainError::MissingTool(driver))
        };
    }

    let name = match ARCHIVE {
        Some(_) => format!("{DRIVER_NAME}-{}", pin.commit),
        None => DRIVER_NAME.to_owned(),
    };
    let sibling = env::current_exe()
        .map_err(|source| ToolchainError::Resolve {
            tool: "cargo-bloodlust",
            source,
        })?
        .with_file_name(&name);
    let driver = Some(sibling)
        .filter(|driver| driver.is_file())
        .or_else(|| environment.search_path(&name))
        .ok_or_else(|| ToolchainError::MissingDriver(pin.channel.clone()))?;

    absolute(DRIVER_NAME, &driver)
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

    use super::{Releases, ToolchainError};

    #[test]
    fn only_the_exact_compiler_matches_the_pin() {
        let pin = Releases::load().unwrap().primary;
        let version = |commit: &str, host: &str| {
            format!(
                "rustc 1.101.0\nbinary: rustc\nrelease: 1.101.0\ncommit-hash: {commit}\nhost: {host}\n"
            )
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
