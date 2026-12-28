//! Cargo's compiler arguments, shared by the analysis and project wrappers

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    policy::{PackageName, Target, TargetKind},
    report::DriverRequest,
};

// the command must clear and check every private name, including those it sets after Cargo
macro_rules! private_settings {
    ($($shared:path),+; $($(#[$doc:meta])* $name:ident = $value:literal;)+) => {
        $($(#[$doc])* pub const $name: &str = $value;)+
        pub(super) const RESERVED: &[&str] = &[$($shared,)+ $($name,)+];
    };
}

private_settings! {
    crate::report::REQUEST_ENV, crate::machine::MACHINE_REQUEST_ENV, crate::report::EMIT_MARKERS_ENV;
    /// Attribute namespace for marker expansion
    MARKER_TOOL = "BLOODLUST_MARKER_TOOL";
    /// Crate library path saved across exec, empty for absent or prefixed with `=` for present
    DRIVER_LIB = "BLOODLUST_DRIVER_LIB";
}

/// How Cargo separates the selected targets from dependencies of host tools
#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Requests {
    /// A project check without an explicit target triple
    Implicit {
        /// Only automatic checks mirror an implicit host target
        implicit: Box<DriverRequest>,
    },
    /// A single target with an explicit triple
    One(Box<DriverRequest>),
    /// Several targets sharing an explicit triple
    Many(Vec<DriverRequest>),
}

impl Requests {
    /// All reports required from this build
    pub fn into_requests(self) -> Vec<DriverRequest> {
        match self {
            Self::Implicit { implicit } | Self::One(implicit) => vec![*implicit],
            Self::Many(requests) => requests,
        }
    }
}

/// A crate's environment can contain secrets and non-UTF-8 bytes
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompilerInputs {
    pub(super) arguments: Vec<String>,
    pub(super) environment: Vec<(OsString, [u8; 32])>,
}

/// Options that identify a Cargo compilation
#[derive(Debug, Default)]
pub struct UnitOptions {
    probe: bool,
    test: bool,
    target: Option<String>,
    name: Option<String>,
    types: Vec<String>,
    emit: Vec<String>,
    pub(super) source: Option<PathBuf>,
    pub(super) output: Option<PathBuf>,
    pub(super) externs: Vec<String>,
    pub(super) arguments: Vec<String>,
}

impl UnitOptions {
    /// Reads joined and separate options after expanding Cargo's response files
    pub fn parse(args: &[OsString]) -> io::Result<Self> {
        let mut expanded = Vec::with_capacity(args.len());
        for arg in args {
            let arg = arg
                .to_str()
                .ok_or_else(|| io::Error::other("invalid UTF-8 in compiler arguments"))?;
            if let Some(path) = arg.strip_prefix('@') {
                let contents = fs::read_to_string(path).map_err(|error| {
                    io::Error::other(format!("cannot read argument file {path}: {error}"))
                })?;
                expanded.extend(contents.lines().map(str::to_owned));
            } else {
                expanded.push(arg.to_owned());
            }
        }
        let mut options = Self::default();
        let mut args = expanded.iter();
        while let Some(arg) = args.next() {
            let rest = args.as_slice();
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value)),
                _ => (arg.as_str(), None),
            };
            let mut value = || {
                inline
                    .or_else(|| args.next().map(String::as_str))
                    .ok_or_else(|| io::Error::other(format!("missing value for {name}")))
            };
            match name {
                "-vV" | "-Vv" | "-V" | "--version" | "-h" | "--help" | "--print" | "--explain" => {
                    options.probe = true
                }
                "--test" => options.test = true,
                "--target" => options.target = Some(value()?.to_owned()),
                "--crate-name" => options.name = Some(value()?.to_owned()),
                "--crate-type" => options.types.extend(value()?.split(',').map(str::to_owned)),
                "--emit" => options.emit.extend(value()?.split(',').map(str::to_owned)),
                "--edition" => {
                    value()?;
                }
                "--extern" => {
                    let external = value()?;
                    options.externs.push(external.to_owned());
                    let name = external.split_once('=').map_or(external, |(name, _)| name);
                    options.arguments.push(format!("--extern={name}"));
                    continue;
                }
                "--out-dir" => {
                    options.output = Some(value()?.into());
                    continue;
                }
                "--json" | "--color" | "--error-format" => {
                    value()?;
                    continue;
                }
                "-C" | "-L" => match (name, value()?.split_once('=')) {
                    ("-C", Some(("metadata" | "extra-filename" | "incremental", _)))
                    | ("-L", Some(("dependency", _))) => continue,
                    _ => {}
                },
                // Cargo puts the input immediately after the crate name and edition
                _ if !name.starts_with('-') && options.source.is_none() => {
                    options.source = Some(arg.into())
                }
                _ => {}
            }
            // keep every other argument in order, including flags unknown to this wrapper
            options.arguments.push(arg.clone());
            options
                .arguments
                .extend_from_slice(&rest[..rest.len() - args.len()]);
        }
        // Cargo 1.101 trim-paths remaps the build directory. Normalize only that output
        // path, keeping the position of the rule and all user remaps
        if let Some(root) = options.output.as_deref().and_then(|out| {
            out.ancestors()
                .nth(5 + usize::from(options.target.is_some()))
        }) {
            let remap = format!("--remap-path-prefix={}=/cargo/build-dir", root.display());
            for arg in &mut options.arguments {
                if *arg == remap {
                    *arg = "--remap-path-prefix=<build-dir>=/cargo/build-dir".into();
                }
            }
        }
        Ok(options)
    }

    /// Target triple of a compilation, absent for compiler queries and host builds
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref().filter(|_| !self.probe)
    }

    /// Whether Cargo requested metadata without linking
    pub fn is_check(&self) -> bool {
        !self.probe
            && self.emit.iter().any(|kind| kind == "metadata")
            && !self.emit.iter().any(|kind| kind == "link")
    }

    /// Saves the selected invocation after restoring Cargo's library path
    pub fn record(&self, report: &Path) -> io::Result<()> {
        let inputs = CompilerInputs {
            arguments: self.arguments.clone(),
            environment: env::vars_os()
                .map(|(name, value)| (name, *blake3::hash(value.as_bytes()).as_bytes()))
                .collect(),
        };
        fs::File::create_new(report.with_extension("inputs.json"))?
            .write_all(&serde_json::to_vec(&inputs)?)
    }

    /// Cargo omits the crate type when it checks the target as a test harness
    pub(super) fn harness(&self) -> bool {
        self.test && self.types.is_empty() && self.is_check()
    }

    /// Crate name from the compiler arguments, independent of the package environment
    pub(super) fn has_crate_name(&self, target: &Target) -> bool {
        self.name.as_deref() == Some(&target.name.as_str().replace('-', "_"))
    }

    /// Whether this unit has the reviewed package and Rust crate name
    pub fn named(&self, package: Option<&str>, reviewed: &PackageName, target: &Target) -> bool {
        package == Some(reviewed.as_str()) && self.has_crate_name(target)
    }

    /// Whether any requested output matches the reviewed Cargo target
    pub fn selects(&self, package: Option<&str>, reviewed: &PackageName, target: &Target) -> bool {
        self.named(package, reviewed, target)
            && (self.harness()
                || (!self.test
                    && self.types.iter().any(|kind| {
                        matches!(
                            (target.kind, kind.as_str()),
                            (TargetKind::Lib, "lib" | "rlib") | (TargetKind::Bin, "bin")
                        )
                    })))
    }

    /// Whether this unit has the shape of the runtime library
    pub fn is_runtime_library(&self) -> bool {
        self.name.as_deref() == Some("bloodlust")
            && !self.test
            && matches!(self.types.as_slice(), [kind] if matches!(kind.as_str(), "lib" | "rlib"))
    }
}
