//! Parsing of the command line into a selection that can only name one build

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    num::NonZeroU64,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};

use thiserror::Error;

use crate::policy::{
    DuplicateFeature, FeatureName, FeatureSet, InvalidValue, PackageName, Profile, ProfileName,
    RootPath, TargetName,
};

/// Time a run can take without `--timeout`
pub(super) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Text printed by `cargo bloodlust --help`
pub(super) const HELP: &str = "\
Check bloodlust contracts across every function they can reach

Usage:
  cargo bloodlust enable [--expect <path>]
  cargo bloodlust disable
  cargo bloodlust check --manifest-path <path> (--workspace | -p <package>...) [--lib] [--bin <name>...]
      [--release] [--features <list>] [--no-default-features] [--all-features]
      --expect <path> [--json <path>] [--timeout <seconds>]
  cargo bloodlust facts [--manifest-path <path>] -p <package> (--lib | --bin <name>)
      [--release] [--features <list>] [--no-default-features] [--all-features]
      [--function <path>...] [--suggest] [--against <path> [--require <path>]] [--json <path>] [--timeout <seconds>]
  cargo bloodlust inventory --manifest-path <path> (--workspace | -p <package>...) [--lib] [--bin <name>...]
      [--release] [--features <list>] [--no-default-features] [--all-features]
      [--out <path>] [--timeout <seconds>]
  cargo bloodlust review --manifest-path <path> (--workspace | -p <package>...) [--lib] [--bin <name>...]
      [--release] [--features <list>] [--no-default-features] [--all-features]
      --expect <path> [--accept] [--timeout <seconds>]
  cargo bloodlust build --manifest-path <path> -p <package> --bin <name>
      [--release | --profile <name>] [--features <list>] [--no-default-features] [--all-features]
      --expect <path> --json <path> [--timeout <seconds>]
  cargo bloodlust verify --artifact <path> --report <path>
  cargo bloodlust --version

Commands:
  enable     Run the reviewed target check during cargo check (default expect.json)
  disable    Remove the automatic check from this project
  check      Compare the contracts with a reviewed expectation file and judge them
  facts      Show services, allocation and copy bounds for every function of one target
  inventory  Print an expectation file for the contracts in the source
  review     Show how the contracts differ from the expectation file, and update it with --accept
  build      Build one executable and judge stack limits and `no_panic` in exactly that file
  verify     Judge the same executable again and compare it with the report of `build`

Repeat -p, --lib and --bin to check several targets in one build.
With a single package, select at least one target.
For facts, repeat --function with a function path or module prefix for details.
Use --suggest for checked contracts on functions without an attribute.
Use --against to compare the whole target with saved facts from the same build.
Add --require to fail if any selected fact is lost.

Options:
  -h, --help     Print this text
  -V, --version  Print the version of the checker and its pinned toolchain

Exit status:
  0  Every expected contract passed or the requested report was produced
  1  A contract failed, a value can be lost or a selected fact was lost
  2  A check could not run, the build differs or the inputs are invalid
";

/// Parsed command line
#[derive(Debug)]
pub(super) enum Invocation {
    Enable(PathBuf),
    Disable,
    Compiler(PathBuf, Vec<OsString>),
    Help,
    Version,
    Check(CheckArguments),
    Facts(FactsArguments),
    Inventory(InventoryArguments),
    Review(ReviewArguments),
    Build(BuildArguments),
    Verify(VerifyArguments),
}

/// Arguments of `check`
#[derive(Debug)]
pub(super) struct CheckArguments {
    pub(super) selection: Selection,
    pub(super) expect: PathBuf,
    pub(super) json: Option<PathBuf>,
}

/// Arguments of `facts`
#[derive(Debug)]
pub(super) struct FactsArguments {
    pub(super) suggest: bool,
    pub(super) against: Option<Baseline>,
    pub(super) functions: BTreeSet<RootPath>,
    pub(super) selection: Selection,
    pub(super) json: Option<PathBuf>,
}

#[derive(Debug)]
pub(super) struct Baseline {
    pub(super) path: PathBuf,
    pub(super) require: Option<PathBuf>,
}

/// Arguments of `inventory`
#[derive(Debug)]
pub(super) struct InventoryArguments {
    pub(super) selection: Selection,
    pub(super) out: Option<PathBuf>,
}

/// Arguments of `review`
#[derive(Debug)]
pub(super) struct ReviewArguments {
    pub(super) selection: Selection,
    pub(super) expect: PathBuf,
    pub(super) accept: bool,
}

/// Arguments of `build`, which can only name one executable
#[derive(Debug)]
pub(super) struct BuildArguments {
    pub(super) manifest_path: PathBuf,
    pub(super) package: PackageName,
    pub(super) bin: TargetName,
    pub(super) profile: ProfileName,
    pub(super) features: FeatureSelection,
    pub(super) timeout: Duration,
    pub(super) expect: PathBuf,
    pub(super) json: PathBuf,
}

impl BuildArguments {
    /// Finds the option that names the file where the program has to go
    ///
    /// Only Cargo knows that place, so this check cannot be part of the parsing
    pub(super) fn replaced_by_program(&self, program: &Path) -> Option<&'static str> {
        if entry(&self.json) == entry(program) {
            return Some(Flag::Json.name());
        }
        let inputs = [
            (Flag::Expect, &self.expect),
            (Flag::ManifestPath, &self.manifest_path),
        ];

        inputs
            .into_iter()
            .find(|(_, input)| is_same_entry(program, input))
            .map(|(flag, _)| flag.name())
    }
}

/// Arguments of `verify`
#[derive(Debug)]
pub(super) struct VerifyArguments {
    pub(super) artifact: PathBuf,
    pub(super) report: PathBuf,
}

/// The one build that a run analyzes
#[derive(Debug)]
pub(super) struct Selection {
    pub(super) manifest_path: PathBuf,
    pub(super) packages: Packages,
    pub(super) targets: BTreeSet<TargetSelector>,
    pub(super) profile: Profile,
    pub(super) features: FeatureSelection,
    pub(super) timeout: Duration,
}

impl Selection {
    pub(super) fn is_batch(&self) -> bool {
        !matches!(&self.packages, Packages::Named(names) if names.len() == 1)
            || self.targets.len() != 1
    }
}

#[derive(Debug)]
pub(super) enum Packages {
    Workspace,
    Named(BTreeSet<PackageName>),
}

/// Target as selected by the user, where the name of a library is not known yet
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum TargetSelector {
    Lib,
    Bin(TargetName),
}

/// Features as selected by the user
#[derive(Debug)]
pub(super) enum FeatureSelection {
    All,
    Listed { default: bool, features: FeatureSet },
}

/// Command line that does not select exactly one build
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum UsageError {
    /// No subcommand was given
    #[error(
        "a subcommand is missing, expected `check`, `facts`, `inventory`, `review`, `build`, `verify`, `enable` or `disable`"
    )]
    MissingCommand,
    /// The subcommand does not exist
    #[error(
        "unknown subcommand `{0}`, expected `check`, `facts`, `inventory`, `review`, `build`, `verify`, `enable` or `disable`"
    )]
    UnknownCommand(String),
    /// The subcommand does not have this option
    #[error("unknown option `{option}` for `{command}`")]
    UnknownOption {
        /// Option as written
        option: String,
        /// Selected subcommand
        command: &'static str,
    },
    /// An argument belongs to no option
    #[error("unexpected argument `{0}`")]
    UnexpectedArgument(String),
    /// Another target triple was requested
    #[error("`--target` is not supported, only the host of the pinned toolchain can be checked")]
    CrossCompilation,
    /// An option appears twice
    #[error("`{0}` is given more than once")]
    Repeated(&'static str),
    /// A required option is missing
    #[error("`{0}` is required")]
    MissingOption(&'static str),
    /// An option has no value, or an empty one
    #[error("`{0}` needs a value")]
    MissingValue(&'static str),
    /// A switch was given a value
    #[error("`{0}` does not take a value")]
    UnexpectedValue(&'static str),
    /// Neither `--lib` nor `--bin` was given
    #[error("select one target with `--lib` or `--bin <name>`")]
    NoTarget,
    /// A facts report describes one target
    #[error("`facts` needs one package and one target, selected with `--lib` or `--bin <name>`")]
    NotOneTarget,
    /// `build` was given several packages or executables, or none
    #[error("`build` needs exactly one `{0}`, because its contracts are about one executable")]
    NotOneExecutable(&'static str),
    /// `--release` was combined with `--profile`
    #[error("`--release` and `--profile` cannot be combined")]
    AmbiguousProfile,
    /// Conflicting package selectors
    #[error("`--workspace` and `--package` cannot be combined")]
    AmbiguousPackages,
    /// `--all-features` was combined with another feature selection
    #[error("`--all-features` cannot be combined with `--features` or `--no-default-features`")]
    AmbiguousFeatures,
    /// A value has the wrong form
    #[error("the value of `{option}` is invalid")]
    InvalidValue {
        /// Option that holds the value
        option: &'static str,
        /// Expected form
        source: InvalidValue,
    },
    /// `--features` names a feature twice
    #[error("the value of `--features` is invalid")]
    RepeatedFeature(#[from] DuplicateFeature),
    /// The timeout is not a positive number of seconds
    #[error("`--timeout` needs a positive number of seconds, not `{0}`")]
    InvalidTimeout(String),
    /// Writing the result would replace an input
    #[error("`--json` would overwrite the file of `{0}`")]
    ResultReplacesInput(&'static str),
}

/// Usage error together with the result file that still has to record it
#[derive(Debug)]
pub(super) struct Rejected {
    pub(super) error: UsageError,
    pub(super) json: Option<PathBuf>,
}

impl From<UsageError> for Rejected {
    fn from(error: UsageError) -> Self {
        Self { error, json: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subcommand {
    Check,
    Facts,
    Inventory,
    Review,
    Build,
    Verify,
}

impl Subcommand {
    const fn name(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Facts => "facts",
            Self::Inventory => "inventory",
            Self::Review => "review",
            Self::Build => "build",
            Self::Verify => "verify",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Flag {
    Suggest,
    Against,
    Require,
    ManifestPath,
    Function,
    Package,
    Workspace,
    Lib,
    Bin,
    Release,
    Features,
    NoDefaultFeatures,
    AllFeatures,
    Timeout,
    Expect,
    Json,
    Out,
    Accept,
    Profile,
    Artifact,
    Report,
}

impl Flag {
    fn parse(name: &str, command: Subcommand) -> Option<Self> {
        use Subcommand::{Build, Check, Facts, Inventory, Review, Verify};

        let flag = match name {
            "--artifact" if command == Verify => Self::Artifact,
            "--report" if command == Verify => Self::Report,
            _ if command == Verify => return None,
            "--function" if command == Facts => Self::Function,
            "--suggest" if command == Facts => Self::Suggest,
            "--against" if command == Facts => Self::Against,
            "--require" if command == Facts => Self::Require,
            "--manifest-path" => Self::ManifestPath,
            "-p" | "--package" => Self::Package,
            "--workspace" if !matches!(command, Build | Facts) => Self::Workspace,
            "--lib" if command != Build => Self::Lib,
            "--bin" => Self::Bin,
            "--release" => Self::Release,
            "--features" => Self::Features,
            "--no-default-features" => Self::NoDefaultFeatures,
            "--all-features" => Self::AllFeatures,
            "--timeout" => Self::Timeout,
            "--expect" if !matches!(command, Facts | Inventory) => Self::Expect,
            "--json" if matches!(command, Check | Build | Facts) => Self::Json,
            "--out" if command == Inventory => Self::Out,
            "--accept" if command == Review => Self::Accept,
            "--profile" if command == Build => Self::Profile,
            _ => return None,
        };

        Some(flag)
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Function => "--function",
            Self::Suggest => "--suggest",
            Self::Against => "--against",
            Self::Require => "--require",
            Self::ManifestPath => "--manifest-path",
            Self::Package => "--package",
            Self::Workspace => "--workspace",
            Self::Lib => "--lib",
            Self::Bin => "--bin",
            Self::Release => "--release",
            Self::Features => "--features",
            Self::NoDefaultFeatures => "--no-default-features",
            Self::AllFeatures => "--all-features",
            Self::Timeout => "--timeout",
            Self::Expect => "--expect",
            Self::Json => "--json",
            Self::Out => "--out",
            Self::Accept => "--accept",
            Self::Profile => "--profile",
            Self::Artifact => "--artifact",
            Self::Report => "--report",
        }
    }

    const fn takes_value(self) -> bool {
        !matches!(
            self,
            Self::Workspace
                | Self::Suggest
                | Self::Lib
                | Self::Release
                | Self::NoDefaultFeatures
                | Self::AllFeatures
                | Self::Accept
        )
    }
}

/// Parses the arguments after the program name, with or without the leading `bloodlust` from Cargo
pub(super) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Invocation, Rejected> {
    let mut args = args.into_iter().peekable();
    args.next_if(|arg| arg == "bloodlust");

    let command = args.next().ok_or(UsageError::MissingCommand)?;
    if super::automatic::wrapper_path().is_some() {
        return Ok(Invocation::Compiler(command.into(), args.collect()));
    }
    if command == "enable" || command == "disable" {
        let tail = args.collect::<Vec<_>>();
        return match tail.as_slice() {
            [] if command == "disable" => Ok(Invocation::Disable),
            [] => Ok(Invocation::Enable("expect.json".into())),
            [flag, path] if command == "enable" && flag == "--expect" => {
                Ok(Invocation::Enable(path.into()))
            }
            [only] if only == "--help" || only == "-h" => Ok(Invocation::Help),
            _ => Err(UsageError::UnexpectedArgument(lossy(&tail[0])).into()),
        };
    }
    let command = match command.to_str() {
        Some("check") => Subcommand::Check,
        Some("facts") => Subcommand::Facts,
        Some("inventory") => Subcommand::Inventory,
        Some("review") => Subcommand::Review,
        Some("build") => Subcommand::Build,
        Some("verify") => Subcommand::Verify,
        Some("help" | "--help" | "-h") => return Ok(Invocation::Help),
        Some("--version" | "-V") => return Ok(Invocation::Version),
        _ => return Err(UsageError::UnknownCommand(lossy(&command)).into()),
    };
    let args = args.collect::<Vec<_>>();
    if let [only] = args.as_slice()
        && (only == "--help" || only == "-h")
    {
        return Ok(Invocation::Help);
    }

    let (mut options, error) = Options::scan(args, command);
    if command == Subcommand::Facts && !options.has(Flag::ManifestPath) {
        options
            .inputs
            .push((Flag::ManifestPath, "Cargo.toml".into()));
        options
            .values
            .insert(Flag::ManifestPath, "Cargo.toml".into());
    }
    // an error can come before `--json`, and the file must not keep an older result
    let json = options.values.get(&Flag::Json).map(PathBuf::from);
    if let Some(error) = error {
        let json = json.filter(|_| error != UsageError::Repeated(Flag::Json.name()));
        return Err(options.protect_inputs(json, error));
    }

    let parsed = match command {
        Subcommand::Check => options.check().map(Invocation::Check),
        Subcommand::Facts => options.facts().map(Invocation::Facts),
        Subcommand::Inventory => options.inventory().map(Invocation::Inventory),
        Subcommand::Review => options.review().map(Invocation::Review),
        Subcommand::Build => options.build().map(Invocation::Build),
        Subcommand::Verify => options.verify().map(Invocation::Verify),
    };

    parsed.map_err(|error| options.protect_inputs(json, error))
}

/// Repeated selectors form sets, all other options occur at most once
#[derive(Default)]
struct Options {
    inputs: Vec<(Flag, PathBuf)>,
    functions: BTreeSet<RootPath>,
    packages: BTreeSet<PackageName>,
    targets: BTreeSet<TargetSelector>,
    values: BTreeMap<Flag, OsString>,
}

impl Options {
    /// Reads every option and keeps the first error
    fn scan(args: Vec<OsString>, command: Subcommand) -> (Self, Option<UsageError>) {
        let mut options = Self::default();
        let mut first_error = None;
        let mut args = args.into_iter().peekable();
        while let Some(arg) = args.next() {
            let result = options.read(&arg, &mut args, command);
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }

        (options, first_error)
    }

    fn read(
        &mut self,
        arg: &OsStr,
        rest: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
        command: Subcommand,
    ) -> Result<(), UsageError> {
        if !arg.as_bytes().starts_with(b"-") {
            return Err(UsageError::UnexpectedArgument(lossy(arg)));
        }

        let (name, inline) = split_inline_value(arg);
        let Some(flag) = name.to_str().and_then(|name| Flag::parse(name, command)) else {
            return Err(if name == "--target" {
                UsageError::CrossCompilation
            } else {
                UsageError::UnknownOption {
                    option: lossy(name),
                    command: command.name(),
                }
            });
        };

        let value = match (flag.takes_value(), inline) {
            (false, None) => OsString::new(),
            (false, Some(_)) => return Err(UsageError::UnexpectedValue(flag.name())),
            (true, Some(value)) => value.to_owned(),
            // a following option is never a value, so a forgotten one cannot swallow it
            (true, None) => rest
                .next_if(|next| !next.as_bytes().starts_with(b"-"))
                .unwrap_or_default(),
        };
        if flag.takes_value() && value.is_empty() {
            return Err(UsageError::MissingValue(flag.name()));
        }
        match flag {
            Flag::Function => {
                self.functions.insert(parse_value(flag, &value)?);
                return Ok(());
            }
            Flag::Package => {
                self.packages.insert(parse_value(flag, &value)?);
                return Ok(());
            }
            Flag::Bin => {
                self.targets
                    .insert(TargetSelector::Bin(parse_value(flag, &value)?));
                return Ok(());
            }
            Flag::Lib => {
                self.targets.insert(TargetSelector::Lib);
                return Ok(());
            }
            _ => {}
        }
        if matches!(
            flag,
            Flag::Against | Flag::Require | Flag::Expect | Flag::ManifestPath
        ) {
            self.inputs.push((flag, PathBuf::from(&value)));
        }
        if self.values.insert(flag, value).is_some() {
            return Err(UsageError::Repeated(flag.name()));
        }

        Ok(())
    }

    /// Drops the result file when writing it would replace an input
    fn protect_inputs(&self, json: Option<PathBuf>, error: UsageError) -> Rejected {
        let json = json.filter(|json| self.replaced_input(json).is_none());

        Rejected { error, json }
    }

    fn replaced_input(&self, json: &Path) -> Option<Flag> {
        self.inputs.iter().find_map(|(flag, input)| {
            (is_same_entry(json, input)
                || matches!(flag, Flag::Against | Flag::Require) && same_file(json, input))
            .then_some(*flag)
        })
    }

    fn facts(&self) -> Result<FactsArguments, UsageError> {
        let selection = self.selection()?;
        if selection.is_batch() {
            return Err(UsageError::NotOneTarget);
        }
        let against = if self.has(Flag::Against) || self.has(Flag::Require) {
            Some(Baseline {
                path: self.required(Flag::Against)?.into(),
                require: self.values.get(&Flag::Require).map(PathBuf::from),
            })
        } else {
            None
        };
        Ok(FactsArguments {
            suggest: self.has(Flag::Suggest),
            against,
            selection,
            functions: self.functions.clone(),
            json: self.has(Flag::Json).then(|| self.json()).transpose()?,
        })
    }

    fn check(&self) -> Result<CheckArguments, UsageError> {
        Ok(CheckArguments {
            selection: self.selection()?,
            json: self.has(Flag::Json).then(|| self.json()).transpose()?,
            expect: self.required(Flag::Expect)?.into(),
        })
    }

    fn json(&self) -> Result<PathBuf, UsageError> {
        let json = PathBuf::from(self.required(Flag::Json)?);
        match self.replaced_input(&json) {
            Some(input) => Err(UsageError::ResultReplacesInput(input.name())),
            None => Ok(json),
        }
    }

    fn build(&self) -> Result<BuildArguments, UsageError> {
        let mut packages = self.packages.iter();
        let mut targets = self.targets.iter();
        let (Some(package), None) = (packages.next(), packages.next()) else {
            return Err(UsageError::NotOneExecutable(Flag::Package.name()));
        };
        let (Some(TargetSelector::Bin(bin)), None) = (targets.next(), targets.next()) else {
            return Err(UsageError::NotOneExecutable(Flag::Bin.name()));
        };
        let profile = match (self.values.get(&Flag::Profile), self.has(Flag::Release)) {
            (Some(_), true) => return Err(UsageError::AmbiguousProfile),
            (Some(name), false) => parse_value(Flag::Profile, name)?,
            (None, true) => ProfileName::from(Profile::Release),
            (None, false) => ProfileName::from(Profile::Dev),
        };

        Ok(BuildArguments {
            manifest_path: self.required(Flag::ManifestPath)?.into(),
            package: package.clone(),
            bin: bin.clone(),
            profile,
            features: self.features()?,
            timeout: self.timeout()?,
            json: self.json()?,
            expect: self.required(Flag::Expect)?.into(),
        })
    }

    fn verify(&self) -> Result<VerifyArguments, UsageError> {
        Ok(VerifyArguments {
            artifact: self.required(Flag::Artifact)?.into(),
            report: self.required(Flag::Report)?.into(),
        })
    }

    fn inventory(&self) -> Result<InventoryArguments, UsageError> {
        Ok(InventoryArguments {
            selection: self.selection()?,
            out: self.values.get(&Flag::Out).map(PathBuf::from),
        })
    }

    fn review(&self) -> Result<ReviewArguments, UsageError> {
        Ok(ReviewArguments {
            selection: self.selection()?,
            expect: self.required(Flag::Expect)?.into(),
            accept: self.has(Flag::Accept),
        })
    }

    fn selection(&self) -> Result<Selection, UsageError> {
        let packages = match (self.has(Flag::Workspace), self.packages.is_empty()) {
            (true, false) => return Err(UsageError::AmbiguousPackages),
            (true, true) => Packages::Workspace,
            (false, true) => return Err(UsageError::MissingOption(Flag::Package.name())),
            (false, false) => Packages::Named(self.packages.clone()),
        };
        if self.targets.is_empty() && self.packages.len() == 1 {
            return Err(UsageError::NoTarget);
        }
        let profile = if self.has(Flag::Release) {
            Profile::Release
        } else {
            Profile::Dev
        };

        Ok(Selection {
            manifest_path: self.required(Flag::ManifestPath)?.into(),
            packages,
            targets: self.targets.clone(),
            profile,
            features: self.features()?,
            timeout: self.timeout()?,
        })
    }

    fn features(&self) -> Result<FeatureSelection, UsageError> {
        let listed = self.values.get(&Flag::Features);
        let no_default = self.has(Flag::NoDefaultFeatures);
        if self.has(Flag::AllFeatures) {
            return if listed.is_some() || no_default {
                Err(UsageError::AmbiguousFeatures)
            } else {
                Ok(FeatureSelection::All)
            };
        }

        let features = match listed {
            Some(list) => lossy(list)
                .split([',', ' '])
                .map(|name| parse_value(Flag::Features, OsStr::new(name)))
                .collect::<Result<Vec<FeatureName>, _>>()?,
            None => Vec::new(),
        };

        Ok(FeatureSelection::Listed {
            default: !no_default,
            features: FeatureSet::try_from(features)?,
        })
    }

    fn timeout(&self) -> Result<Duration, UsageError> {
        let Some(value) = self.values.get(&Flag::Timeout) else {
            return Ok(DEFAULT_TIMEOUT);
        };
        let value = lossy(value);

        value
            .parse::<NonZeroU64>()
            .map(|seconds| Duration::from_secs(seconds.get()))
            .map_err(|_| UsageError::InvalidTimeout(value))
    }

    fn required(&self, flag: Flag) -> Result<&OsString, UsageError> {
        self.values
            .get(&flag)
            .ok_or(UsageError::MissingOption(flag.name()))
    }

    fn has(&self, flag: Flag) -> bool {
        self.values.contains_key(&flag)
    }
}

fn parse_value<T: TryFrom<String, Error = InvalidValue>>(
    flag: Flag,
    value: &OsStr,
) -> Result<T, UsageError> {
    T::try_from(lossy(value)).map_err(|source| UsageError::InvalidValue {
        option: flag.name(),
        source,
    })
}

/// Splits `--name=value`, leaving everything else whole
fn split_inline_value(arg: &OsStr) -> (&OsStr, Option<&OsStr>) {
    let bytes = arg.as_bytes();
    let separator = bytes
        .iter()
        .position(|byte| *byte == b'=')
        .filter(|_| bytes.starts_with(b"--"));

    match separator {
        Some(at) => (
            OsStr::from_bytes(&bytes[..at]),
            Some(OsStr::from_bytes(&bytes[at + 1..])),
        ),
        None => (arg, None),
    }
}

fn same_file(output: &Path, input: &Path) -> bool {
    matches!((output.metadata(), input.metadata()), (Ok(a), Ok(b))
        if (a.dev(), a.ino()) == (b.dev(), b.ino()))
}

/// Returns whether replacing the directory entry `output` would replace `input`
fn is_same_entry(output: &Path, input: &Path) -> bool {
    let output = entry(output);

    output.is_some() && (output == entry(input) || output == input.canonicalize().ok())
}

/// Finds the directory entry that a file with this path takes
///
/// Files are renamed into place, which replaces a link instead of following it. A link to a
/// directory counts even before that directory exists, because the build can create it
fn entry(path: &Path) -> Option<PathBuf> {
    // the limit of Linux for one path. The system rejects a longer chain too
    const MAX_LINKS: usize = 40;

    let path = std::path::absolute(path).ok()?;
    let reversed = |path: &Path| {
        let parts = path.components().rev();
        parts
            .map(|part| part.as_os_str().to_owned())
            .collect::<Vec<_>>()
    };
    let mut pending = reversed(path.parent()?);
    let mut directory = PathBuf::new();
    let mut links = 0;
    while let Some(part) = pending.pop() {
        if part == ".." {
            directory.pop();
            continue;
        }
        // the root replaces everything before it
        directory.push(part);
        if let Ok(target) = directory.read_link() {
            links += 1;
            if links > MAX_LINKS {
                return None;
            }
            directory.pop();
            pending.extend(reversed(&target));
        }
    }

    Some(directory.join(path.file_name()?))
}

fn lossy(value: &OsStr) -> String {
    value.to_string_lossy().into_owned()
}
