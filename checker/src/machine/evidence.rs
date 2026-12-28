//! Joins the records of the driver with the executable that they describe

use std::collections::BTreeSet;

use thiserror::Error;

use super::{
    build::{BuildDigest, ENTRY_TABLE_MAGIC, FileDigest, UnitRecord},
    image::{Image, ImageError, Word},
    stack::{StackBound, bound},
    value::Value,
};
use crate::policy::{PackageName, RootPath, Target};

/// Bytes of the magic number, the build digest and the number of entries
const HEADER: u64 = 48;

/// Executable whose entries are identified, together with the build that made it
#[derive(Debug)]
pub struct Artifact<'data> {
    image: Image<'data>,
    executable: FileDigest,
    entries: Vec<Entry>,
}

#[derive(Debug)]
struct Entry {
    package: PackageName,
    target: Target,
    name: RootPath,
    address: u64,
}

/// Stack use of one entry in one executable
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryStack {
    /// Package that defines the entry
    pub package: PackageName,
    /// Library or executable of that package
    pub target: Target,
    /// Function in that crate
    pub entry: RootPath,
    /// Executable that the bound is about
    pub executable: FileDigest,
    /// Bound, or the reason why there is none
    pub stack: StackBound,
    /// Addresses of all instructions that were followed, as the linker laid out the file
    pub code: BTreeSet<u64>,
}

/// Records and executable that do not belong together, or a file that cannot be read
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EvidenceError {
    /// Unreadable executable
    #[error(transparent)]
    Image(#[from] ImageError),
    /// No single record of an executable
    #[error("expected the record of one executable, found {0}")]
    Executables(usize),
    /// File that changed after the driver recorded it
    #[error("the executable changed after the build: recorded {recorded}, found {found}")]
    Changed {
        /// Hash that the driver recorded
        recorded: FileDigest,
        /// Hash of the file
        found: FileDigest,
    },
    /// Crates from more than one compiler
    #[error("the crates come from different compilers")]
    Compilers,
    /// Bytes in the entry section that are no table
    #[error("the entry table is damaged at {0:#x}")]
    Table(u64),
    /// Table without a record, which another build of the crate left behind
    #[error("the executable has entries of build {0}, which no record describes")]
    Unrecorded(BuildDigest),
    /// Record whose table is not in the executable
    #[error("the executable has no entries of `{package}` from the recorded build")]
    Missing {
        /// Package of the crate
        package: PackageName,
    },
}

/// Table that the driver put into a crate
struct Table {
    build: BuildDigest,
    addresses: Vec<u64>,
}

impl<'data> Artifact<'data> {
    /// Checks that all records describe this executable and finds the entries
    pub fn open(bytes: &'data [u8], records: &[UnitRecord]) -> Result<Self, EvidenceError> {
        let recorded = records
            .iter()
            .filter_map(|record| record.executable)
            .collect::<Vec<_>>();
        let &[recorded] = recorded.as_slice() else {
            return Err(EvidenceError::Executables(recorded.len()));
        };
        let executable = FileDigest::of(bytes);
        if executable != recorded {
            return Err(EvidenceError::Changed {
                recorded,
                found: executable,
            });
        }
        if records
            .windows(2)
            .any(|pair| pair[0].build.inputs.compiler != pair[1].build.inputs.compiler)
        {
            return Err(EvidenceError::Compilers);
        }

        let image = Image::parse(bytes)?;
        let mut tables = tables(&image)?;
        let mut entries = Vec::new();
        let builds = records.iter().map(|record| &record.build);
        for build in builds.filter(|build| !build.entries.is_empty()) {
            let digest = build.digest();
            let position = tables
                .iter()
                .position(|table| {
                    table.build == digest && table.addresses.len() == build.entries.len()
                })
                .ok_or_else(|| EvidenceError::Missing {
                    package: build.package.clone(),
                })?;
            let table = tables.swap_remove(position);
            let named = build.entries.iter().zip(table.addresses);
            entries.extend(named.map(|(name, address)| Entry {
                package: build.package.clone(),
                target: build.target.clone(),
                name: name.clone(),
                address,
            }));
        }
        if let Some(table) = tables.first() {
            return Err(EvidenceError::Unrecorded(table.build));
        }

        Ok(Self {
            image,
            executable,
            entries,
        })
    }

    /// Follows the machine code of every entry, in the order of the records
    pub fn stacks(&self) -> Vec<EntryStack> {
        self.entries
            .iter()
            .map(|entry| {
                let (stack, code) = bound(&self.image, entry.address);
                EntryStack {
                    package: entry.package.clone(),
                    target: entry.target.clone(),
                    entry: entry.name.clone(),
                    executable: self.executable,
                    stack,
                    code,
                }
            })
            .collect()
    }
}

/// Reads the tables, which fill their section without a gap
fn tables(image: &Image<'_>) -> Result<Vec<Table>, EvidenceError> {
    let Some(section) = image.entries.clone() else {
        return Ok(Vec::new());
    };
    let mut tables = Vec::new();
    let mut start = section.start;
    while start < section.end {
        let damaged = || EvidenceError::Table(start);
        let header = image.initial(start, HEADER as usize).ok_or_else(damaged)?;
        let (magic, rest) = header.split_first_chunk::<8>().ok_or_else(damaged)?;
        let (build, count) = rest.split_first_chunk::<32>().ok_or_else(damaged)?;
        let count = u64::from_le_bytes(count.try_into().map_err(|_| damaged())?);
        let pointers = start + HEADER;
        if *magic != ENTRY_TABLE_MAGIC || count > (section.end - start) / 8 {
            return Err(damaged());
        }
        let end = pointers + 8 * count;
        if end > section.end {
            return Err(damaged());
        }
        let addresses = (pointers..end)
            .step_by(8)
            .map(|slot| {
                let value = match image.initial_word(slot) {
                    Some(Word::Address(address)) => image.addresses([address]),
                    Some(Word::Number(number)) => Value::number(number),
                    Some(Word::Import(_) | Word::Unknown) | None => Value::Opaque,
                };
                match image.places(&value) {
                    Some(&[address]) => Ok(address),
                    _ => Err(EvidenceError::Table(slot)),
                }
            })
            .collect::<Result<_, _>>()?;
        tables.push(Table {
            build: BuildDigest::from_table(*build),
            addresses,
        });
        start = end;
    }

    Ok(tables)
}
