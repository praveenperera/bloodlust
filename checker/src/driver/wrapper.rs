//! Cargo's `RUSTC_WRAPPER` convention, parsed once into what to do with a unit

use std::{
    env,
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) use bloodlust_checker::command::unit::UnitOptions;
use bloodlust_checker::{
    command::unit::{DRIVER_LIB, Requests},
    policy::{CompilerCommit, InvalidValue},
    report::{DriverRequest, DriverTask, EMIT_MARKERS_ENV, REQUEST_ENV},
};
use thiserror::Error;

use super::{DriverError, runtime::Candidate, utf8_env};

/// Invocation that does not follow the wrapper convention or the handshake
#[derive(Debug, Error)]
pub enum WrapperError {
    #[error("the launcher supplied an invalid saved library path")]
    LibraryPath,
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

/// Give rustc exactly the value supplied by Cargo, including empty or absent values
///
/// # Safety
///
/// Call before any other thread can read the environment
pub(super) unsafe fn restore_library_path() -> Result<(), WrapperError> {
    let Some(saved) = env::var_os(DRIVER_LIB) else {
        // a direct invocation supplies its own loader path
        return Ok(());
    };
    // SAFETY: the caller owns the environment until the compiler starts
    unsafe {
        match saved.as_bytes() {
            [] => env::remove_var("LD_LIBRARY_PATH"),
            [b'=', rest @ ..] => env::set_var("LD_LIBRARY_PATH", OsStr::from_bytes(rest)),
            _ => return Err(WrapperError::LibraryPath),
        }
        env::remove_var(DRIVER_LIB);
    }
    Ok(())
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
    /// A target crate can both supply instrumentation and have its own contracts
    Target {
        request: Option<Box<DriverRequest>>,
        runtime: Option<Candidate>,
    },
}

/// Facts that Cargo passes through the environment
#[derive(Debug, Clone, Default)]
pub struct CargoUnit {
    /// Value of `CARGO_PKG_NAME`
    pub package: Option<String>,
    /// Value of `CARGO_PKG_VERSION`
    pub version: Option<String>,
    /// Value of `CARGO_MANIFEST_DIR`
    pub directory: Option<PathBuf>,
    /// Whether `CARGO_PRIMARY_PACKAGE` is set
    pub is_primary: bool,
    /// Exact Cargo binary name before rustc replaces hyphens with underscores
    pub bin_name: Option<String>,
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
            directory: env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from),
            is_primary: env::var_os("CARGO_PRIMARY_PACKAGE").is_some(),
            bin_name: utf8_env("CARGO_BIN_NAME")?,
        };
        let options = UnitOptions::parse(&args)?;
        // without --target Cargo still checks the target crates but links the host tools
        let unit = if options.target().is_some()
            || (options.is_check() && env::var_os("CARGO_CRATE_NAME").is_some())
        {
            Unit::classify(&options, &cargo, read_requests()?)?
        } else {
            Unit::Forward
        };
        if let Unit::Target {
            request: Some(request),
            ..
        } = &unit
        {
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
        requests: Requests,
    ) -> Result<Self, WrapperError> {
        // a proc macro can depend on another selected library. Cargo checks
        // the host copy without --target even when it only emits metadata
        if options.target().is_none()
            && (!options.is_check() || !matches!(requests, Requests::Implicit { .. }))
        {
            return Ok(Self::Forward);
        }
        let mut requests = requests.into_requests().into_iter().peekable();
        let request = requests.peek().ok_or(WrapperError::MissingRequest)?;
        if options
            .target()
            .is_some_and(|target| target != request.host.as_str())
        {
            return Ok(Self::Forward);
        }

        let request = requests
            .find(|request| {
                // Cargo marks only the package of the program, not the libraries that it needs
                let is_requested = match &request.task {
                    DriverTask::Check {
                        program_part: Some(part),
                        ..
                    } => cargo.directory.as_ref() == Some(&part.directory),
                    _ => cargo.is_primary,
                };
                is_requested
                    && cargo
                        .bin_name
                        .as_deref()
                        .is_none_or(|name| name == request.target.name.as_str())
                    && options.selects(cargo.package.as_deref(), &request.package, &request.target)
            })
            .map(Box::new);
        let runtime = (cargo.package.as_deref() == Some("bloodlust")
            && cargo.version.as_deref() == Some(env!("CARGO_PKG_VERSION"))
            && options.is_runtime_library())
        .then(Candidate::default);
        Ok(Self::Target { request, runtime })
    }
}

fn utf8(arg: &OsString) -> Result<String, WrapperError> {
    arg.to_str()
        .map(str::to_owned)
        .ok_or_else(|| WrapperError::NotUnicode(arg.to_string_lossy().into_owned()))
}

fn read_requests() -> Result<Requests, WrapperError> {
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
        // this private probe needs only rustc's own libraries. The crate's restored
        // path can contain an empty entry that would load from the working directory
        let output = Command::new(rustc)
            .arg("-vV")
            .env_remove("LD_LIBRARY_PATH")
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
