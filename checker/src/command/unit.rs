//! Cargo's compiler arguments, shared by the analysis and project wrappers

use std::{ffi::OsString, fs, io, path::PathBuf};

use crate::policy::{PackageName, Target, TargetKind};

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
        let mut args = expanded.into_iter();
        while let Some(arg) = args.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
                _ => (arg.as_str(), None),
            };
            let value = || {
                inline
                    .or_else(|| args.next())
                    .ok_or_else(|| io::Error::other(format!("missing value for {name}")))
            };
            match name {
                "-vV" | "-Vv" | "-V" | "--version" | "-h" | "--help" | "--print" | "--explain" => {
                    options.probe = true
                }
                "--test" => options.test = true,
                "--target" => options.target = Some(value()?),
                "--crate-name" => options.name = Some(value()?),
                "--crate-type" => options.types.extend(value()?.split(',').map(str::to_owned)),
                "--emit" => options.emit.extend(value()?.split(',').map(str::to_owned)),
                "--extern" => options.externs.push(value()?),
                "--out-dir" => options.output = Some(value()?.into()),
                "--edition" => {
                    value()?;
                }
                // Cargo puts the input immediately after the crate name and edition
                _ if !name.starts_with('-') && options.source.is_none() => {
                    options.source = Some(arg.into())
                }
                _ => {}
            }
        }
        Ok(options)
    }

    /// Target triple of a compilation, absent for compiler queries and host builds
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref().filter(|_| !self.probe)
    }

    /// Whether Cargo requested metadata without linking
    pub(super) fn is_check(&self) -> bool {
        self.emit.iter().any(|kind| kind == "metadata")
            && !self.emit.iter().any(|kind| kind == "link")
    }

    /// Whether this non-test unit has the reviewed package and Rust crate name
    pub fn named(&self, package: Option<&str>, reviewed: &PackageName, target: &Target) -> bool {
        !self.test
            && package == Some(reviewed.as_str())
            && self.name.as_deref() == Some(&target.name.as_str().replace('-', "_"))
    }

    /// Whether any requested output matches the reviewed Cargo target
    pub fn selects(&self, package: Option<&str>, reviewed: &PackageName, target: &Target) -> bool {
        self.named(package, reviewed, target)
            && self.types.iter().any(|kind| {
                matches!(
                    (target.kind, kind.as_str()),
                    (TargetKind::Lib, "lib" | "rlib") | (TargetKind::Bin, "bin")
                )
            })
    }

    /// Whether this unit has the shape of the runtime library
    pub fn is_runtime_library(&self) -> bool {
        self.name.as_deref() == Some("bloodlust")
            && !self.test
            && matches!(self.types.as_slice(), [kind] if matches!(kind.as_str(), "lib" | "rlib"))
    }
}
