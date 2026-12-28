//! Joins the records of the driver with the executable that they describe

use std::collections::BTreeSet;

use thiserror::Error;

use super::{
    build::{BuildDigest, ENTRY_TABLE_MAGIC, FileDigest, UnitBuild, UnitRecord},
    image::{Image, ImageError, Word},
    stack::{StackBound, bound},
    value::Value,
};
use crate::policy::{PackageName, RootPath, Target};

/// Bytes of the magic number, the build digest and the number of entries, before the pointer
const HEADER: u64 = 48;

/// Bytes of one table
const TABLE: u64 = HEADER + 8;

/// Executable whose entries are identified, together with the build that made it
#[derive(Debug)]
pub struct Artifact<'data> {
    image: Image<'data>,
    executable: FileDigest,
    main: UnitBuild,
    entries: Vec<Entry>,
}

#[derive(Debug)]
struct Entry {
    package: PackageName,
    target: Target,
    name: RootPath,
    limit: u64,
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
    /// Bytes that its contract allows
    pub limit: u64,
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
    /// Two contracts of one crate that a reader could not tell apart
    #[error("`{package}` has more than one contract at `{path}`")]
    Repeated {
        /// Package of the crate
        package: PackageName,
        /// Path of both functions
        path: RootPath,
    },
    /// Linked crate whose table is not in the executable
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
    ///
    /// A library that is not part of the executable has no entries, see [`UnitBuild::is_part_of`]
    pub fn open(bytes: &'data [u8], records: &[UnitRecord]) -> Result<Self, EvidenceError> {
        let linked = records
            .iter()
            .filter_map(|record| Some((&record.build, record.executable?)))
            .collect::<Vec<_>>();
        let &[(main, recorded)] = linked.as_slice() else {
            return Err(EvidenceError::Executables(linked.len()));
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

        for UnitRecord { build, .. } in records {
            let mut paths = BTreeSet::new();
            let mut contracts = build.contracts.iter();
            if let Some(root) = contracts.find(|root| !paths.insert(&root.path)) {
                return Err(EvidenceError::Repeated {
                    package: build.package.clone(),
                    path: root.path.clone(),
                });
            }
        }

        let image = Image::parse(bytes)?;
        let mut tables = tables(&image)?;
        let mut entries = Vec::new();
        let builds = records.iter().map(|record| &record.build);
        for build in builds.filter(|build| build.is_part_of(main)) {
            let digest = build.digest();
            let limits = build.limits().collect::<Vec<_>>();
            let position = tables
                .iter()
                .position(|table| table.build == digest && table.addresses.len() == limits.len())
                .ok_or_else(|| EvidenceError::Missing {
                    package: build.package.clone(),
                })?;
            let table = tables.swap_remove(position);
            let named = limits.into_iter().zip(table.addresses);
            entries.extend(named.map(|((name, limit), address)| Entry {
                package: build.package.clone(),
                target: build.target.clone(),
                name: name.clone(),
                limit,
                address,
            }));
        }
        if let Some(table) = tables.first() {
            return Err(EvidenceError::Unrecorded(table.build));
        }

        Ok(Self {
            image,
            executable,
            main: main.clone(),
            entries,
        })
    }

    /// Whether a crate of the same build is a part of this file
    pub fn contains(&self, build: &UnitBuild) -> bool {
        build.is_part_of(&self.main)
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
                    limit: entry.limit,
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
        let table = table(image, start, section.end).ok_or(EvidenceError::Table(start))?;
        tables.push(table);
        start += TABLE;
    }

    Ok(tables)
}

fn table(image: &Image<'_>, start: u64, end: u64) -> Option<Table> {
    if end - start < TABLE {
        return None;
    }
    let header = image.initial(start, HEADER as usize)?;
    let (magic, rest) = header.split_first_chunk::<8>()?;
    let (build, count) = rest.split_first_chunk::<32>()?;
    let count = u64::from_le_bytes(count.try_into().ok()?);
    if *magic != ENTRY_TABLE_MAGIC {
        return None;
    }
    let addresses = if count == 0 {
        Vec::new()
    } else {
        let pointers = pointer(image, start + HEADER)?;
        // the whole list has to be in the file, so a damaged count cannot ask for more memory
        let size = count.checked_mul(8)?;
        image.initial(pointers, usize::try_from(size).ok()?)?;
        (pointers..pointers + size)
            .step_by(8)
            .map(|slot| pointer(image, slot))
            .collect::<Option<_>>()?
    };

    Some(Table {
        build: BuildDigest::from_table(*build),
        addresses,
    })
}

/// Reads a word that has to be one address in this file
fn pointer(image: &Image<'_>, slot: u64) -> Option<u64> {
    let value = match image.initial_word(slot)? {
        Word::Address(address) => image.addresses([address]),
        Word::Number(number) => Value::number(number),
        Word::Import(_) | Word::Unknown => return None,
    };
    match image.places(&value) {
        Some(&[address]) => Some(address),
        _ => None,
    }
}
