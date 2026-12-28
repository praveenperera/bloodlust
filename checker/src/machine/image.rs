//! ELF files as the loader maps them, limited to what cannot change while the program runs

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    ops::Range,
};

use gimli::{BaseAddresses, CieOrFde, EhFrame, UnwindSection};
use object::{
    LittleEndian, elf,
    read::elf::{FileHeader, ProgramHeader, Rela, SectionHeader, SectionTable, Sym},
};
use rustc_demangle::demangle;
use thiserror::Error;

use super::{build::ENTRY_SECTION, value::Value};

const LE: LittleEndian = LittleEndian;

/// The loader protects whole pages, so a page that is only partly read-only stays writable
const PAGE: u64 = 4096;

type Header = elf::FileHeader64<LittleEndian>;

/// File whose machine code cannot be read reliably
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ImageError {
    /// Bytes that contradict the format
    #[error("invalid ELF file: {0}")]
    Invalid(String),
    /// Another processor, word size or kind of file
    #[error("only an x86-64 ELF executable can be read")]
    Unsupported,
    /// Segment that is both writable and executable
    #[error("the program can replace its own code at {0:#x}")]
    WritableCode(u64),
    /// Relocation inside of code
    #[error("the loader changes code at {0:#x}")]
    RelocatedCode(u64),
    /// Relocation format without explicit addends
    #[error("packed relocations are not supported")]
    PackedRelocations,
}

impl From<object::read::Error> for ImageError {
    fn from(error: object::read::Error) -> Self {
        Self::Invalid(error.to_string())
    }
}

/// Eight bytes of memory after the loader is done
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Word {
    /// Number that is the same in every run
    Number(u64),
    /// Address inside of this file, as the linker laid it out
    Address(u64),
    /// Address that the loader finds in another file
    Import(Import),
    /// Result of anything else that the loader does
    Unknown,
}

/// Bytes that the loader changes before the program starts
#[derive(Debug)]
struct Relocation {
    size: u64,
    /// What the word at its address holds afterwards
    word: Word,
}

/// Changes of the loader by address, none of which overlap
#[derive(Debug, Default)]
struct Relocations(BTreeMap<u64, Relocation>);

impl Relocations {
    fn new(changes: impl IntoIterator<Item = (u64, Relocation)>) -> Result<Self, ImageError> {
        let mut found = Self::default();
        for (address, relocation) in changes {
            if found.0.insert(address, relocation).is_some() {
                return Err(ImageError::Invalid("two relocations of one word".into()));
            }
        }
        let mut last = 0;
        for (&address, relocation) in &found.0 {
            if address < last {
                return Err(ImageError::Invalid("two relocations of one word".into()));
            }
            last = address
                .checked_add(relocation.size)
                .ok_or_else(|| ImageError::Invalid("relocation wraps around".into()))?;
        }

        Ok(found)
    }

    /// Finds the last change of any of these bytes
    fn within(&self, address: u64, size: u64) -> Option<u64> {
        let (&start, relocation) = self.0.range(..address.saturating_add(size)).next_back()?;
        (start + relocation.size > address).then_some(start)
    }
}

/// Name that the loader looks up in other files
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub name: String,
    /// Version that the linker found, when this file has no definition of its own
    pub version: Option<Version>,
}

/// Version of a name in a library, which the loader requires as well
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub library: String,
    pub name: String,
}

#[derive(Debug)]
struct Segment<'data> {
    address: u64,
    bytes: &'data [u8],
    /// Size in memory, where bytes after those of the file start as zero
    size: u64,
    is_writable: bool,
    is_executable: bool,
}

/// Parsed executable, addressed the way the linker laid it out
#[derive(Debug)]
pub struct Image<'data> {
    /// Whether the loader uses these addresses, so that they are also numbers of the program
    is_fixed: bool,
    segments: Vec<Segment<'data>>,
    /// Memory that the loader protects before the program starts
    protected: Range<u64>,
    relocations: Relocations,
    /// Ways for a library function to call back into this program
    pub callbacks: Callbacks,
    functions: BTreeMap<u64, Function>,
    /// Ends of code ranges from the unwind table, even when symbols are stripped
    frames: BTreeMap<u64, u64>,
    /// Exact extents, including aliases that disagree about the end
    ranges: BTreeSet<(u64, u64)>,
    stack_records: BTreeMap<u64, u64>,
    jump_tables: BTreeMap<u64, u64>,
    /// Position and size of the section with the entry tables
    pub entries: Option<Range<u64>>,
}

/// Dynamic symbols that can change the behavior of reviewed library functions
#[derive(Debug, Default)]
pub struct Callbacks {
    pub allocator: bool,
    pub math: bool,
}

fn callbacks<'data>(
    sections: &SectionTable<'data, Header>,
    data: &'data [u8],
) -> Result<Callbacks, ImageError> {
    let symbols = sections.symbols(LE, data, elf::SHT_DYNSYM)?;
    let mut found = Callbacks::default();
    for symbol in symbols.iter() {
        match symbol.name(LE, symbols.strings())? {
            // an import lets the program set the hook, a definition can replace it
            b"__malloc_hook"
            | b"__realloc_hook"
            | b"__free_hook"
            | b"__memalign_hook"
            | b"__malloc_initialize_hook"
            | b"__morecore"
            | b"__after_morecore_hook" => {
                found.allocator = true;
            }
            // older libm calls these through the loader, including indirect definitions
            b"__errno_location" | b"memset" | b"memmove" if !symbol.is_undefined(LE) => {
                found.math = true;
            }
            _ => {}
        }
    }
    Ok(found)
}

/// Function in the symbol table
#[derive(Debug)]
struct Function {
    name: String,
    size: u64,
}

impl<'data> Image<'data> {
    /// Reads the headers, relocations and compiler records
    pub fn parse(data: &'data [u8]) -> Result<Self, ImageError> {
        let header = Header::parse(data).map_err(|_| ImageError::Unsupported)?;
        if header.e_machine(LE) != elf::EM_X86_64
            || !header.is_little_endian()
            || !matches!(header.e_type(LE), elf::ET_EXEC | elf::ET_DYN)
        {
            return Err(ImageError::Unsupported);
        }

        let mut segments = Vec::new();
        let mut protected = 0..0;
        for program in header.program_headers(LE, data)? {
            match program.p_type(LE) {
                elf::PT_LOAD => {
                    let bytes = program
                        .data(LE, data)
                        .map_err(|()| ImageError::Invalid("segment outside of the file".into()))?;
                    let segment = Segment {
                        address: program.p_vaddr(LE),
                        bytes,
                        size: program.p_memsz(LE),
                        is_writable: program.p_flags(LE).contains(elf::PF_W),
                        is_executable: program.p_flags(LE).contains(elf::PF_X),
                    };
                    if segment.address.checked_add(bytes.len() as u64).is_none() {
                        return Err(ImageError::Invalid("segment wraps around".into()));
                    }
                    if segment.is_writable && segment.is_executable {
                        return Err(ImageError::WritableCode(segment.address));
                    }
                    segments.push(segment);
                }
                elf::PT_GNU_RELRO => {
                    let start = program.p_vaddr(LE);
                    let end = start
                        .checked_add(program.p_memsz(LE))
                        .ok_or_else(|| ImageError::Invalid("protected range wraps".into()))?;
                    protected = start..end / PAGE * PAGE;
                }
                _ => {}
            }
        }

        let sections = header.sections(LE, data)?;
        let mut ranges = BTreeSet::new();
        let functions = functions(&sections, data, &mut ranges)?;
        let mut image = Self {
            is_fixed: header.e_type(LE) == elf::ET_EXEC,
            segments,
            protected,
            relocations: relocations(&sections, data)?,
            callbacks: callbacks(&sections, data)?,
            functions,
            ranges,
            frames: BTreeMap::new(),
            stack_records: BTreeMap::new(),
            jump_tables: BTreeMap::new(),
            entries: None,
        };
        if let Some(address) = image
            .segments
            .iter()
            .filter(|segment| segment.is_executable)
            .find_map(|code| {
                image
                    .relocations
                    .within(code.address, code.bytes.len() as u64)
            })
        {
            return Err(ImageError::RelocatedCode(address));
        }
        for section in sections.iter() {
            let name = sections.section_name(LE, section)?;
            if name == ENTRY_SECTION.as_bytes() {
                let start = section.sh_addr(LE);
                let range = start..start.saturating_add(section.sh_size(LE));
                if image.entries.replace(range).is_some() {
                    return Err(ImageError::Invalid("two sections with entries".into()));
                }
            } else if name == b".eh_frame" {
                if let Ok(bytes) = section.data(LE, data) {
                    image.frames =
                        frames(section.sh_addr(LE), bytes, &mut image.ranges).unwrap_or_default();
                }
            } else if name == b".stack_sizes" {
                image.stack_records = stack_records(section.data(LE, data)?)?;
            } else if name == b".llvm_jump_table_sizes" {
                image.jump_tables = jump_tables(section.data(LE, data)?)?;
            }
        }

        Ok(image)
    }

    fn segment(&self, address: u64) -> Option<(&Segment<'data>, &'data [u8])> {
        self.segments.iter().find_map(|segment| {
            let offset = usize::try_from(address.checked_sub(segment.address)?).ok()?;
            let rest = segment.bytes.get(offset..)?;
            (!rest.is_empty()).then_some((segment, rest))
        })
    }

    /// Whether an address belongs to the memory of this file
    pub fn contains(&self, address: u64) -> bool {
        self.segments.iter().any(|segment| {
            address
                .checked_sub(segment.address)
                .is_some_and(|offset| offset < segment.size)
        })
    }

    /// Returns the code from an address to the end of its segment
    pub fn code(&self, address: u64) -> Option<&'data [u8]> {
        let (segment, bytes) = self.segment(address)?;
        segment.is_executable.then_some(bytes)
    }

    /// Reads memory in the file whether or not the program can change it
    pub fn initial(&self, address: u64, size: usize) -> Option<&'data [u8]> {
        self.segment(address)?.1.get(..size)
    }

    /// Value that the program sees for one of these addresses in this file
    pub fn addresses(&self, addresses: impl IntoIterator<Item = u64>) -> Value {
        if self.is_fixed {
            Value::known(addresses)
        } else {
            Value::image(addresses)
        }
    }

    /// Finds the places in this file that a value points to, or nothing for any other number
    pub fn places<'value>(&self, value: &'value Value) -> Option<&'value [u64]> {
        match value {
            Value::Image(addresses) => Some(addresses),
            Value::Known(numbers) if self.is_fixed => Some(numbers),
            _ => None,
        }
    }

    /// Reads one word before the program runs, which includes the work of the loader
    pub fn initial_word(&self, address: u64) -> Option<Word> {
        if let Some(relocation) = self.relocations.0.get(&address) {
            return Some(relocation.word.clone());
        }
        if self.relocations.within(address, 8).is_some() {
            return None;
        }
        let bytes = self.initial(address, 8)?;

        Some(Word::Number(u64::from_le_bytes(bytes.try_into().ok()?)))
    }

    /// Reads up to eight bytes that have the same value in every run and at any time
    pub fn constant(&self, address: u64, size: usize) -> Option<Word> {
        let (segment, bytes) = self.segment(address)?;
        let end = address.checked_add(size as u64)?;
        let is_protected = self.protected.contains(&address) && end <= self.protected.end;
        if segment.is_writable && !is_protected {
            return None;
        }
        if size == 8 {
            return self.initial_word(address);
        }
        if size > 8 || self.relocations.within(address, size as u64).is_some() {
            return None;
        }
        let mut word = [0; 8];
        word[..size].copy_from_slice(bytes.get(..size)?);

        Some(Word::Number(u64::from_le_bytes(word)))
    }

    /// Names a function for a person, by its address when the symbols are gone
    pub fn name(&self, address: u64) -> String {
        self.functions
            .get(&address)
            .map_or_else(|| format!("{address:#x}"), |function| function.name.clone())
    }

    /// Names the function around an instruction, unless the symbols are gone
    ///
    /// A jump at the end of one function can lead into another one
    pub fn name_around(&self, address: u64) -> Option<&str> {
        let (start, function) = self.functions.range(..=address).next_back()?;
        (address - start < function.size).then_some(&function.name)
    }

    /// End of the unwind range, or of the function symbol when unwind tables are off
    pub fn code_end(&self, address: u64) -> Option<u64> {
        if let Some((_, &end)) = self.frames.range(..=address).next_back()
            && address < end
        {
            return Some(end);
        }
        let (start, function) = self.functions.range(..=address).next_back()?;
        let end = start.checked_add(function.size)?;
        (address < end).then_some(end)
    }

    /// An exemption needs an exact start and agreement of all overlapping records
    pub fn entry_range(&self, entry: u64) -> Option<Range<u64>> {
        let end = self.code_end(entry)?;
        if !self.ranges.contains(&(entry, end))
            || self
                .ranges
                .range(..(end, 0))
                .any(|&(a, b)| b > entry && (a, b) != (entry, end))
        {
            return None;
        }
        Some(entry..end)
    }

    /// Frame size that LLVM recorded for a function
    pub fn stack_record(&self, function: u64) -> Option<u64> {
        self.stack_records.get(&function).copied()
    }

    /// Number of entries that LLVM recorded for a jump table
    pub fn jump_table(&self, address: u64) -> Option<u64> {
        self.jump_tables.get(&address).copied()
    }
}

fn frames(
    address: u64,
    bytes: &[u8],
    extents: &mut BTreeSet<(u64, u64)>,
) -> gimli::Result<BTreeMap<u64, u64>> {
    let bases = BaseAddresses::default().set_eh_frame(address);
    let mut section = EhFrame::new(bytes, gimli::LittleEndian);
    section.set_address_size(8);
    let mut entries = section.entries(&bases);
    let mut ranges = BTreeMap::new();
    while let Some(entry) = entries.next()? {
        if let CieOrFde::Fde(partial) = entry {
            let frame = partial.parse(EhFrame::cie_from_offset)?;
            if frame.initial_address() < frame.end_address() {
                extents.insert((frame.initial_address(), frame.end_address()));
            }
            ranges.insert(frame.initial_address(), frame.end_address());
        }
    }
    Ok(ranges)
}

fn relocations<'data>(
    sections: &SectionTable<'data, Header>,
    data: &'data [u8],
) -> Result<Relocations, ImageError> {
    let mut found = Vec::new();
    for section in sections.iter() {
        // the others only describe what the linker already did
        if !section.sh_flags(LE).contains(elf::SHF_ALLOC) {
            continue;
        }
        match section.sh_type(LE) {
            elf::SHT_REL | elf::SHT_RELR => {
                if section.sh_size(LE) != 0 {
                    return Err(ImageError::PackedRelocations);
                }
            }
            elf::SHT_RELA => {
                let Some((relocations, _)) = section.rela(LE, data)? else {
                    continue;
                };
                let symbols = sections.symbols(LE, data, elf::SHT_DYNSYM)?;
                let versions = sections.versions(LE, data)?;
                for relocation in relocations {
                    let size = match relocation.r_type(LE, false) {
                        elf::R_X86_64_NONE => continue,
                        elf::R_X86_64_8 | elf::R_X86_64_PC8 => 1,
                        elf::R_X86_64_16 | elf::R_X86_64_PC16 => 2,
                        elf::R_X86_64_32
                        | elf::R_X86_64_32S
                        | elf::R_X86_64_PC32
                        | elf::R_X86_64_DTPOFF32
                        | elf::R_X86_64_TPOFF32
                        | elf::R_X86_64_SIZE32 => 4,
                        elf::R_X86_64_TLSDESC => 16,
                        // the loader copies a variable of another file with the size in this one
                        elf::R_X86_64_COPY => relocation
                            .symbol(LE, false)
                            .and_then(|index| symbols.symbol(index).ok())
                            .map(|symbol| symbol.st_size(LE))
                            .ok_or_else(|| ImageError::Invalid("copy without a name".into()))?,
                        // no other type changes more
                        _ => 8,
                    };
                    let word = match relocation.r_type(LE, false) {
                        elf::R_X86_64_RELATIVE => Word::Address(relocation.r_addend(LE) as u64),
                        // only these store the address of the name itself
                        elf::R_X86_64_64 | elf::R_X86_64_GLOB_DAT | elf::R_X86_64_JUMP_SLOT
                            if relocation.r_addend(LE) == 0 =>
                        {
                            // the definition can come from another file even when this one has one
                            let import = relocation.symbol(LE, false).and_then(|index| {
                                let symbol = symbols.symbol(index).ok()?;
                                let name = symbol.name(LE, symbols.strings()).ok()?;
                                let version = versions
                                    .as_ref()
                                    .filter(|_| symbol.is_undefined(LE))
                                    .and_then(|table| {
                                        table.version(table.version_index(LE, index).into()).ok()?
                                    });
                                let text =
                                    |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();

                                Some(Import {
                                    name: text(name),
                                    version: version.and_then(|version| {
                                        Some(Version {
                                            library: text(version.file()?),
                                            name: text(version.name()),
                                        })
                                    }),
                                })
                            });
                            import.map_or(Word::Unknown, Word::Import)
                        }
                        _ => Word::Unknown,
                    };
                    found.push((relocation.r_offset(LE), Relocation { size, word }));
                }
            }
            _ => {}
        }
    }

    Relocations::new(found)
}

fn functions<'data>(
    sections: &SectionTable<'data, Header>,
    data: &'data [u8],
    ranges: &mut BTreeSet<(u64, u64)>,
) -> Result<BTreeMap<u64, Function>, ImageError> {
    let symbols = sections.symbols(LE, data, elf::SHT_SYMTAB)?;
    let mut found = BTreeMap::new();
    for symbol in symbols.iter() {
        if symbol.st_type() == elf::STT_FUNC && !symbol.is_undefined(LE) {
            if symbol.st_size(LE) > 0 {
                let start = symbol.st_value(LE);
                ranges.insert((start, start.saturating_add(symbol.st_size(LE))));
            }
            let name = String::from_utf8_lossy(symbol.name(LE, symbols.strings())?);
            found
                .entry(symbol.st_value(LE))
                .or_insert_with(|| Function {
                    name: format!("{:#}", demangle(&name)),
                    size: symbol.st_size(LE),
                });
        }
    }

    Ok(found)
}

/// Reads pairs of a function address and a frame size in unsigned LEB128
fn stack_records(mut bytes: &[u8]) -> Result<BTreeMap<u64, u64>, ImageError> {
    let invalid = || ImageError::Invalid("stack size record".into());
    let mut found = BTreeMap::new();
    while !bytes.is_empty() {
        let (address, rest) = bytes.split_first_chunk().ok_or_else(invalid)?;
        bytes = rest;
        let mut size = 0u64;
        for shift in (0..).step_by(7) {
            let (&byte, rest) = bytes.split_first().ok_or_else(invalid)?;
            bytes = rest;
            let digit = u64::from(byte & 0x7f);
            if shift > 63 || digit << shift >> shift != digit {
                return Err(invalid());
            }
            size |= digit << shift;
            if byte & 0x80 == 0 {
                break;
            }
        }
        // two functions can share one address, and the larger record is the stricter comparison
        let record = found.entry(u64::from_le_bytes(*address)).or_insert(size);
        *record = size.max(*record);
    }

    Ok(found)
}

/// Reads pairs of a table address and its number of entries
fn jump_tables(bytes: &[u8]) -> Result<BTreeMap<u64, u64>, ImageError> {
    let invalid = || ImageError::Invalid("jump table record".into());
    let (words, []) = bytes.as_chunks::<8>() else {
        return Err(invalid());
    };
    let (records, []) = words.as_chunks::<2>() else {
        return Err(invalid());
    };
    let mut found = BTreeMap::new();
    for &[address, count] in records {
        let (address, count) = (u64::from_le_bytes(address), u64::from_le_bytes(count));
        // the linker keeps the records of functions that it removed, without an address
        if address == 0 {
            continue;
        }
        match found.entry(address) {
            Entry::Vacant(entry) => {
                entry.insert(count);
            }
            Entry::Occupied(entry) if *entry.get() == count => {}
            Entry::Occupied(_) => return Err(invalid()),
        }
    }

    Ok(found)
}

#[cfg(test)]
pub(super) mod test_support {
    use super::{Image, Segment};

    pub fn framed(bytes: &[u8], frames: impl IntoIterator<Item = (u64, u64)>) -> Image<'_> {
        let mut image = executable(bytes);
        for record in frames {
            image.frames.insert(record.0, record.1);
            image.ranges.insert(record);
        }
        image
    }

    pub fn executable(bytes: &[u8]) -> Image<'_> {
        Image {
            is_fixed: true,
            segments: vec![Segment {
                address: 0,
                bytes,
                size: bytes.len() as u64,
                is_writable: false,
                is_executable: true,
            }],
            protected: 0..0,
            relocations: Default::default(),
            callbacks: Default::default(),
            functions: Default::default(),
            frames: Default::default(),
            ranges: Default::default(),
            stack_records: Default::default(),
            jump_tables: Default::default(),
            entries: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, process::Command};

    use object::{Object, ObjectSymbol};

    use super::{Image, ImageError, Relocation, Relocations, Word};

    fn unknown(size: u64) -> Relocation {
        Relocation {
            size,
            word: Word::Unknown,
        }
    }

    #[test]
    fn relocations_cover_all_their_bytes() {
        let found = Relocations::new([(64, unknown(16)), (80, unknown(8))]).unwrap();
        // fields next to each other do not overlap
        Relocations::new([(64, unknown(4)), (68, unknown(4))]).unwrap();
        for (address, size, expected) in [
            (56, 8, None),
            (57, 8, Some(64)),
            (72, 8, Some(64)),
            (79, 1, Some(64)),
            (80, 1, Some(80)),
            (72, 16, Some(80)),
            (88, 8, None),
        ] {
            assert_eq!(found.within(address, size), expected, "{address} {size}");
        }
        assert!(matches!(
            Relocations::new([(64, unknown(16)), (72, unknown(8))]),
            Err(ImageError::Invalid(_))
        ));
    }

    /// The loader copies this constant of the C library, whose last byte is one, into the program
    #[test]
    fn copied_constant_is_not_read_from_the_file() {
        let directory = std::env::temp_dir().join(format!("bloodlust-copy-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let (source, program) = (directory.join("copy.c"), directory.join("copy"));
        fs::write(
            &source,
            "extern const unsigned char in6addr_loopback[16];\n\
             int main(void) { return in6addr_loopback[15] != 1; }\n",
        )
        .unwrap();
        // this linker reserves the bytes in the file, where they are zero
        let output = Command::new("cc")
            .args([
                "-O1",
                "-fno-pic",
                "-no-pie",
                "-fuse-ld=bfd",
                "-Wl,-z,relro",
                "-o",
            ])
            .args([&program, &source])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(Command::new(&program).status().unwrap().success());
        let bytes = fs::read(&program).unwrap();
        fs::remove_dir_all(&directory).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let copy = file
            .dynamic_symbols()
            .find(|symbol| symbol.name() == Ok("in6addr_loopback"))
            .unwrap()
            .address();

        let image = Image::parse(&bytes).unwrap();
        assert_eq!(image.initial(copy, 16), Some(&[0; 16][..]));
        assert_eq!(image.constant(copy, 8), Some(Word::Unknown));
        assert_eq!(image.constant(copy + 8, 8), None);
        assert_eq!(image.constant(copy + 15, 1), None);
    }
}
