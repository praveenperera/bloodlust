//! Registers, stack slots and comparisons at one point of a function

use std::collections::BTreeMap;

use iced_x86::Register;

use super::value::{Origin, Place, StackAddress, Symbol, Value, mask};

/// Number of the stack pointer among the general-purpose registers
pub const RSP: usize = 4;

/// Registers that a function has to give back unchanged under the System V ABI
pub const CALLEE_SAVED: [Register; 6] = [
    Register::RBX,
    Register::RBP,
    Register::R12,
    Register::R13,
    Register::R14,
    Register::R15,
];

/// Smallest and largest possible number
pub type Limits = (u64, u64);

/// Tracked bytes in the stack
#[derive(Debug, Clone, PartialEq, Eq)]
struct Slot {
    size: u32,
    value: Value,
}

/// Operands of the last comparison, valid until an instruction changes the flags
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    pub left: Value,
    pub right: Value,
}

/// Relation between the operands of a comparison, read as unsigned numbers
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Equal,
    NotEqual,
    Below,
    BelowOrEqual,
    Above,
    AboveOrEqual,
}

/// Write that would replace the return address
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReturnAddressChanged;

/// Everything that is known before an instruction runs
///
/// Several machine states fit one `State`. A fact is only kept when it holds in all of them
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    registers: [Value; 16],
    slots: BTreeMap<StackAddress, Slot>,
    /// Limits of symbols, where a missing entry means that only the width limits the number
    limits: BTreeMap<Symbol, Limits>,
    pub comparison: Option<Comparison>,
    /// Whether an address of local storage went to a place that is not tracked
    leaked: bool,
    /// Whether other code may know an address of local storage
    is_exposed: bool,
}

impl State {
    /// State on entry, when a caller has followed the ABI
    pub fn entry() -> Self {
        let registers = std::array::from_fn(|number| {
            let register = Register::RAX + number as u32;
            if number == RSP {
                Value::Stack(StackAddress::ENTRY)
            } else if CALLEE_SAVED.contains(&register) {
                Value::Saved(register)
            } else {
                Value::Symbol(Symbol {
                    origin: Origin {
                        address: 0,
                        place: Place::Register(number),
                    },
                    bits: 64,
                    is_local: false,
                })
            }
        });

        Self {
            registers,
            slots: BTreeMap::new(),
            limits: BTreeMap::new(),
            comparison: None,
            leaked: false,
            is_exposed: false,
        }
    }

    pub fn stack_pointer(&self) -> Option<StackAddress> {
        match self.registers[RSP] {
            Value::Stack(address) => Some(address),
            _ => None,
        }
    }

    pub fn set_stack_pointer(&mut self, address: StackAddress) {
        self.registers[RSP] = Value::Stack(address);
    }

    /// Value of a missing or changed place, which can only be local after an address leaked
    pub fn unknown(&self) -> Value {
        Value::unknown(self.leaked)
    }

    /// Value of bytes that are read through an address without an exact place in the stack
    pub fn hidden(&self, address: &Value) -> Value {
        let can_reach = self.is_exposed || address.is_local();
        if can_reach && self.slots.values().any(|slot| slot.value.is_local()) {
            Value::Local
        } else {
            self.unknown()
        }
    }

    /// Whether an address of local storage can be in these bytes, up to the entry without a size
    pub fn is_local_within(&self, address: StackAddress, size: Option<u32>) -> bool {
        self.leaked
            || self
                .overlapping(address, size)
                .any(|slot| self.slots[&slot].value.is_local())
    }

    pub fn leaked(&self) -> bool {
        self.leaked
    }

    /// Records that an address of local storage is somewhere else now
    pub fn leak(&mut self) {
        self.leaked = true;
        for slot in self.slots.values_mut() {
            if slot.value.is_local() {
                slot.value = Value::Local;
            }
        }
    }

    /// Reads a general-purpose register, zero-extended to 64 bits
    pub fn register(&self, register: Register) -> Value {
        let full = &self.registers[register.full_register().number()];
        match register {
            Register::AH | Register::BH | Register::CH | Register::DH => {
                Value::unknown(full.is_local())
            }
            _ => full.clone().narrow(register.size() as u32 * 8),
        }
    }

    /// Writes a general-purpose register other than the stack pointer
    ///
    /// `value` is zero-extended, and `limits` describe it when it has no tracked origin
    pub fn set_register(
        &mut self,
        address: u64,
        register: Register,
        value: Value,
        limits: Option<Limits>,
    ) {
        let number = register.full_register().number();
        let place = Place::Register(number);
        let bits = register.size() as u32 * 8;
        let value = if bits >= 32 {
            self.define(address, place, value.narrow(bits), bits, limits)
        } else {
            // the upper bits stay, so only the written part of the new number has limits
            let low = match register {
                Register::AH | Register::BH | Register::CH | Register::DH => None,
                _ => Some(self.limits(&value.clone().narrow(bits)))
                    .filter(|&(_, high)| high <= mask(bits))
                    .or(limits),
            };
            let origin = Origin { address, place };
            let symbol = Symbol {
                origin,
                bits: 64,
                is_local: value.is_local() || self.registers[number].is_local(),
            };
            self.forget(origin);
            if let Some(low) = low {
                self.limit(Symbol { bits, ..symbol }, low);
            }
            Value::Symbol(symbol)
        };
        self.registers[number] = value;
    }

    /// Gives an unknown number an identity at the place that is about to hold it
    fn define(
        &mut self,
        address: u64,
        place: Place,
        value: Value,
        bits: u32,
        limits: Option<Limits>,
    ) -> Value {
        if !matches!(value, Value::Opaque | Value::Local) {
            return value;
        }
        let symbol = Symbol {
            origin: Origin { address, place },
            bits,
            is_local: value.is_local(),
        };
        self.forget(symbol.origin);
        if let Some(limits) = limits {
            self.limit(symbol, limits);
        }

        Value::Symbol(symbol)
    }

    /// Drops an identity, because the same instruction can run again with another number
    fn forget(&mut self, origin: Origin) {
        let forget = |value: &mut Value| {
            if matches!(value, Value::Symbol(symbol) if symbol.origin == origin) {
                *value = Value::unknown(value.is_local());
            }
        };
        self.registers.iter_mut().for_each(forget);
        self.slots
            .values_mut()
            .map(|slot| &mut slot.value)
            .for_each(forget);
        if let Some(comparison) = &mut self.comparison {
            forget(&mut comparison.left);
            forget(&mut comparison.right);
        }
        self.limits.retain(|symbol, _| symbol.origin != origin);
    }

    fn limit(&mut self, symbol: Symbol, limits: Limits) {
        if limits != (0, mask(symbol.bits)) {
            self.limits.insert(symbol, limits);
        }
    }

    /// Smallest and largest possible number of a value
    pub fn limits(&self, value: &Value) -> Limits {
        match value {
            Value::Known(values) => (values[0], values[values.len() - 1]),
            Value::Symbol(symbol) => {
                let widest = mask(symbol.bits);
                (symbol.bits..=64)
                    .filter_map(|bits| self.limits.get(&Symbol { bits, ..*symbol }))
                    .copied()
                    // limits of more bits only hold for fewer when the rest is zero
                    .find(|&(_, high)| high <= widest)
                    .unwrap_or((0, widest))
            }
            // the loader decides the number behind an address in the file
            Value::Image(_) | Value::Stack(_) | Value::Saved(_) | Value::Opaque | Value::Local => {
                (0, u64::MAX)
            }
        }
    }

    /// Reads up to eight bytes of the stack
    pub fn load(&self, address: StackAddress, size: u32) -> Value {
        match self.slots.get(&address) {
            Some(slot) if slot.size == size => slot.value.clone(),
            Some(slot) if slot.size > size => slot.value.clone().narrow(size * 8),
            _ if self.is_local_within(address, Some(size)) => Value::Local,
            _ => self.unknown(),
        }
    }

    /// Finds the tracked bytes that a write can change, where no size means everything above
    fn overlapping(
        &self,
        address: StackAddress,
        size: Option<u32>,
    ) -> impl Iterator<Item = StackAddress> + '_ {
        let size = size.map_or(i64::MAX / 2, i64::from);
        self.slots
            .iter()
            .filter(move |(slot, content)| {
                // the same base compares exactly, another one only by its limits
                let ((low, high), (slot_low, slot_high)) = if slot.base == address.base {
                    let (offset, slot) = (address.offset, slot.offset);
                    ((offset, offset), (slot, slot))
                } else {
                    (address.bounds(), slot.bounds())
                };
                slot_low < high.saturating_add(size) && low < slot_high + i64::from(content.size)
            })
            .map(|(slot, _)| *slot)
    }

    /// Writes to an exact stack address, where a value is given only for up to eight bytes
    pub fn store(
        &mut self,
        instruction: u64,
        address: StackAddress,
        size: Option<u32>,
        value: Option<Value>,
    ) -> Result<(), ReturnAddressChanged> {
        let (low, high) = address.bounds();
        let end = size.map_or(i64::MAX, |size| high.saturating_add(i64::from(size)));
        if low < 8 && end > 0 {
            return Err(ReturnAddressChanged);
        }
        let changed = self.overlapping(address, size).collect::<Vec<_>>();
        for slot in changed {
            let content = self.slots.remove(&slot).expect("a tracked slot");
            let is_replaced = slot.base == address.base
                && address.offset <= slot.offset
                && size.is_some_and(|size| {
                    slot.offset + i64::from(content.size) <= address.offset + i64::from(size)
                });
            // a part of an address is left behind
            if !is_replaced && content.value.is_local() {
                self.leak();
            }
        }
        if let (Some(size), Some(value)) = (size, value) {
            let value = self.define(instruction, Place::Slot(address), value, size * 8, None);
            self.slots.insert(address, Slot { size, value });
        }

        Ok(())
    }

    /// Writes through a pointer whose target is not known exactly
    ///
    /// Valid Rust pointers cannot reach what the compiler saved for itself, so the registers of the
    /// caller stay
    pub fn store_elsewhere(&mut self, value: &Value, may_be_local: bool) {
        if value.is_local() {
            self.leak();
        }
        if may_be_local || self.is_exposed || self.leaked {
            self.forget_numbers();
        } else {
            // a caller's pointer may name storage above the return address
            self.slots.retain(|address, slot| {
                address.bounds().1 < 0
                    || slot.value.is_local()
                    || matches!(slot.value, Value::Saved(_))
            });
        }
    }

    fn forget_numbers(&mut self) {
        self.slots
            .retain(|_, slot| matches!(slot.value, Value::Saved(_)) || slot.value.is_local());
        for slot in self.slots.values_mut() {
            if slot.value.is_local() {
                slot.value = Value::Local;
            }
        }
    }

    /// Applies what any function can change that follows the ABI
    pub fn call(&mut self, address: u64, preserved: impl Fn(Register) -> bool) {
        self.forget_numbers();
        self.call_registers_only(address, preserved);
    }

    /// Applies a call whose body cannot read or write memory
    pub fn call_registers_only(&mut self, address: u64, preserved: impl Fn(Register) -> bool) {
        for number in (0..16).filter(|&number| number != RSP) {
            let register = Register::RAX + number as u32;
            if CALLEE_SAVED.contains(&register) && preserved(register) {
                continue;
            }
            // a callee knows no address of storage that ends with the call
            self.registers[number] = Value::Opaque;
            self.set_register(address, register, Value::Opaque, None);
        }
        self.comparison = None;
        self.is_exposed = true;
        if let Some(stack_pointer) = self.stack_pointer() {
            let floor = stack_pointer.bounds().1;
            self.slots.retain(|slot, _| {
                if slot.base == stack_pointer.base {
                    slot.offset >= stack_pointer.offset
                } else {
                    slot.bounds().0 >= floor
                }
            });
        }
    }

    /// Whether a register holds what it held on entry
    pub fn is_restored(&self, register: Register) -> bool {
        self.registers[register.number()] == Value::Saved(register)
    }

    /// Adds the result of the last comparison, or returns nothing when it cannot have this result
    pub fn assume(mut self, relation: Relation) -> Option<Self> {
        let Some(Comparison { left, right }) = self.comparison.clone() else {
            return Some(self);
        };
        if let (Value::Stack(left), Value::Stack(right)) = (&left, &right)
            && left.base == right.base
        {
            let holds = match relation {
                Relation::Equal => left.offset == right.offset,
                Relation::NotEqual => left.offset != right.offset,
                Relation::Below => left.offset < right.offset,
                Relation::BelowOrEqual => left.offset <= right.offset,
                Relation::Above => left.offset > right.offset,
                Relation::AboveOrEqual => left.offset >= right.offset,
            };
            return holds.then_some(self);
        }
        if let (Value::Image(left), Value::Image(right)) = (&left, &right) {
            let holds = match relation {
                Relation::Equal => left.iter().any(|address| right.contains(address)),
                Relation::NotEqual => left.len() > 1 || left != right,
                _ => true,
            };
            return holds.then_some(self);
        }
        let (low, high) = self.limits(&left);
        let (right_low, right_high) = self.limits(&right);
        let is_single = low == high && right_low == right_high;
        let (new, right_new) = match relation {
            Relation::Equal => {
                let both = (low.max(right_low), high.min(right_high));
                (both, both)
            }
            Relation::NotEqual if is_single && low == right_low => return None,
            Relation::NotEqual => ((low, high), (right_low, right_high)),
            Relation::Below => (
                (low, high.min(right_high.checked_sub(1)?)),
                (right_low.max(low.checked_add(1)?), right_high),
            ),
            Relation::BelowOrEqual => (
                (low, high.min(right_high)),
                (right_low.max(low), right_high),
            ),
            Relation::Above => (
                (low.max(right_low.checked_add(1)?), high),
                (right_low, right_high.min(high.checked_sub(1)?)),
            ),
            Relation::AboveOrEqual => (
                (low.max(right_low), high),
                (right_low, right_high.min(high)),
            ),
        };
        if new.0 > new.1 || right_new.0 > right_new.1 {
            return None;
        }
        for (value, limits) in [(left, new), (right, right_new)] {
            if let Value::Symbol(symbol) = value {
                self.limit(symbol, limits);
            }
        }

        Some(self)
    }

    /// Combines two states at the block where their paths meet
    ///
    /// With `give_up`, numbers that still differ lose their limits, so that a loop comes to an end
    pub fn join(&self, other: &Self, address: u64, give_up: bool) -> Self {
        let mut join = Join {
            left: self,
            right: other,
            address,
            give_up,
            names: Vec::new(),
            limits: BTreeMap::new(),
        };
        // equal pairs keep their names, so these have to be taken first
        let shared = self
            .slots
            .iter()
            .filter_map(|(address, left)| {
                let right = other.slots.get(address)?;
                (left.size == right.size).then_some((*address, left, right))
            })
            .collect::<Vec<_>>();
        let places = (0..16)
            .map(|number| {
                let place = Place::Register(number);
                (place, &self.registers[number], &other.registers[number], 64)
            })
            .chain(shared.iter().map(|&(address, left, right)| {
                (
                    Place::Slot(address),
                    &left.value,
                    &right.value,
                    left.size * 8,
                )
            }))
            .collect::<Vec<_>>();
        for (_, left, right, _) in &places {
            if let (Value::Symbol(left), Value::Symbol(right)) = (left, right)
                && left == right
            {
                join.keep(*left);
            }
        }

        let mut registers = self.registers.clone();
        let mut slots = BTreeMap::new();
        for (place, left, right, bits) in places {
            let value = join.value(place, left, right, bits);
            match place {
                Place::Register(number) => registers[number] = value,
                Place::Slot(address) => {
                    let size = bits / 8;
                    slots.insert(address, Slot { size, value });
                }
            }
        }
        let limits = join.limits;
        // a slot that only one path tracks can hold an address there
        let is_lost = |state: &Self| {
            state
                .slots
                .iter()
                .any(|(address, slot)| slot.value.is_local() && !slots.contains_key(address))
        };
        let leaked = self.leaked || other.leaked || is_lost(self) || is_lost(other);

        Self {
            registers,
            slots,
            limits,
            comparison: None,
            leaked,
            is_exposed: self.is_exposed || other.is_exposed,
        }
    }
}

struct Join<'a> {
    left: &'a State,
    right: &'a State,
    address: u64,
    give_up: bool,
    /// Name of each pair of values that is no longer the same on both paths
    names: Vec<(Value, Value, Symbol)>,
    limits: BTreeMap<Symbol, Limits>,
}

impl Join<'_> {
    /// Keeps a number that is the same on both paths
    fn keep(&mut self, symbol: Symbol) {
        // a comparison of the low half also limits a place that holds all bits
        let compared = self
            .left
            .limits
            .keys()
            .filter(|limited| limited.origin == symbol.origin)
            .copied();
        for symbol in compared.chain([symbol]).collect::<Vec<_>>() {
            let value = Value::Symbol(symbol);
            self.name(value.clone(), value, symbol);
        }
    }

    fn name(&mut self, left: Value, right: Value, symbol: Symbol) {
        let (low, high) = self.left.limits(&left);
        let (right_low, right_high) = self.right.limits(&right);
        let is_changed = (low, high) != (right_low, right_high);
        let limits = (low.min(right_low), high.max(right_high));
        if !(is_changed && self.give_up) && limits != (0, mask(symbol.bits)) {
            self.limits.insert(symbol, limits);
        }
        self.names.push((left, right, symbol));
    }

    fn value(&mut self, place: Place, left: &Value, right: &Value, bits: u32) -> Value {
        if left == right && !matches!(left, Value::Symbol(_)) {
            return left.clone();
        }
        let is_local = left.is_local() || right.is_local();
        if !self.give_up
            && let Some(both) = left.union(right)
        {
            return both;
        }
        let has_name = |value: &Value| {
            matches!(
                value,
                Value::Known(_) | Value::Image(_) | Value::Symbol(_) | Value::Stack(_)
            )
        };
        if !has_name(left) || !has_name(right) {
            return Value::unknown(is_local);
        }
        // another place with this pair only holds the same number when neither side has a choice
        if left.is_one_number()
            && right.is_one_number()
            && let Some((.., symbol)) = self
                .names
                .iter()
                .find(|(old_left, old_right, _)| old_left == left && old_right == right)
        {
            return Value::Symbol(*symbol);
        }
        let origin = Origin {
            address: self.address,
            place,
        };
        // another number can already have this name, from an earlier round of a loop
        if self
            .names
            .iter()
            .any(|(.., symbol)| symbol.origin == origin)
        {
            return Value::unknown(is_local);
        }
        let symbol = Symbol {
            origin,
            bits,
            is_local,
        };
        self.name(left.clone(), right.clone(), symbol);

        Value::Symbol(symbol)
    }
}
