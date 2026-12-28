//! What is known about one register or stack slot

use iced_x86::Register;

/// Largest set of numbers that is followed one by one, which also limits jump tables
pub const MAX_KNOWN: usize = 1024;

/// Alignment of the stack pointer at each call, promised by the System V ABI
const CALL_ALIGNMENT: i64 = 16;

/// The stack pointer points to the return address on entry, eight bytes below an aligned address
const ENTRY_RESIDUE: i64 = 8;

/// Offsets beyond this are no stack that a thread can have
const MAX_OFFSET: i64 = 1 << 40;

/// Address that a stack offset starts from
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Base {
    /// Stack pointer on entry, where the return address is
    Entry,
    /// The entry address plus `from`, rounded down to a multiple of `align`
    ///
    /// Both numbers decide the address completely, so two equal values are the same address
    Aligned { from: i64, align: i64 },
}

/// Exact address in the stack of the followed function
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StackAddress {
    pub base: Base,
    pub offset: i64,
}

impl StackAddress {
    /// Stack pointer on entry
    pub const ENTRY: Self = Self {
        base: Base::Entry,
        offset: 0,
    };

    /// Moves the address, unless the result is far outside of any stack
    pub fn add(self, bytes: i64) -> Option<Self> {
        let offset = self.offset.checked_add(bytes)?;
        // the absolute value of the smallest number does not exist
        (-MAX_OFFSET..=MAX_OFFSET)
            .contains(&offset)
            .then_some(Self { offset, ..self })
    }

    /// Rounds down to a power of two
    pub fn align_down(self, align: i64) -> Option<Self> {
        match self.base {
            Base::Entry if align <= CALL_ALIGNMENT => {
                self.add(-(ENTRY_RESIDUE + self.offset).rem_euclid(align))
            }
            Base::Entry => Some(Self {
                base: Base::Aligned {
                    from: self.offset,
                    align,
                },
                offset: 0,
            }),
            Base::Aligned { align: known, .. } if align <= known => {
                self.add(-self.offset.rem_euclid(align))
            }
            Base::Aligned { .. } => None,
        }
    }

    /// Lowest and highest possible offset from the entry address
    pub fn bounds(self) -> (i64, i64) {
        match self.base {
            Base::Entry => (self.offset, self.offset),
            Base::Aligned { from, align } => {
                // the rounding removes this remainder and any number of 16 byte steps below `align`
                let least = (ENTRY_RESIDUE + from).rem_euclid(CALL_ALIGNMENT);
                let most = align - CALL_ALIGNMENT + least;
                (from - most + self.offset, from - least + self.offset)
            }
        }
    }

    /// Most bytes that can lie between this address and the entry address, zero above it
    pub fn depth(self) -> u64 {
        u64::try_from(-self.bounds().0).unwrap_or(0)
    }

    /// Whether a call from here gives the callee the alignment that it relies on
    pub fn is_call_aligned(self) -> bool {
        match self.base {
            Base::Entry => (ENTRY_RESIDUE + self.offset).rem_euclid(CALL_ALIGNMENT) == 0,
            Base::Aligned { .. } => self.offset.rem_euclid(CALL_ALIGNMENT) == 0,
        }
    }
}

/// Place that holds a value
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    /// General-purpose register by its number
    Register(usize),
    /// Bytes at a stack address
    Slot(StackAddress),
}

/// The instruction and place that first held an otherwise unknown number
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    /// Address of the instruction, or of the block where two paths meet. Zero stands for the entry
    pub address: u64,
    pub place: Place,
}

/// Low bits of an unknown number, so that a comparison of one copy says something about the others
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Symbol {
    pub origin: Origin,
    pub bits: u32,
    /// Whether the number can be the address of local storage, or a part of one
    pub is_local: bool,
}

/// Knowledge about 64 bits
///
/// Two equal values can still be two different numbers, see [`Value::is_one_number`]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// One of these numbers in ascending order, at least one, and the same ones in every run
    Known(Vec<u64>),
    /// One of these addresses in the file in ascending order, at least one, as the linker laid it out
    ///
    /// The loader can move the whole file. The program then sees other numbers, and only the
    /// distance between two of them is known
    Image(Vec<u64>),
    /// Exact address of local storage
    Stack(StackAddress),
    /// What this register held on entry
    Saved(Register),
    /// Unknown number with a name
    Symbol(Symbol),
    /// Unknown number without the address of local storage and without a known origin
    Opaque,
    /// Anything, possibly an address of local storage
    Local,
}

impl Value {
    pub fn number(value: u64) -> Self {
        Self::Known(vec![value])
    }

    /// Collects a set, or gives up on it
    pub fn known(values: impl IntoIterator<Item = u64>) -> Self {
        set(values).map_or(Self::Opaque, Self::Known)
    }

    /// Collects a set of addresses in the file, or gives up on it
    pub fn image(addresses: impl IntoIterator<Item = u64>) -> Self {
        set(addresses).map_or(Self::Opaque, Self::Image)
    }

    /// Combines two sets of the same kind, unless the result is too large
    pub fn union(&self, other: &Self) -> Option<Self> {
        let (left, right, kind): (_, _, fn(_) -> _) = match (self, other) {
            (Self::Known(left), Self::Known(right)) => (left, right, Self::Known),
            (Self::Image(left), Self::Image(right)) => (left, right, Self::Image),
            _ => return None,
        };

        set(left.iter().chain(right).copied()).map(kind)
    }

    pub fn single(&self) -> Option<u64> {
        match self {
            Self::Known(values) if values.len() == 1 => Some(values[0]),
            _ => None,
        }
    }

    /// Whether every place with this value holds the same number at any one time
    ///
    /// Two places with one set can hold different members of it
    pub fn is_one_number(&self) -> bool {
        match self {
            Self::Known(values) | Self::Image(values) => values.len() == 1,
            Self::Stack(_) | Self::Saved(_) | Self::Symbol(_) => true,
            Self::Opaque | Self::Local => false,
        }
    }

    /// Whether the value can be the address of local storage
    pub fn is_local(&self) -> bool {
        match self {
            Self::Stack(_) | Self::Local => true,
            Self::Symbol(symbol) => symbol.is_local,
            Self::Known(_) | Self::Image(_) | Self::Saved(_) | Self::Opaque => false,
        }
    }

    /// Unknown number that is an address of local storage at most when `is_local` is set
    pub fn unknown(is_local: bool) -> Self {
        if is_local { Self::Local } else { Self::Opaque }
    }

    /// Zero-extends the low bits
    pub fn narrow(self, bits: u32) -> Self {
        if bits >= 64 {
            return self;
        }
        match self {
            Self::Known(values) => Self::known(values.into_iter().map(|value| value & mask(bits))),
            Self::Symbol(symbol) => Self::Symbol(Symbol {
                bits: symbol.bits.min(bits),
                ..symbol
            }),
            Self::Stack(_) | Self::Local => Self::Local,
            Self::Image(_) | Self::Saved(_) | Self::Opaque => Self::Opaque,
        }
    }

    /// Adds two values and wraps around like the processor
    pub fn add(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Known(left), Self::Known(right)) => {
                Self::known(pairs(left, right, u64::wrapping_add))
            }
            (Self::Image(addresses), Self::Known(bytes))
            | (Self::Known(bytes), Self::Image(addresses)) => {
                Self::image(pairs(addresses, bytes, u64::wrapping_add))
            }
            (Self::Stack(address), other) | (other, Self::Stack(address)) => other
                .single()
                .and_then(|bytes| address.add(bytes as i64))
                .map_or(Self::Local, Self::Stack),
            _ => Self::unknown(self.is_local() || other.is_local()),
        }
    }

    /// Subtracts like the processor
    pub fn sub(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Stack(left), Self::Stack(right)) if left.base == right.base => {
                Self::number(left.offset.wrapping_sub(right.offset) as u64)
            }
            // the loader moves both by the same distance
            (Self::Image(left), Self::Image(right)) => {
                Self::known(pairs(left, right, u64::wrapping_sub))
            }
            (_, Self::Known(values)) => self.add(&Self::known(
                values.iter().map(|value| value.wrapping_neg()),
            )),
            _ => Self::unknown(self.is_local() || other.is_local()),
        }
    }
}

/// Sorts a set of allowed size
fn set(values: impl IntoIterator<Item = u64>) -> Option<Vec<u64>> {
    let mut values = values.into_iter().collect::<Vec<_>>();
    values.sort_unstable();
    values.dedup();

    (1..=MAX_KNOWN).contains(&values.len()).then_some(values)
}

/// Calculates every combination, or nothing when these are too many
fn pairs(left: &[u64], right: &[u64], calculate: fn(u64, u64) -> u64) -> Vec<u64> {
    if left.len().saturating_mul(right.len()) > MAX_KNOWN {
        return Vec::new();
    }

    left.iter()
        .flat_map(|&left| right.iter().map(move |&right| calculate(left, right)))
        .collect()
}

/// Largest number with this many bits
pub fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1 << bits) - 1
    }
}
