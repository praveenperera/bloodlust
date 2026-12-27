//! Cargo's `RUSTC_WRAPPER` convention, parsed once into what to do with a unit

use std::{env, ffi::OsString, fs, io, path::Path, process::Command};

pub(super) use bloodlust_checker::command::unit::UnitOptions;
use bloodlust_checker::{
    policy::{CompilerCommit, InvalidValue},
    report::{DriverRequest, EMIT_MARKERS_ENV, REQUEST_ENV},
};
use thiserror::Error;

use super::{DriverError, runtime::Candidate, utf8_env};

/// Invocation that does not follow the wrapper convention or the handshake
#[derive(Debug, Error)]
pub enum WrapperError {
    #[error("expected the path of rustc as the first argument, as Cargo passes it")]
    MissingCompiler,
    #[error("`{0}` is not valid UTF-8")]
    NotUnicode(String),
    #[error("cannot read compiler arguments")]
    Arguments(#[from] io::Error),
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
    /// Dependency that needs MIR but no markers
    Dependency,
    /// Library that may provide the reviewed instrumentation
    Runtime(Candidate),
    /// Unit whose contracts become roots
    Selected(Box<DriverRequest>),
}

/// Facts that Cargo passes through the environment
#[derive(Debug, Clone, Default)]
pub struct CargoUnit {
    /// Value of `CARGO_PKG_NAME`
    pub package: Option<String>,
    /// Value of `CARGO_PKG_VERSION`
    pub version: Option<String>,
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
            version: utf8_env("CARGO_PKG_VERSION")?,
            is_primary: env::var_os("CARGO_PRIMARY_PACKAGE").is_some(),
        };
        let options = UnitOptions::parse(&args)?;
        // without --target Cargo still checks the target crates but links the host tools
        let unit = if options.target().is_some()
            || (options.is_check() && env::var_os("CARGO_CRATE_NAME").is_some())
        {
            Unit::classify(&options, &cargo, Some(read_request()?))?
        } else {
            Unit::Forward
        };
        if let Unit::Selected(request) = &unit {
            options.record(&request.report_path)?;
        }

        Ok((Self { rustc, args }, unit))
    }

    /// Builds the command that replaces this process
    ///
    /// Only the selected crate needs markers, so every forwarded compiler starts without them
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.rustc);
        command.args(&self.args).env_remove(EMIT_MARKERS_ENV);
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
        if options.target().is_none() && !options.is_check() {
            return Ok(Self::Forward);
        }
        let request = request.ok_or(WrapperError::MissingRequest)?;
        if options
            .target()
            .is_some_and(|target| target != request.host.as_str())
        {
            return Ok(Self::Forward);
        }

        if cargo.is_primary
            && options.selects(cargo.package.as_deref(), &request.package, &request.target)
        {
            return Ok(Self::Selected(Box::new(request)));
        }
        if cargo.package.as_deref() == Some("bloodlust")
            && cargo.version.as_deref() == Some(env!("CARGO_PKG_VERSION"))
            && options.is_runtime_library()
        {
            return Ok(Self::Runtime(Candidate::default()));
        }
        Ok(Self::Dependency)
    }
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
