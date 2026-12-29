//! Effect of one x86-64 instruction on what is known about the stack

use iced_x86::{
    Code, ConditionCode, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess,
    OpKind, Register, UsedMemory,
};

use super::{
    gap::GapReason,
    image::{Image, Import, Word},
    state::{Comparison, Limits, Relation, State},
    value::{MAX_KNOWN, StackAddress, Value, mask},
};

/// Bytes below the stack pointer that a function can use without moving it
const RED_ZONE: u64 = 128;

/// Where execution continues
#[derive(Debug)]
pub enum Flow {
    /// The following instruction
    Next(State),
    /// Somewhere else
    Leave(Exit),
}

/// Where execution continues after the last instruction of a straight piece of code
#[derive(Debug)]
pub enum Exit {
    /// One of these addresses, each with what holds there
    Jump(Vec<(u64, State)>),
    /// One of these functions, and then the following instruction
    Call(Vec<u64>, State),
    /// Code that this file does not show
    Outside(Outside),
    /// The caller
    Return(State),
    /// Nothing, because the processor refuses the instruction each time
    Stop,
}

/// Call or jump whose target is not in this file or not known
#[derive(Debug)]
pub struct Outside {
    /// Name that the loader looks up in other files, absent for a calculated target
    pub import: Option<Import>,
    /// Whether the target gets the address of the following instruction to return to
    pub is_call: bool,
    pub state: State,
}

impl Outside {
    /// Says why the target cannot be followed
    pub fn reason(&self) -> GapReason {
        match &self.import {
            Some(import) => GapReason::Import(import.name.clone()),
            None if self.is_call => GapReason::IndirectCall,
            None => GapReason::IndirectJump,
        }
    }
}

/// Follows single instructions and remembers how far they reach down
pub struct Machine<'image, 'data> {
    image: &'image Image<'data>,
    info: InstructionInfoFactory,
    /// Most bytes below the entry address that one instruction can use or reserve
    pub depth: u64,
    /// A leaf that uses only registers cannot change the caller's saved arguments
    pub uses_memory: bool,
}

/// Memory operand
struct Target {
    address: Value,
    /// Lowest address that the operand can have, which is exact more often
    lowest: Value,
    /// Number of bytes, absent when the instruction decides it while it runs
    size: Option<u32>,
}

/// Parts of an address, for explicit and implicit operands
struct Parts {
    segment: Register,
    base: Register,
    index: Register,
    scale: u32,
    displacement: u64,
}

/// Loaded number, or the name of what is defined in another file
enum Loaded {
    Value(Value),
    Import(Import),
}

impl<'image, 'data> Machine<'image, 'data> {
    pub fn new(image: &'image Image<'data>) -> Self {
        Self {
            image,
            info: InstructionInfoFactory::new(),
            depth: 0,
            uses_memory: false,
        }
    }

    /// Runs one instruction, with the address a conditional branch can fall through to
    pub fn run(
        &mut self,
        instruction: &Instruction,
        mut state: State,
        next: Option<u64>,
    ) -> Result<Flow, GapReason> {
        // the last three can reverse the direction of string instructions
        if instruction.is_privileged()
            || matches!(
                instruction.mnemonic(),
                Mnemonic::Enter | Mnemonic::Std | Mnemonic::Popf | Mnemonic::Popfq
            )
        {
            return Err(unsupported(instruction));
        }
        let exit = match instruction.flow_control() {
            FlowControl::Next => {
                self.plain(instruction, &mut state)?;
                self.reserve(&state)?;
                return Ok(Flow::Next(state));
            }
            FlowControl::UnconditionalBranch if instruction.is_jmp_short_or_near() => {
                Exit::Jump(vec![(instruction.near_branch_target(), state)])
            }
            FlowControl::ConditionalBranch if instruction.is_jcc_short_or_near() => {
                let target = instruction.near_branch_target();
                Exit::Jump(branch(instruction, target, next, state))
            }
            FlowControl::IndirectBranch if instruction.is_jmp_near_indirect() => {
                match self.targets(instruction, &state)? {
                    Ok(targets) => {
                        let states = targets.into_iter().map(|target| (target, state.clone()));
                        Exit::Jump(states.collect())
                    }
                    Err(import) => Exit::Outside(Outside {
                        import,
                        is_call: false,
                        state,
                    }),
                }
            }
            FlowControl::Call if instruction.is_call_near() => {
                Exit::Call(vec![instruction.near_branch_target()], state)
            }
            FlowControl::IndirectCall if instruction.is_call_near_indirect() => {
                match self.targets(instruction, &state)? {
                    Ok(targets) => Exit::Call(targets, state),
                    Err(import) => Exit::Outside(Outside {
                        import,
                        is_call: true,
                        state,
                    }),
                }
            }
            FlowControl::Return if instruction.code() == Code::Retnq => {
                if state.stack_pointer() != Some(StackAddress::ENTRY) {
                    return Err(GapReason::UnbalancedReturn);
                }
                Exit::Return(state)
            }
            // the processor refuses it again after a signal handler returns, unlike a breakpoint
            FlowControl::Exception => Exit::Stop,
            _ => return Err(unsupported(instruction)),
        };

        self.uses_memory |= matches!(exit, Exit::Call(..) | Exit::Outside(_));
        Ok(Flow::Leave(exit))
    }

    /// Counts the space up to the stack pointer, used or not
    fn reserve(&mut self, state: &State) -> Result<(), GapReason> {
        let address = state.stack_pointer().ok_or(GapReason::StackPointer)?;
        self.depth = self.depth.max(address.depth());

        Ok(())
    }

    /// Counts what one access can reach
    fn touch(&mut self, address: &Value, state: &State) -> Result<(), GapReason> {
        let depth = match address {
            Value::Stack(address) => address.depth(),
            // an object of this function lies above the stack pointer or in the red zone
            address if address.is_local() => {
                let stack_pointer = state.stack_pointer().ok_or(GapReason::StackPointer)?;
                stack_pointer.depth() + RED_ZONE
            }
            _ => return Ok(()),
        };
        self.depth = self.depth.max(depth);

        Ok(())
    }

    /// Finds all targets in this file, or at most the name that leads out of it
    fn targets(
        &mut self,
        instruction: &Instruction,
        state: &State,
    ) -> Result<Result<Vec<u64>, Option<Import>>, GapReason> {
        let loaded = if instruction.op0_kind() == OpKind::Memory {
            let target = self.memory(instruction, state);
            self.touch(&target.lowest, state)?;
            self.load(&target, state)
        } else {
            Loaded::Value(state.register(instruction.op0_register()))
        };

        Ok(match loaded {
            Loaded::Value(value) => self.image.places(&value).map(<[_]>::to_vec).ok_or(None),
            Loaded::Import(import) => Err(Some(import)),
        })
    }

    /// Calculates the address of the explicit memory operand
    fn memory(&self, instruction: &Instruction, state: &State) -> Target {
        // `lea` only calculates, so a segment has no effect
        let segment = match instruction.mnemonic() {
            Mnemonic::Lea => Register::None,
            _ => instruction.segment_prefix(),
        };
        let parts = Parts {
            segment,
            base: instruction.memory_base(),
            index: instruction.memory_index(),
            scale: instruction.memory_index_scale(),
            displacement: instruction.memory_displacement64(),
        };

        self.target(&parts, instruction.memory_size().size(), state)
    }

    /// Calculates the address of any memory that an instruction uses
    fn used(&self, instruction: &Instruction, memory: &UsedMemory, state: &State) -> Target {
        // the list leaves out the instruction pointer, which makes its operand look like a number
        let is_relative = instruction.is_ip_rel_memory_operand()
            && memory.base() == Register::None
            && memory.index() == Register::None;
        let base = if is_relative {
            instruction.memory_base()
        } else {
            memory.base()
        };
        let parts = Parts {
            segment: memory.segment(),
            base,
            index: memory.index(),
            scale: memory.scale(),
            displacement: memory.displacement(),
        };
        let mut target = self.target(&parts, memory.memory_size().size(), state);
        // string instructions use up to this many of the listed element
        if instruction.has_rep_prefix() || instruction.has_repne_prefix() {
            let element = instruction.memory_size().size() as u32;
            target.size = state
                .register(Register::RCX)
                .single()
                .and_then(|count| u32::try_from(count).ok()?.checked_mul(element))
                .filter(|&size| size != 0);
        }
        // a register operand can select a bit far below the address
        let selects_bit = matches!(
            instruction.mnemonic(),
            Mnemonic::Bt | Mnemonic::Btc | Mnemonic::Btr | Mnemonic::Bts
        ) && instruction.op1_kind() == OpKind::Register;
        let is_local = |register| state.register(register).is_local();
        if selects_bit && (target.address.is_local() || is_local(instruction.op1_register())) {
            target.address = Value::Local;
            target.lowest = Value::Local;
        }

        target
    }

    fn target(&self, parts: &Parts, size: usize, state: &State) -> Target {
        let address = self.address(parts, state);
        let mut lowest = address.clone();
        // without a wrap around the smallest index gives the lowest address
        if address.is_local()
            && !matches!(address, Value::Stack(_))
            && !is_thread_relative(parts.segment)
            && parts.base.is_gpr64()
            && parts.index.is_gpr64()
            // the index can also be the address, and its limits then say nothing about the depth
            && !state.register(parts.index).is_local()
        {
            let (low, high) = state.limits(&state.register(parts.index));
            let scale = u64::from(parts.scale);
            if high.checked_mul(scale).is_some_and(|high| high >> 48 == 0) {
                lowest = state
                    .register(parts.base)
                    .add(&Value::number(parts.displacement))
                    .add(&Value::number(low * scale));
            }
        }

        Target {
            address,
            lowest,
            size: u32::try_from(size).ok().filter(|&size| size != 0),
        }
    }

    fn address(&self, parts: &Parts, state: &State) -> Value {
        // the thread has its own base, but the rest can be the distance from it to the stack
        if is_thread_relative(parts.segment) {
            let is_local = |register: Register| match register {
                Register::None => false,
                register if register.is_gpr() => state.register(register).is_local(),
                _ => state.leaked(),
            };
            return Value::unknown(is_local(parts.base) || is_local(parts.index));
        }
        // iced already added the instruction pointer to the displacement
        let mut address = match parts.base {
            Register::RIP | Register::EIP => self.image.addresses([parts.displacement]),
            _ => Value::number(parts.displacement),
        };
        if parts.base.is_gpr() {
            address = address.add(&state.register(parts.base));
        }
        // the result wraps around at the width of the registers
        let is_half = |register: Register| register.is_gpr32() || register == Register::EIP;
        let bits = if is_half(parts.base) || is_half(parts.index) {
            32
        } else {
            64
        };
        if parts.index == Register::None {
            return address.narrow(bits);
        }
        if !parts.index.is_gpr() {
            // a vector of indexes, which can also hold addresses
            return Value::unknown(address.is_local() || state.leaked());
        }
        let index = state.register(parts.index);
        let address = match address {
            Value::Known(_) | Value::Image(_) if address.is_one_number() => {
                self.element(&address, &index, parts.scale, state)
            }
            _ => address.add(&scaled(&index, parts.scale)),
        };

        address.narrow(bits)
    }

    /// Lists the addresses in a constant table that an index can select
    fn element(&self, start: &Value, index: &Value, scale: u32, state: &State) -> Value {
        if matches!(index, Value::Known(_) | Value::Image(_)) {
            return start.add(&scaled(index, scale));
        }
        let (low, mut high) = state.limits(index);
        let table = self.image.places(start).and_then(<[_]>::first);
        if let Some(count) = table.and_then(|&table| self.image.jump_table(table)) {
            // a larger index means that the program already has undefined behavior
            high = high.min(count.saturating_sub(1));
        }
        if low > high || high - low >= MAX_KNOWN as u64 {
            return Value::unknown(index.is_local());
        }

        let addresses = start.add(&scaled(&Value::known(low..=high), scale));
        // no stack lies in protected memory, but a static can hold one
        let is_protected = || {
            let places = self.image.places(&addresses);
            places.is_some_and(|places| places.iter().all(|&place| self.image.is_protected(place)))
        };
        if index.is_local() && !is_protected() {
            return Value::Local;
        }

        addresses
    }

    /// Reads up to eight bytes, zero-extended
    fn load(&self, target: &Target, state: &State) -> Loaded {
        let Some(size) = target.size.filter(|&size| size <= 8) else {
            return Loaded::Value(state.hidden(&target.address));
        };
        if let Value::Stack(address) = target.address {
            return Loaded::Value(state.load(address, size));
        }
        let Some(places) = self.image.places(&target.address) else {
            return Loaded::Value(state.hidden(&target.address));
        };
        // a name leads out of this file only when no other place can be read
        if let &[place] = places
            && let Some(Word::Import(import)) = self.image.constant(place, size as usize)
        {
            return Loaded::Import(import);
        }
        let mut numbers = Vec::new();
        let mut addresses = Vec::new();
        for &place in places {
            match self.image.constant(place, size as usize) {
                Some(Word::Number(number)) => numbers.push(number),
                Some(Word::Address(address)) => addresses.push(address),
                Some(Word::Import(_) | Word::Unknown) | None => {
                    return Loaded::Value(state.hidden(&target.address));
                }
            }
        }
        let value = match (numbers.is_empty(), addresses.is_empty()) {
            (false, true) => Value::known(numbers),
            (true, false) => self.image.addresses(addresses),
            // no value covers a table with both kinds
            _ => Value::Opaque,
        };

        Loaded::Value(value)
    }

    /// Reads a register, number or memory operand, zero-extended
    fn operand(&self, instruction: &Instruction, index: u32, state: &State) -> Value {
        match instruction.op_kind(index) {
            OpKind::Register if instruction.op_register(index).is_gpr() => {
                state.register(instruction.op_register(index))
            }
            OpKind::Register => state.unknown(),
            OpKind::Memory => match self.load(&self.memory(instruction, state), state) {
                Loaded::Value(value) => value,
                Loaded::Import(_) => Value::Opaque,
            },
            _ => instruction
                .try_immediate(index)
                .map_or(Value::Opaque, |number| {
                    Value::number(number & mask(width(instruction)))
                }),
        }
    }

    /// Runs an instruction that is followed by the next one
    fn plain(&mut self, instruction: &Instruction, state: &mut State) -> Result<(), GapReason> {
        let used = self.info.info(instruction).used_memory().to_vec();
        self.uses_memory |= !used.is_empty();
        let is_stack = instruction.is_stack_instruction();
        if !is_stack {
            for memory in used
                .iter()
                .filter(|memory| reads(memory.access()) || writes(memory.access()))
            {
                let target = self.used(instruction, memory, state);
                self.touch(&target.lowest, state)?;
            }
        }
        match instruction.mnemonic() {
            Mnemonic::Push => return self.push(instruction, state),
            Mnemonic::Pop => return self.pop(instruction, state),
            Mnemonic::Leave if instruction.code() == Code::Leaveq => {
                let Value::Stack(frame) = state.register(Register::RBP) else {
                    return Err(GapReason::StackPointer);
                };
                // the stack pointer never stops at the bytes that are taken from the frame
                self.touch(&Value::Stack(frame), state)?;
                let saved = state.load(frame, 8);
                state.set_register(instruction.ip(), Register::RBP, saved, None);
                state.set_stack_pointer(frame.add(8).ok_or(GapReason::StackPointer)?);
                return Ok(());
            }
            _ if is_stack => return Err(unsupported(instruction)),
            _ => {}
        }

        let result = self.result(instruction, state);
        match result {
            Some((value, limits)) => {
                self.compare(instruction, state);
                self.write(instruction, state, value, limits)
            }
            None => {
                self.compare(instruction, state);
                self.unmodeled(instruction, &used, state)
            }
        }
    }

    /// Calculates the first operand after the instruction, for the instructions that matter
    fn result(&self, instruction: &Instruction, state: &State) -> Option<(Value, Option<Limits>)> {
        if instruction.op_count() == 0 && instruction.mnemonic() != Mnemonic::Cdqe {
            return None;
        }
        let bits = width(instruction);
        let operand = |index| self.operand(instruction, index, state);
        let plain = |value| Some((value, None));
        let is_general = |index| {
            instruction.op_kind(index) != OpKind::Register
                || instruction.op_register(index).is_gpr()
        };
        if (0..instruction.op_count()).any(|index| !is_general(index)) {
            return None;
        }
        match instruction.mnemonic() {
            Mnemonic::Mov | Mnemonic::Movzx => {
                let value = operand(1);
                let (low, high) = state.limits(&value);
                let widest = mask(source_width(instruction));
                // a wider limit says nothing about the bits that are read
                let limits = if high <= widest {
                    (low, high)
                } else {
                    (0, widest)
                };
                Some((value, Some(limits)))
            }
            Mnemonic::Movsx | Mnemonic::Movsxd => plain(sign_extend(
                operand(1),
                source_width(instruction),
                bits,
                state,
            )),
            Mnemonic::Cdqe => plain(sign_extend(state.register(Register::EAX), 32, 64, state)),
            Mnemonic::Lea => {
                let target = self.memory(instruction, state);
                let index = instruction.memory_index();
                // the place in a table still tells the part of the address that selected it
                let value = if index.is_gpr() && state.register(index).is_local() {
                    Value::unknown(true)
                } else {
                    target.address.narrow(bits)
                };
                let limits = self.lea_limits(instruction, state, bits);
                Some((value, limits))
            }
            Mnemonic::Add => {
                let (left, right) = (operand(0), operand(1));
                let limits = add_limits(state.limits(&left), state.limits(&right), bits);
                Some((left.add(&right).narrow(bits), limits))
            }
            Mnemonic::Sub => {
                let (left, right) = (operand(0), operand(1));
                let limits = sub_limits(state.limits(&left), state.limits(&right));
                Some((left.sub(&right).narrow(bits), limits))
            }
            Mnemonic::Inc => {
                let left = operand(0);
                let limits = add_limits(state.limits(&left), (1, 1), bits);
                Some((left.add(&Value::number(1)).narrow(bits), limits))
            }
            Mnemonic::Dec => {
                let left = operand(0);
                let limits = sub_limits(state.limits(&left), (1, 1));
                Some((left.sub(&Value::number(1)).narrow(bits), limits))
            }
            Mnemonic::And => {
                let (left, right) = (operand(0), operand(1));
                if let Value::Stack(address) = left {
                    let align = right.single().map(|mask| (mask as i64).wrapping_neg());
                    let aligned = align
                        .filter(|align| bits == 64 && align.count_ones() == 1 && *align > 0)
                        .and_then(|align| address.align_down(align));
                    return plain(aligned.map_or(Value::Local, Value::Stack));
                }
                let limit = state.limits(&left).1.min(state.limits(&right).1);
                let value = match (left.single(), right.single()) {
                    (Some(left), Some(right)) => Value::number(left & right),
                    _ => Value::unknown(left.is_local() || right.is_local()),
                };
                Some((value, Some((0, limit))))
            }
            Mnemonic::Xor if is_same_register(instruction) => plain(Value::number(0)),
            Mnemonic::Shl | Mnemonic::Shr => {
                let value = operand(0);
                let shift = operand(1).single()? as u32 & if bits == 64 { 63 } else { 31 };
                let (low, high) = state.limits(&value);
                let limits = if instruction.mnemonic() == Mnemonic::Shr {
                    Some((low >> shift, high >> shift))
                } else {
                    (high <= mask(bits) >> shift).then(|| (low << shift, high << shift))
                };
                Some((Value::unknown(value.is_local()), limits))
            }
            mnemonic if is_cmovcc(mnemonic) => {
                let (left, right) = (operand(0), operand(1));
                let (low, high) = state.limits(&left);
                let (right_low, right_high) = state.limits(&right);
                let limits = (low.min(right_low), high.max(right_high));
                let value = match (&left, &right) {
                    _ if left == right => left,
                    _ => left
                        .union(&right)
                        .unwrap_or_else(|| Value::unknown(left.is_local() || right.is_local())),
                };
                Some((value, Some(limits)))
            }
            mnemonic if is_setcc(mnemonic) => Some((Value::Opaque, Some((0, 1)))),
            _ => None,
        }
    }

    /// Limits of `lea` with one register and a number, which is an addition without flags
    fn lea_limits(&self, instruction: &Instruction, state: &State, bits: u32) -> Option<Limits> {
        let base = instruction.memory_base();
        if instruction.memory_index() != Register::None || !base.is_gpr() {
            return None;
        }
        // a narrow result only depends on the low part of the register
        let bits = if base.is_gpr32() { bits.min(32) } else { bits };
        let limits = state.limits(&state.register(base).narrow(bits));
        let displacement = instruction.memory_displacement64() as i64;
        let distance = displacement.unsigned_abs();
        if displacement < 0 {
            sub_limits(limits, (distance, distance))
        } else {
            add_limits(limits, (distance, distance), bits)
        }
    }

    /// Remembers what a following conditional jump tests
    fn compare(&self, instruction: &Instruction, state: &mut State) {
        let right = match instruction.mnemonic() {
            Mnemonic::Cmp | Mnemonic::Sub => self.operand(instruction, 1, state),
            _ => {
                if instruction.rflags_modified() != 0 {
                    state.comparison = None;
                }
                return;
            }
        };
        let left = self.operand(instruction, 0, state);
        let is_general = |index| {
            instruction.op_kind(index) != OpKind::Register
                || instruction.op_register(index).is_gpr()
        };
        state.comparison = (is_general(0) && is_general(1)).then_some(Comparison { left, right });
    }

    /// Writes the first operand
    fn write(
        &mut self,
        instruction: &Instruction,
        state: &mut State,
        value: Value,
        limits: Option<Limits>,
    ) -> Result<(), GapReason> {
        let address = instruction.ip();
        if instruction.mnemonic() == Mnemonic::Cdqe {
            state.set_register(address, Register::RAX, value, limits);
            return Ok(());
        }
        if instruction.op0_kind() == OpKind::Register {
            let register = instruction.op0_register();
            if register.full_register() != Register::RSP {
                state.set_register(address, register, value, limits);
                return Ok(());
            }
            let Value::Stack(target) = value else {
                return Err(GapReason::StackPointer);
            };
            state.set_stack_pointer(target);
            return Ok(());
        }
        let target = self.memory(instruction, state);

        self.store(instruction, &target, Some(value), state)
    }

    /// Changes memory, where no value stands for an unknown number of unknown bytes
    fn store(
        &mut self,
        instruction: &Instruction,
        target: &Target,
        value: Option<Value>,
        state: &mut State,
    ) -> Result<(), GapReason> {
        match &target.address {
            Value::Stack(address) => {
                let value = value.filter(|_| target.size.is_some_and(|size| size <= 8));
                state
                    .store(instruction.ip(), *address, target.size, value)
                    .map_err(|_| GapReason::ReturnAddress)
            }
            address => {
                state.store_elsewhere(&value.unwrap_or(Value::Opaque), address.is_local());
                Ok(())
            }
        }
    }

    fn push(&mut self, instruction: &Instruction, state: &mut State) -> Result<(), GapReason> {
        if instruction.stack_pointer_increment() != -8 {
            return Err(unsupported(instruction));
        }
        // the operand is read before the stack pointer moves
        if instruction.op0_kind() == OpKind::Memory {
            let source = self.memory(instruction, state);
            self.touch(&source.lowest, state)?;
        }
        let value = self.operand(instruction, 0, state);
        let target = state
            .stack_pointer()
            .and_then(|address| address.add(-8))
            .ok_or(GapReason::StackPointer)?;
        state.set_stack_pointer(target);

        state
            .store(instruction.ip(), target, Some(8), Some(value))
            .map_err(|_| GapReason::ReturnAddress)
    }

    fn pop(&mut self, instruction: &Instruction, state: &mut State) -> Result<(), GapReason> {
        let register = instruction.op0_register();
        if instruction.stack_pointer_increment() != 8
            || instruction.op0_kind() != OpKind::Register
            || !register.is_gpr64()
            || register == Register::RSP
        {
            return Err(unsupported(instruction));
        }
        let source = state.stack_pointer().ok_or(GapReason::StackPointer)?;
        let value = state.load(source, 8);
        state.set_register(instruction.ip(), register, value, None);
        state.set_stack_pointer(source.add(8).ok_or(GapReason::StackPointer)?);

        Ok(())
    }

    /// Applies the listed reads and writes of any other instruction, without a result
    fn unmodeled(
        &mut self,
        instruction: &Instruction,
        used: &[UsedMemory],
        state: &mut State,
    ) -> Result<(), GapReason> {
        let info = self.info.info(instruction);
        let registers = info.used_registers().to_vec();
        let is_address = |register: Register| {
            used.iter()
                .any(|memory| memory.base() == register || memory.index() == register)
        };
        let is_operand = |register: Register| {
            (0..instruction.op_count()).any(|index| {
                instruction.op_kind(index) == OpKind::Register
                    && instruction.op_register(index).full_register() == register
            })
        };

        // an address can hide in every result of an instruction that reads one
        let mut is_local = false;
        for register in registers.iter().filter(|used| reads(used.access())) {
            let full = register.register().full_register();
            if register.register().is_gpr() {
                let is_read = !is_address(full) || is_operand(full);
                is_local |= is_read && state.register(full).is_local();
            } else {
                is_local |= state.leaked();
            }
        }
        for memory in used.iter().filter(|memory| reads(memory.access())) {
            let target = self.used(instruction, memory, state);
            is_local |= match target.address {
                Value::Stack(address) => state.is_local_within(address, target.size),
                address => state.hidden(&address).is_local(),
            };
        }

        for memory in used.iter().filter(|memory| writes(memory.access())) {
            let target = self.used(instruction, memory, state);
            if is_conditional(memory.access())
                && let Value::Stack(address) = target.address
                && state.is_local_within(address, target.size)
            {
                state.leak();
            }
            self.store(instruction, &target, None, state)?;
        }
        let mut hides = used.iter().any(|memory| writes(memory.access()));
        for register in registers.iter().filter(|used| writes(used.access())) {
            let access = register.access();
            let mut register = register.register();
            let full = register.full_register();
            if full == Register::RSP {
                return Err(GapReason::StackPointer);
            }
            if register.is_gpr() {
                // all bits can stay as they are
                if is_conditional(access) {
                    register = full;
                }
                // string instructions move the address that they read
                let keeps = is_conditional(access) || is_address(full);
                let value = Value::unknown(is_local || keeps && state.register(full).is_local());
                state.set_register(instruction.ip(), register, value, None);
            } else {
                hides = true;
            }
        }
        if is_local && hides {
            state.leak();
        }

        Ok(())
    }
}

/// Refuses an instruction by its name
pub fn unsupported(instruction: &Instruction) -> GapReason {
    GapReason::Instruction(format!("{:?}", instruction.mnemonic()).to_lowercase())
}

/// Width of the operation in bits, which is the width of the first operand
fn width(instruction: &Instruction) -> u32 {
    if instruction.mnemonic() == Mnemonic::Push {
        return 64;
    }
    let bytes = if instruction.op0_kind() == OpKind::Register {
        instruction.op0_register().size()
    } else {
        instruction.memory_size().size()
    };

    (bytes as u32 * 8).clamp(8, 64)
}

/// Width of the second operand in bits
fn source_width(instruction: &Instruction) -> u32 {
    let bytes = match instruction.op1_kind() {
        OpKind::Register => instruction.op1_register().size(),
        OpKind::Memory => instruction.memory_size().size(),
        _ => 8,
    };

    (bytes as u32 * 8).clamp(8, 64)
}

/// Whether the processor adds the base of the thread to an address
fn is_thread_relative(segment: Register) -> bool {
    matches!(segment, Register::FS | Register::GS)
}

fn is_same_register(instruction: &Instruction) -> bool {
    instruction.op0_kind() == OpKind::Register
        && instruction.op1_kind() == OpKind::Register
        && instruction.op0_register() == instruction.op1_register()
}

fn is_cmovcc(mnemonic: Mnemonic) -> bool {
    matches!(
        mnemonic,
        Mnemonic::Cmova
            | Mnemonic::Cmovae
            | Mnemonic::Cmovb
            | Mnemonic::Cmovbe
            | Mnemonic::Cmove
            | Mnemonic::Cmovg
            | Mnemonic::Cmovge
            | Mnemonic::Cmovl
            | Mnemonic::Cmovle
            | Mnemonic::Cmovne
            | Mnemonic::Cmovno
            | Mnemonic::Cmovnp
            | Mnemonic::Cmovns
            | Mnemonic::Cmovo
            | Mnemonic::Cmovp
            | Mnemonic::Cmovs
    )
}

fn is_setcc(mnemonic: Mnemonic) -> bool {
    matches!(
        mnemonic,
        Mnemonic::Seta
            | Mnemonic::Setae
            | Mnemonic::Setb
            | Mnemonic::Setbe
            | Mnemonic::Sete
            | Mnemonic::Setg
            | Mnemonic::Setge
            | Mnemonic::Setl
            | Mnemonic::Setle
            | Mnemonic::Setne
            | Mnemonic::Setno
            | Mnemonic::Setnp
            | Mnemonic::Setns
            | Mnemonic::Seto
            | Mnemonic::Setp
            | Mnemonic::Sets
    )
}

fn reads(access: OpAccess) -> bool {
    matches!(
        access,
        OpAccess::Read | OpAccess::CondRead | OpAccess::ReadWrite | OpAccess::ReadCondWrite
    )
}

fn is_conditional(access: OpAccess) -> bool {
    matches!(access, OpAccess::CondWrite | OpAccess::ReadCondWrite)
}

fn writes(access: OpAccess) -> bool {
    matches!(
        access,
        OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
    )
}

fn scaled(index: &Value, scale: u32) -> Value {
    match index {
        Value::Known(values) => {
            Value::known(values.iter().map(|value| value.wrapping_mul(scale.into())))
        }
        _ if scale == 1 => index.clone(),
        _ => Value::unknown(index.is_local()),
    }
}

fn sign_extend(value: Value, from: u32, to: u32, state: &State) -> Value {
    let sign = 1u64 << (from - 1);
    match value {
        Value::Known(values) => Value::known(
            values
                .into_iter()
                .map(|value| ((value ^ sign).wrapping_sub(sign)) & mask(to)),
        ),
        // without the sign bit both extensions agree
        Value::Symbol(_) if state.limits(&value).1 < sign => value,
        _ => Value::unknown(value.is_local()),
    }
}

fn add_limits(left: Limits, right: Limits, bits: u32) -> Option<Limits> {
    let high = left.1.checked_add(right.1)?;
    (high <= mask(bits)).then_some((left.0.wrapping_add(right.0), high))
}

fn sub_limits(left: Limits, right: Limits) -> Option<Limits> {
    Some((left.0.checked_sub(right.1)?, left.1.checked_sub(right.0)?))
}

fn branch(
    instruction: &Instruction,
    target: u64,
    next: Option<u64>,
    state: State,
) -> Vec<(u64, State)> {
    let (taken, not_taken) = match instruction.condition_code() {
        ConditionCode::e => (Relation::Equal, Relation::NotEqual),
        ConditionCode::ne => (Relation::NotEqual, Relation::Equal),
        ConditionCode::b => (Relation::Below, Relation::AboveOrEqual),
        ConditionCode::ae => (Relation::AboveOrEqual, Relation::Below),
        ConditionCode::be => (Relation::BelowOrEqual, Relation::Above),
        ConditionCode::a => (Relation::Above, Relation::BelowOrEqual),
        _ => {
            let mut targets = vec![(target, state.clone())];
            targets.extend(next.map(|next| (next, state)));
            return targets;
        }
    };
    let taken = state.clone().assume(taken).map(|state| (target, state));
    let not_taken = next.zip(state.assume(not_taken));

    taken.into_iter().chain(not_taken).collect()
}
