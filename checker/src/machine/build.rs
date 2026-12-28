//! What the driver is asked to keep, and what it records about the build

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Display, Formatter},
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    policy::{
        CompilerCommit, ExpectedRoot, FeatureSet, InputExample, PackageName, RootPath, Target,
    },
    report::{Obligations, SourceFiles},
};

/// Environment variable with the path of a [`MachineRequest`]
pub const MACHINE_REQUEST_ENV: &str = "BLOODLUST_MACHINE_REQUEST";

/// Name of the attribute namespace for contracts in a machine build
///
/// It is the same in every build, so that the same sources give the same executable
pub const MACHINE_MARKERS: &str = "build";

/// Section with one table per selected crate
pub const ENTRY_SECTION: &str = "bloodlust_entries";

/// First eight bytes of a table, followed by the [`BuildDigest`], the number of entries and a pointer
/// to that many function pointers
///
/// The driver has to choose the size of the table before it knows the contracts of the crate
pub const ENTRY_TABLE_MAGIC: [u8; 8] = *b"BLDLENT1";

/// SHA-256 of an executable
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FileDigest(Hash);

/// SHA-256 of a [`UnitBuild`]
///
/// The entry table in the executable has the same value, so another build of the crate changes the
/// file even when the generated code stays the same
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BuildDigest(Hash);

type Hash = [u8; 32];

impl FileDigest {
    /// Hashes the content of a file
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
}

impl BuildDigest {
    /// Bytes in the entry table
    pub fn bytes(&self) -> &Hash {
        &self.0
    }

    pub(super) fn from_table(bytes: Hash) -> Self {
        Self(bytes)
    }
}

macro_rules! hexadecimal {
    ($name:ident) => {
        impl Display for $name {
            fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
                self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.to_string()
            }
        }

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                parse_hash(&text)
                    .map(Self)
                    .ok_or("expected 64 lowercase hexadecimal digits")
            }
        }
    };
}

hexadecimal!(FileDigest);
hexadecimal!(BuildDigest);

fn parse_hash(text: &str) -> Option<Hash> {
    let is_lowercase = |byte: &u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    if text.len() != 64 || !text.as_bytes().iter().all(is_lowercase) {
        return None;
    }
    let mut hash = Hash::default();
    let (pairs, _) = text.as_bytes().as_chunks::<2>();
    for (byte, digits) in hash.iter_mut().zip(pairs) {
        *byte = u8::from_str_radix(str::from_utf8(digits).ok()?, 16).ok()?;
    }

    Some(hash)
}

/// Crates with contracts about an executable, for every compiler process of the build
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineRequest {
    /// Existing directory for the [`UnitRecord`] of each selected crate
    pub records: PathBuf,
    /// The executable and the libraries of the same build that the project owns
    pub units: Vec<UnitRequest>,
}

/// Crate whose functions with such a contract stay in the executable
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitRequest {
    /// Package of the crate
    pub package: PackageName,
    /// Library or executable of that package
    pub target: Target,
    /// Directory of its manifest, because a foreign package can have the same name
    pub directory: PathBuf,
    /// Result of the crate-wide check for the same sources, absent when nobody ran it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_check: Option<SourceCheck>,
}

/// What the ordinary check found in a crate before its machine code exists
///
/// That check needs other compiler settings, which would change the machine code
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceCheck {
    /// Values of the crate that must be finished, absent when it has none
    pub obligations: Option<Obligations>,
    /// Files that the check read. The build stops when it reads others
    pub sources: SourceFiles,
}

impl MachineRequest {
    /// Path of the record of one unit
    pub fn record_path(&self, unit: &UnitRequest) -> PathBuf {
        let kind = match unit.target.kind {
            crate::policy::TargetKind::Lib => "lib",
            crate::policy::TargetKind::Bin => "bin",
        };
        self.records
            .join(format!("{}.{kind}.{}.json", unit.package, unit.target.name))
    }

    /// Reads the records of all units, in the order of the request
    pub fn read_records(&self) -> io::Result<Vec<UnitRecord>> {
        self.units
            .iter()
            .map(|unit| read_record(&self.record_path(unit)))
            .collect()
    }
}

fn read_record(path: &Path) -> io::Result<UnitRecord> {
    let named =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    let text = fs::read(path).map_err(named)?;

    serde_json::from_slice(&text).map_err(|error| named(error.into()))
}

/// What the driver recorded after compiling one selected crate
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitRecord {
    /// Everything that the entry table identifies
    pub build: UnitBuild,
    /// Hash of the linked file, which cannot be inside of that file, absent for a library
    pub executable: Option<FileDigest>,
}

/// Identity of one compilation, and the contracts that give its entry table a meaning
///
/// The table has no names, only [`UnitBuild::digest`] and addresses. Every fact that gives an
/// address its meaning belongs here
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitBuild {
    /// Package of the crate
    pub package: PackageName,
    /// Library or executable of that package
    pub target: Target,
    /// Features that the compiler was given
    pub features: FeatureSet,
    /// [`LinkedCrate::id`] of a library, absent for an executable
    pub library: Option<String>,
    /// Compiler, options, sources and dependencies
    pub inputs: BuildInputs,
    /// Every contract in the crate, where those about the executable have the first slots of the
    /// table in this order
    pub contracts: Vec<ExpectedRoot>,
    /// Tracked functions whose pointer adapter occupies the slot after the direct entry
    pub stack_adapters: BTreeSet<RootPath>,
    /// Each input guard adds one failure address after the function and any stack adapter
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub input_guards: BTreeMap<RootPath, InputGuard>,
    /// Rust function that code generation can call by name and inline into any entry
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_function: Option<String>,
    /// Compiler items that start or resume every Rust panic, which have the remaining slots
    ///
    /// A library has none, and neither has a program with its own panic handler
    pub panic_starts: Vec<String>,
    /// Result of the crate-wide check of its sources, absent when the crate has no value that must be
    /// finished
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obligations: Option<Obligations>,
}

/// Evidence about the precondition before the executable is examined
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum InputGuard {
    /// The compiler found an input and excluded another call of this contract from its body
    Ready {
        /// Input on which the exact predicate holds
        witness: InputExample,
    },
    /// The bounded search did not find a valid input
    NoWitness {},
    /// The search cannot construct this parameter
    UnsupportedParameter {
        /// Parameter in the function signature
        name: String,
    },
    /// The compiler body does not establish that this operation cannot call back
    Unresolved {
        /// Operation and its enclosing function
        operation: String,
    },
    /// A nested invocation might reach the same failure address
    Reentry {},
}

impl UnitBuild {
    /// Hashes all fields, for the driver and for the reader
    pub fn digest(&self) -> BuildDigest {
        let text = serde_json::to_vec(self).expect("a struct of strings, numbers and lists");
        BuildDigest(Sha256::digest(text).into())
    }

    /// Lists the contracts about the executable, in the order of their slots
    pub fn entries(&self) -> impl Iterator<Item = &ExpectedRoot> {
        self.contracts
            .iter()
            .filter(|root| root.contract.executable_clause().is_some())
    }

    /// Whether the compiler loaded this library for the executable, or it is that executable
    ///
    /// Cargo also builds libraries that no source file mentions, and those are not linked
    pub fn is_part_of(&self, executable: &Self) -> bool {
        match &self.library {
            Some(id) => executable
                .inputs
                .crates
                .iter()
                .any(|linked| linked.id == *id),
            None => self == executable,
        }
    }
}

/// Everything that decides which code the compiler and linker produce for one crate
///
/// Paths of the build are left out, so that the same sources in another directory give the same
/// executable
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildInputs {
    /// Commit of the compiler
    pub compiler: CompilerCommit,
    /// Target triple
    pub triple: String,
    /// Optimization level as given to rustc
    pub optimize: String,
    /// `unwind` or `abort`
    pub panic: String,
    /// Link-time optimization
    pub lto: String,
    /// Number of codegen units
    pub codegen_units: usize,
    /// Whether arithmetic overflow panics
    pub overflow_checks: bool,
    /// Whether the crate can use the 128 bytes below the stack pointer
    pub red_zone: bool,
    /// Relocation model
    pub relocation_model: String,
    /// Selected processor
    pub cpu: String,
    /// Enabled target features in sorted order
    pub target_features: Vec<String>,
    /// Program that links the executable
    pub linker: String,
    /// Extra arguments for the linker
    pub link_args: Vec<String>,
    /// Hash of all options that rustc tracks, which includes the ones above that it tracks
    pub options: String,
    /// Hashes of the source files that were read
    pub sources: Vec<String>,
    /// All crates that were loaded, with the hash that rustc records for each
    pub crates: Vec<LinkedCrate>,
}

/// One crate that a unit was compiled against
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkedCrate {
    /// Crate name
    pub name: String,
    /// Number that no other crate of the same build has, whatever its name
    pub id: String,
    /// Strict version hash, which covers its sources, options and own dependencies
    pub hash: String,
}
