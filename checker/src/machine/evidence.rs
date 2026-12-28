//! Joins the records of the driver with the executable that they describe

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use super::{
    build::{BuildDigest, ENTRY_TABLE_MAGIC, FileDigest, InputGuard, UnitBuild, UnitRecord},
    gap::{Gap, GapReason},
    image::{Image, ImageError, Word},
    panic::{PanicAnswer, PanicReader},
    stack::{StackBound, StackEntry, bound},
    value::Value,
};
use crate::policy::{Contract, PackageName, PanicMode, Predicate, RootPath, Target};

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
    /// Compiler items that start a panic, by their address in this file
    panic_starts: BTreeMap<u64, String>,
}

#[derive(Debug)]
struct Entry {
    package: PackageName,
    target: Target,
    name: RootPath,
    contract: Contract,
    address: u64,
    adapter: Option<u64>,
    input: Option<InputCheck>,
}

#[derive(Debug)]
struct InputCheck {
    failure: u64,
    requires: Predicate,
    guard: InputGuard,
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
    /// Entry that gave the bound or gap
    pub via: StackEntry,
    /// Addresses of all instructions that were followed, as the linker laid out the file
    pub code: BTreeSet<u64>,
}

/// Panics of one entry in one executable
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryPanic {
    /// Package that defines the entry
    pub package: PackageName,
    /// Library or executable of that package
    pub target: Target,
    /// Function in that crate
    pub entry: RootPath,
    /// Whether a call can start or resume a panic
    pub answer: PanicAnswer,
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
    start: u64,
    build: BuildDigest,
    /// One slot for each function, where nothing stands for the address of another file
    addresses: Vec<Option<u64>>,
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
        let mut panic_starts = BTreeMap::new();
        let builds = records.iter().map(|record| &record.build);
        for build in builds.filter(|build| build.is_part_of(main)) {
            let digest = build.digest();
            let roots = build.entries().collect::<Vec<_>>();
            let own_slots = roots.len() + build.stack_adapters.len() + build.input_guards.len();
            let slots = own_slots + build.panic_starts.len();
            let position = tables
                .iter()
                .position(|table| table.build == digest && table.addresses.len() == slots)
                .ok_or_else(|| EvidenceError::Missing {
                    package: build.package.clone(),
                })?;
            let table = tables.swap_remove(position);
            let (own, starts) = table.addresses.split_at(own_slots);
            let mut own = own.iter().copied();
            // every direct entry and adapter must resolve inside this file
            let mut address = || {
                own.next()
                    .flatten()
                    .ok_or(EvidenceError::Table(table.start))
            };
            for root in roots {
                let tracked =
                    root.contract.stack.is_some() && build.stack_adapters.contains(&root.path);
                let direct = address()?;
                let adapter = tracked.then(&mut address).transpose()?;
                let input = match (root.contract.no_panic, build.input_guards.get(&root.path)) {
                    (Some(PanicMode::IfValid), Some(guard)) => Some(InputCheck {
                        failure: address()?,
                        requires: root
                            .contract
                            .conditions
                            .expressions()
                            .0
                            .cloned()
                            .ok_or(EvidenceError::Table(table.start))?,
                        guard: guard.clone(),
                    }),
                    (Some(PanicMode::IfValid), None) | (_, Some(_)) => {
                        return Err(EvidenceError::Table(table.start));
                    }
                    (_, None) => None,
                };
                entries.push(Entry {
                    package: build.package.clone(),
                    target: build.target.clone(),
                    name: root.path.clone(),
                    contract: root.contract.clone(),
                    address: direct,
                    adapter,
                    input,
                });
            }
            if own.next().is_some() {
                return Err(EvidenceError::Table(table.start));
            }
            // a program that loads the standard library calls the names of that file instead
            let starts = build.panic_starts.iter().zip(starts);
            panic_starts
                .extend(starts.filter_map(|(name, &address)| Some((address?, name.clone()))));
        }
        if let Some(table) = tables.first() {
            return Err(EvidenceError::Unrecorded(table.build));
        }

        Ok(Self {
            image,
            executable,
            main: main.clone(),
            entries,
            panic_starts,
        })
    }

    /// Whether a crate of the same build is a part of this file
    pub fn contains(&self, build: &UnitBuild) -> bool {
        build.is_part_of(&self.main)
    }

    /// Follows the machine code of every entry with a stack limit, in the order of the records
    pub fn stacks(&self) -> Vec<EntryStack> {
        self.entries
            .iter()
            .filter_map(|entry| {
                let limit = entry.contract.stack?;
                let (direct, mut code) = bound(&self.image, entry.address);
                let (via, stack) = match entry.adapter {
                    Some(address) => {
                        let (adapter, instructions) = bound(&self.image, address);
                        code.extend(instructions);
                        direct.combine(adapter)
                    }
                    None => (StackEntry::Direct, direct),
                };

                Some(EntryStack {
                    package: entry.package.clone(),
                    target: entry.target.clone(),
                    entry: entry.name.clone(),
                    limit,
                    executable: self.executable,
                    stack,
                    via,
                    code,
                })
            })
            .collect()
    }

    /// Follows the machine code of every entry with `no_panic`, in the order of the records
    pub fn panics(&self) -> Vec<EntryPanic> {
        let mut reader = PanicReader::new(&self.image, &self.panic_starts);
        let has_own_handler = self.main.panic_starts.is_empty();
        // do not trust the linker to keep even two identical cold paths apart
        let mut seen: BTreeSet<_> = self.panic_starts.keys().copied().collect();
        let mut shared = BTreeSet::new();
        for entry in &self.entries {
            for address in [
                Some(entry.address),
                entry.adapter,
                entry.input.as_ref().map(|input| input.failure),
            ]
            .into_iter()
            .flatten()
            {
                if !seen.insert(address) {
                    shared.insert(address);
                }
            }
        }
        self.entries
            .iter()
            .filter(|entry| entry.contract.no_panic.is_some())
            .map(|entry| {
                let unknown = |reason| {
                    let gap = Gap {
                        reason,
                        address: entry.address,
                        path: vec![self.image.name(entry.address)],
                    };
                    (PanicAnswer::Unknown(gap), BTreeSet::new())
                };
                let or_finding = |reason: GapReason, input: &super::evidence::InputCheck| {
                    let Some(range) = self.image.entry_range(entry.address) else {
                        return unknown(reason);
                    };
                    let (answer, code) = PanicReader::new(&self.image, &self.panic_starts)
                        .if_valid(
                            range,
                            entry.adapter,
                            input.failure,
                            input.requires.clone(),
                            "(n = 0)".parse().expect("placeholder witness"),
                        );
                    // never turn an unknown guard into a pass or conditional result
                    match answer {
                        PanicAnswer::Possible { .. } => (answer, code),
                        PanicAnswer::Absent
                        | PanicAnswer::Conditional { .. }
                        | PanicAnswer::Unknown(_) => unknown(reason),
                    }
                };
                let (answer, code) = match &entry.input {
                    _ if has_own_handler => unknown(GapReason::PanicHandler),
                    None => reader.answer(entry.address),
                    Some(input) if let Some(name) = &self.main.fixed_function => {
                        or_finding(GapReason::FixedFunction(name.clone()), input)
                    }
                    Some(input) => match &input.guard {
                        InputGuard::NoWitness {} => unknown(GapReason::NoWitness),
                        InputGuard::UnsupportedParameter { name } => {
                            unknown(GapReason::UnsupportedParameter(name.clone()))
                        }
                        InputGuard::Unresolved { operation } => {
                            or_finding(GapReason::Unresolved(operation.clone()), input)
                        }
                        InputGuard::Reentry {} => or_finding(GapReason::Reentry, input),
                        InputGuard::Ready { .. } if shared.contains(&input.failure) => {
                            or_finding(GapReason::SharedGuard, input)
                        }
                        InputGuard::Ready { witness } => {
                            match self.image.entry_range(entry.address) {
                                None => unknown(GapReason::EntryRange),
                                Some(range) => PanicReader::new(&self.image, &self.panic_starts)
                                    .if_valid(
                                        range,
                                        entry.adapter,
                                        input.failure,
                                        input.requires.clone(),
                                        witness.clone(),
                                    ),
                            }
                        }
                    },
                };
                EntryPanic {
                    package: entry.package.clone(),
                    target: entry.target.clone(),
                    entry: entry.name.clone(),
                    answer,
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
            .map(|slot| match image.initial_word(slot)? {
                Word::Import(_) => Some(None),
                _ => pointer(image, slot).map(Some),
            })
            .collect::<Option<_>>()?
    };

    Some(Table {
        start,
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
