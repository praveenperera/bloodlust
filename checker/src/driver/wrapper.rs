//! Cargo's `RUSTC_WRAPPER` convention, parsed once into what to do with a unit

use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use bloodlust_checker::{
    policy::{CompilerCommit, InvalidValue, TargetKind},
    report::{DriverRequest, EMIT_MARKERS_ENV, REQUEST_ENV},
};
use thiserror::Error;

use super::{DriverError, utf8_env};

/// Name of the package whose instrumentation is reviewed instead of analyzed
pub const RUNTIME_PACKAGE: &str = "bloodlust";

/// Invocation that does not follow the wrapper convention or the handshake
#[derive(Debug, Error)]
pub enum WrapperError {
    #[error("expected the path of rustc as the first argument, as Cargo passes it")]
    MissingCompiler,
    #[error("`{0}` is not valid UTF-8")]
    NotUnicode(String),
    #[error("cannot read the argument file `{}`", path.display())]
    ArgumentFile { path: PathBuf, source: io::Error },
    #[error("a target unit was started without `{REQUEST_ENV}`")]
    MissingRequest,
    #[error("cannot read the request `{path}`")]
    ReadRequest { path: String, source: io::Error },
    #[error("the request is invalid")]
    ParseRequest(#[source] serde_json::Error),
    #[error("cannot ask the wrapped compiler for its version")]
    Version(#[source] io::Error),
    #[error("the wrapped compiler did not report its commit")]
    MissingCommit,
    #[error("the wrapped compiler reported an invalid commit")]
    InvalidCommit(#[from] InvalidValue),
}

/// One run of the wrapper
#[derive(Debug)]
pub struct Invocation {
    /// Compiler that Cargo would have started
    pub rustc: OsString,
    /// Arguments after the compiler, unchanged
    pub args: Vec<OsString>,
}

/// What to do with an invocation
#[derive(Debug)]
pub enum Unit {
    /// Probe or host unit, which the wrapped compiler gets unchanged and without markers
    Forward,
    /// Real target unit
    Target(Compile),
}

/// Compilation of a target unit
#[derive(Debug)]
pub struct Compile {
    /// Flags to add after the arguments, so they win over earlier ones
    pub flags: Vec<String>,
    /// The request, only when this is the unit it selects
    pub selected: Option<Box<DriverRequest>>,
}

/// Facts that Cargo passes through the environment
#[derive(Debug, Clone, Default)]
pub struct CargoUnit {
    /// Value of `CARGO_PKG_NAME`
    pub package: Option<String>,
    /// Whether `CARGO_PRIMARY_PACKAGE` is set
    pub is_primary: bool,
}

impl Invocation {
    /// Reads this process and decides what its arguments ask for
    pub fn from_process() -> Result<(Self, Unit), WrapperError> {
        let mut args = env::args_os().skip(1);
        let rustc = args.next().ok_or(WrapperError::MissingCompiler)?;
        let args = args.collect::<Vec<_>>();
        let cargo = CargoUnit {
            package: utf8_env("CARGO_PKG_NAME")?,
            is_primary: env::var_os("CARGO_PRIMARY_PACKAGE").is_some(),
        };
        let options = UnitOptions::parse(&args)?;
        let unit = match options.target {
            Some(_) if !options.is_probe => {
                Unit::classify(&options, &cargo, Some(read_request()?))?
            }
            _ => Unit::Forward,
        };

        Ok((Self { rustc, args }, unit))
    }

    /// Builds the command that replaces this process
    ///
    /// A marker only compiles where the flags register its tool, so both are always set together.
    /// A forwarded unit has neither, whatever the caller's environment asks for
    pub fn command(&self, compile: Option<&Compile>) -> Command {
        let mut command = Command::new(&self.rustc);
        command.args(&self.args);
        match compile {
            Some(compile) => command.args(&compile.flags).env(EMIT_MARKERS_ENV, "1"),
            None => command.env_remove(EMIT_MARKERS_ENV),
        };

        command
    }

    /// Returns the arguments with the program name that rustc expects first
    pub fn utf8_args(&self) -> Result<Vec<String>, WrapperError> {
        [&self.rustc]
            .into_iter()
            .chain(&self.args)
            .map(utf8)
            .collect()
    }
}

impl Unit {
    /// Decides what a parsed command line asks for
    pub fn classify(
        options: &UnitOptions,
        cargo: &CargoUnit,
        request: Option<DriverRequest>,
    ) -> Result<Self, WrapperError> {
        let Some(target) = options.target.as_deref().filter(|_| !options.is_probe) else {
            return Ok(Self::Forward);
        };
        let request = request.ok_or(WrapperError::MissingRequest)?;
        if target != request.host.as_str() {
            return Ok(Self::Forward);
        }

        let is_selected = options.selects(cargo, &request);
        Ok(Self::Target(Compile {
            flags: target_flags(cargo.package.as_deref()),
            selected: is_selected.then(|| Box::new(request)),
        }))
    }
}

/// Returns the flags of every target unit
///
/// The package stamp travels in the crate metadata. It lets the analysis identify the runtime by
/// the Cargo package that was compiled, which no crate or module name can imitate
pub fn target_flags(package: Option<&str>) -> Vec<String> {
    let mut flags = [
        "-Zalways-encode-mir",
        "-Zmir-opt-level=0",
        "-Zinline-mir=no",
        "-Zcrate-attr=feature(register_tool, custom_inner_attributes)",
        "-Zcrate-attr=register_tool(bloodlust_check)",
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(package) = package {
        flags.push(format!(
            "-Zcrate-attr=bloodlust_check::package({package:?})"
        ));
    }

    flags
}

/// The compiler options that separate probes, host units and target units
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitOptions {
    is_probe: bool,
    is_test: bool,
    target: Option<String>,
    crate_name: Option<String>,
    crate_types: Vec<String>,
}

impl UnitOptions {
    /// Reads the options from a rustc command line
    pub fn parse(args: &[OsString]) -> Result<Self, WrapperError> {
        let mut options = Self::default();
        let mut args = expand(args)?.into_iter();
        while let Some(arg) = args.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if name.starts_with("--") => {
                    (name.to_owned(), Some(value.to_owned()))
                }
                _ => (arg, None),
            };
            match name.as_str() {
                "-vV" | "-Vv" | "-V" | "--version" | "-h" | "--help" | "--print" | "--explain" => {
                    options.is_probe = true;
                }
                "--test" => options.is_test = true,
                "--target" => options.target = inline.or_else(|| args.next()),
                "--crate-name" => options.crate_name = inline.or_else(|| args.next()),
                "--crate-type" => {
                    let types = inline.or_else(|| args.next()).unwrap_or_default();
                    options
                        .crate_types
                        .extend(types.split(',').map(str::to_owned));
                }
                _ => {}
            }
        }

        Ok(options)
    }

    fn selects(&self, cargo: &CargoUnit, request: &DriverRequest) -> bool {
        let has_kind = self.crate_types.iter().any(|kind| {
            matches!(
                (request.target.kind, kind.as_str()),
                (TargetKind::Lib, "lib" | "rlib") | (TargetKind::Bin, "bin")
            )
        });
        let crate_name = request.target.name.as_str().replace('-', "_");

        cargo.is_primary
            && !self.is_test
            && cargo.package.as_deref() == Some(request.package.as_str())
            && self.crate_name.as_deref() == Some(&crate_name)
            && has_kind
    }
}

/// Expands argument files, which Cargo uses when a command line is too long
fn expand(args: &[OsString]) -> Result<Vec<String>, WrapperError> {
    let mut expanded = Vec::with_capacity(args.len());
    for arg in args {
        let arg = utf8(arg)?;
        match arg.strip_prefix('@') {
            Some(path) => {
                let text =
                    fs::read_to_string(path).map_err(|source| WrapperError::ArgumentFile {
                        path: PathBuf::from(path),
                        source,
                    })?;
                expanded.extend(text.lines().map(str::to_owned));
            }
            None => expanded.push(arg),
        }
    }

    Ok(expanded)
}

fn utf8(arg: &OsString) -> Result<String, WrapperError> {
    arg.to_str()
        .map(str::to_owned)
        .ok_or_else(|| WrapperError::NotUnicode(arg.to_string_lossy().into_owned()))
}

fn read_request() -> Result<DriverRequest, WrapperError> {
    let path = utf8_env(REQUEST_ENV)?.ok_or(WrapperError::MissingRequest)?;
    let text = fs::read(Path::new(&path)).map_err(|source| WrapperError::ReadRequest {
        path: path.clone(),
        source,
    })?;

    serde_json::from_slice(&text).map_err(WrapperError::ParseRequest)
}

/// Identity of the compiler that Cargo selected
#[derive(Debug)]
pub struct WrappedCompiler {
    /// Commit from `rustc -vV`
    pub commit: CompilerCommit,
}

impl WrappedCompiler {
    /// Asks the wrapped compiler, because a linked compiler only exposes a short hash
    pub fn query(rustc: &OsString) -> Result<Self, WrapperError> {
        let output = Command::new(rustc)
            .arg("-vV")
            .output()
            .map_err(WrapperError::Version)?;
        let text = String::from_utf8_lossy(&output.stdout);
        let commit = text
            .lines()
            .find_map(|line| line.strip_prefix("commit-hash: "))
            .ok_or(WrapperError::MissingCommit)?
            .parse()?;

        Ok(Self { commit })
    }

    /// Fails unless the compiler linked into this process has the same commit
    pub fn require_linked(&self, version: &'static str) -> Result<(), DriverError> {
        let is_same = version
            .split_once('(')
            .and_then(|(_, build)| build.split_whitespace().next())
            .is_some_and(|short| short.len() >= 7 && self.commit.as_str().starts_with(short));
        if is_same {
            Ok(())
        } else {
            Err(DriverError::OtherCompiler {
                linked: version,
                selected: self.commit.clone(),
            })
        }
    }
}
