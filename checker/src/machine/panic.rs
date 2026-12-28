//! Follows the code of one entry and everything it calls, and looks for the start of a panic
//!
//! Every panic ends in the unwinder, in an abort, in a call of the panic hook or in an instruction
//! that stops the program. None of these is ever known code, so a start that the reader does not
//! recognize leaves a gap. Knowing the starts only turns an unknown answer into a finding

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry},
    num::NonZeroU32,
    ops::Range,
};

use iced_x86::Register;
use serde::{Deserialize, Serialize};

use super::{
    gap::{Gap, GapReason},
    image::{Callbacks, Image, Import, Version, Word},
    stack::callee_start,
    state::{CALLEE_SAVED, State},
    step::{Exit, Outside},
    value::{Place, StackAddress, Symbol, Value},
    walk::{End, Path, Stuck, Walk},
};
use crate::{
    graph::SourceLocation,
    policy::{InputExample, Predicate},
};

/// Most places that one answer lists
const MAX_SITES: usize = 16;

/// Most source lines of one place, where the compiler merged the ends of several panics
const MAX_SOURCES: usize = 16;

/// Most functions that are entered inside of each other. Others are followed later
const MAX_NESTED: usize = 128;

/// Most blocks that are followed in one function, counting each round of a loop
///
/// The largest functions that compilers write need a few thousand. Only a loop that moves the stack
/// pointer needs many more, and a caller cannot rely on those anyway
const MAX_FUNCTION: usize = 20_000;

/// Most blocks that are followed for one entry
const MAX_ENTRY: usize = 1_000_000;

/// Functions of a library that return to their caller and call no code of the program
struct Known {
    library: &'static str,
    /// Version of the names, where another one behaves differently
    version: Option<&'static str>,
    names: &'static [&'static str],
}

/// The symbol version of `malloc` does not distinguish libraries with hooks from those without
const ALLOCATION: [&str; 6] = [
    "aligned_alloc",
    "calloc",
    "free",
    "malloc",
    "posix_memalign",
    "realloc",
];

/// Reviewed functions of the GNU C library. None of them takes a function pointer
///
/// The second file has numeric functions. The versions that are not here, such as `atan2` and the
/// older `exp`, can report an error through `matherr`, which a program can define
const KNOWN: [Known; 6] = [
    Known {
        library: "libc.so.6",
        version: None,
        names: &[
            "bcmp", "memchr", "memcmp", "memcpy", "memmove", "memset", "strlen",
        ],
    },
    Known {
        library: "libm.so.6",
        version: Some("GLIBC_2.2.5"),
        names: &[
            "atan", "atanf", "cbrt", "cbrtf", "ceil", "ceilf", "cos", "cosf", "expm1", "expm1f",
            "floor", "floorf", "fma", "fmaf", "log1p", "log1pf", "rint", "rintf", "round",
            "roundf", "sin", "sincos", "sincosf", "sinf", "tan", "tanf", "tanh", "tanhf", "trunc",
            "truncf",
        ],
    },
    Known {
        library: "libm.so.6",
        version: Some("GLIBC_2.27"),
        names: &["exp2f", "expf", "log2f", "logf", "powf"],
    },
    Known {
        library: "libm.so.6",
        version: Some("GLIBC_2.29"),
        names: &["exp", "exp2", "log", "log2", "pow"],
    },
    Known {
        library: "libm.so.6",
        version: Some("GLIBC_2.35"),
        names: &["hypot", "hypotf"],
    },
    Known {
        library: "libm.so.6",
        version: Some("GLIBC_2.38"),
        names: &["fmod", "fmodf"],
    },
];

/// Imports that do not return, so that the bytes after the call can belong to another function
///
/// This never makes an answer better, because such a call already leaves a gap
const FINAL: [&str; 6] = [
    "_Unwind_Resume",
    "__stack_chk_fail",
    "_exit",
    "abort",
    "exit",
    "pthread_exit",
];

/// Registers with the first arguments of a call under the System V ABI
const ARGUMENTS: [Register; 6] = [
    Register::RDI,
    Register::RSI,
    Register::RDX,
    Register::RCX,
    Register::R8,
    Register::R9,
];

/// The location of an assertion can follow seven other words, so it can occupy the second stack slot
const STACK_WORDS: usize = 2;

/// What a caller must establish before it can rely on a conditional answer
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallerObligation {
    /// Supply arguments that meet the entry condition
    SatisfyRequires,
}

/// Answer to the question whether a call of an entry can start or resume a panic
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PanicAnswer {
    /// All code was followed, and no panic starts in it
    Absent,
    /// No path to a panic remains after excluding this call's input failure
    Conditional {
        /// The expression evaluated at entry
        requires: Predicate,
        /// A tuple for which this expression holds
        witness: InputExample,
        /// The caller's part of the contract
        caller: CallerObligation,
    },
    /// Some path leads to the start of a panic, although no execution has to take it
    Possible {
        /// First places that start one, each with a shortest path
        sites: Vec<PanicSite>,
        /// Number of all such places
        total: usize,
        /// Code that could not be followed, which can lead to further places
        gap: Option<Gap>,
    },
    /// No start of a panic was found, but some code could not be followed
    Unknown(Gap),
}

/// Call or jump after which the program cannot continue without a panic
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanicSite {
    /// Address of the instruction, as the linker laid out the file
    pub address: u64,
    /// Functions from the entry to the start of the panic
    pub path: Vec<String>,
    /// Lines that the panic message can name, as far as they are known
    ///
    /// There are several where the compiler merged equal code, where the place is in a function with
    /// several callers, and where it calls a function that can panic in several ways
    pub sources: Vec<SourceLocation>,
}

/// Follows entries of one file, sharing function summaries within each entry
pub struct PanicReader<'image, 'data> {
    image: &'image Image<'data>,
    /// Compiler items that start a panic, by their address
    starts: &'image BTreeMap<u64, String>,
    /// Only the outer call can omit its private, diverging failure path
    excluded: Option<Excluded>,
    functions: BTreeMap<u64, Function>,
    /// Functions whose result relies on a summary that changed since
    outdated: BTreeSet<u64>,
    nested: usize,
    followed: usize,
    limit: usize,
}

/// Code range and failure target of the outer entry in an `if_valid` reading
struct Excluded {
    range: Range<u64>,
    adapter: Option<u64>,
    failure: u64,
}

impl Excluded {
    fn in_entry(&self, address: u64) -> bool {
        self.range.contains(&address)
    }

    fn is_entry(&self, address: u64) -> bool {
        self.range.contains(&address) || self.adapter == Some(address)
    }
}

/// Evidence that some path returns
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Returns {
    Never,
    Assumed,
    Seen,
    Both,
}

impl Returns {
    fn on(path: Path) -> Self {
        match path {
            Path::Direct => Self::Seen,
            Path::AfterGap => Self::Both,
            Path::Assumed { .. } => Self::Assumed,
        }
    }

    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Never, r) | (r, Self::Never) => r,
            (a, b) if a == b => a,
            _ => Self::Both,
        }
    }
}

/// Function of the file, with the result of its last visit
#[derive(Debug)]
struct Function {
    /// Whether some path may return. A function that calls itself starts without one, and each path
    /// that is found makes its callers wait for another visit
    returns: Returns,
    /// Registers of the caller that every return gives back
    preserved: Vec<Register>,
    /// Whether a call can change a saved argument in the caller's frame
    uses_memory: bool,
    /// Functions that rely on the summary above
    callers: BTreeSet<u64>,
    /// Calls that remain possible under the caller's obligations
    calls: BTreeMap<Call, Arguments>,
    gap: Option<Stop>,
    code: BTreeSet<u64>,
}

#[derive(Debug)]
struct Stop {
    /// Prefer the gap in the callee to one caused by losing a register there
    after_gap: bool,
    address: u64,
    reason: GapReason,
}

/// Call of a known function, or a jump to the start of a panic
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Call {
    address: u64,
    callee: u64,
}

/// Source lines in the arguments of a call, on any path to it
///
/// A function with `#[track_caller]` gets the line of its caller as its last argument
type Arguments = [Lines; ARGUMENTS.len() + STACK_WORDS];

/// Function and call that lead to each function on a shortest path, and nothing for the entry
type Parents = BTreeMap<u64, Option<(u64, Call)>>;

/// Ways from the functions of one entry to the start of a panic
struct Ways {
    /// Calls to the nearest start, for each function that can reach one
    distances: BTreeMap<u64, usize>,
    /// Calls that lead into each function
    callers: BTreeMap<u64, Vec<(u64, Call)>>,
}

/// Source lines that a panic can name
#[derive(Debug, Clone, Default)]
struct Lines {
    known: Vec<SourceLocation>,
    /// Arguments of the calling function that carry a line which its callers know
    passed: BTreeSet<usize>,
}

impl Lines {
    fn know(&mut self, lines: &[SourceLocation]) {
        for line in lines {
            if !self.known.contains(line) {
                self.known.push(line.clone());
            }
        }
    }

    fn add(&mut self, other: &Self) {
        self.know(&other.known);
        self.passed.extend(&other.passed);
    }
}

impl Default for Function {
    fn default() -> Self {
        Self {
            returns: Returns::Never,
            preserved: CALLEE_SAVED.to_vec(),
            uses_memory: false,
            callers: BTreeSet::new(),
            calls: BTreeMap::new(),
            gap: None,
            code: BTreeSet::new(),
        }
    }
}

impl Function {
    /// Adds a call, or another path to one that is known
    fn call(&mut self, call: Call, arguments: &Arguments) {
        let known = self.calls.entry(call).or_default();
        for (known, argument) in known.iter_mut().zip(arguments) {
            known.add(argument);
        }
    }

    /// An unfinished path can return without giving back any known register values
    fn unfinished(&mut self) {
        self.returns = self.returns.join(Returns::Assumed);
        self.preserved.clear();
    }

    fn note(&mut self, address: u64, reason: GapReason, after_gap: bool) {
        self.unfinished();
        self.gap_at(address, reason, after_gap);
    }

    fn gap_at(&mut self, address: u64, reason: GapReason, after_gap: bool) {
        if self
            .gap
            .as_ref()
            .is_none_or(|old| (after_gap, address) < (old.after_gap, old.address))
        {
            self.gap = Some(Stop {
                after_gap,
                address,
                reason,
            });
        }
    }

    fn give_back(&mut self, state: &State, returns: Returns) {
        self.returns = self.returns.join(returns);
        self.preserved
            .retain(|&register| state.is_restored(register));
    }
}

impl<'image, 'data> PanicReader<'image, 'data> {
    pub fn new(image: &'image Image<'data>, starts: &'image BTreeMap<u64, String>) -> Self {
        Self {
            image,
            starts,
            excluded: None,
            functions: BTreeMap::new(),
            outdated: BTreeSet::new(),
            nested: 0,
            followed: 0,
            limit: MAX_ENTRY,
        }
    }

    /// Follows an entry without its own input check
    ///
    /// Consumes the reader so a later entry cannot inherit the exclusion or its summaries
    fn excluding(
        mut self,
        range: Range<u64>,
        adapter: Option<u64>,
        failure: u64,
    ) -> (PanicAnswer, BTreeSet<u64>) {
        let entry = range.start;
        self.excluded = Some(Excluded {
            range,
            adapter,
            failure,
        });
        self.answer(entry)
    }

    /// Finds a panic besides the input check when nothing can show that the entry stays closed.
    /// Any other answer says nothing here, so a clean one is lost instead of returned
    pub(super) fn finding(
        self,
        range: Range<u64>,
        adapter: Option<u64>,
        failure: u64,
    ) -> Option<(PanicAnswer, BTreeSet<u64>)> {
        let (answer, code) = self.excluding(range, adapter, failure);
        match answer {
            PanicAnswer::Possible { .. } => Some((answer, code)),
            PanicAnswer::Absent | PanicAnswer::Conditional { .. } | PanicAnswer::Unknown(_) => None,
        }
    }

    /// Judges an entry whose input check has a valid input and cannot run again inside the call
    pub(super) fn if_valid(
        self,
        range: Range<u64>,
        adapter: Option<u64>,
        failure: u64,
        requires: Predicate,
        witness: InputExample,
    ) -> (PanicAnswer, BTreeSet<u64>) {
        let (answer, code) = self.excluding(range, adapter, failure);
        let answer = match answer {
            PanicAnswer::Absent => PanicAnswer::Conditional {
                requires,
                witness,
                caller: CallerObligation::SatisfyRequires,
            },
            other => other,
        };
        (answer, code)
    }

    /// Follows one entry and returns its answer with the addresses of all instructions on the way
    pub fn answer(&mut self, entry: u64) -> (PanicAnswer, BTreeSet<u64>) {
        // even a complete summary would give later entries extra budget for other calls
        self.functions.clear();
        self.followed = 0;
        self.function(entry);
        while let Some(start) = self.outdated.pop_first() {
            self.follow(start);
        }

        self.conclude(entry)
    }

    /// Follows a function that is not known yet
    fn function(&mut self, start: u64) {
        if self.functions.contains_key(&start) {
            return;
        }
        self.functions.insert(start, Function::default());
        if self.nested == MAX_NESTED {
            self.outdated.insert(start);
        } else {
            self.follow(start);
        }
    }

    /// Visits a function with what is known about its callees now
    ///
    /// A summary only ever loses promises. When no function is outdated, each summary covers one
    /// more visit with the summaries of all callees, so it holds for calls of any depth
    fn follow(&mut self, start: u64) {
        let mut found = Function::default();
        if self.followed >= self.limit {
            found.note(start, GapReason::Limit, false);
            return self.learn(start, found, BTreeSet::new());
        }
        self.nested += 1;
        let mut entry = State::entry();
        for index in 1..=STACK_WORDS {
            let slot = StackAddress::ENTRY.add(8 * index as i64).expect("argument");
            entry
                .store(0, slot, Some(8), Some(Value::Opaque))
                .expect("above the return address");
        }
        let mut walk = Walk::from_state(self.image, start, MAX_FUNCTION, entry);
        if let Some(excluded) = &self.excluded {
            walk.forbid_entry(excluded.range.clone());
        }
        while let Some(end) = walk.advance() {
            match end {
                Ok(end) => self.end(start, &mut found, &mut walk, end),
                Err(Stuck { address, reason }) => {
                    found.note(address, reason, walk.path() != Path::Direct)
                }
            }
        }
        self.nested -= 1;
        self.followed += walk.followed;
        found.uses_memory = walk.uses_memory();
        self.learn(start, found, walk.code);
    }

    /// Replaces the result of a function, and gives up the promises that no longer hold
    fn learn(&mut self, start: u64, found: Function, code: BTreeSet<u64>) {
        let known = self.functions.get_mut(&start).expect("inserted before");
        let returns = known.returns.join(found.returns);
        let uses_memory = known.uses_memory || found.uses_memory || found.gap.is_some();
        let mut preserved = known.preserved.clone();
        preserved.retain(|register| found.preserved.contains(register));
        if (returns, &preserved, uses_memory)
            != (known.returns, &known.preserved, known.uses_memory)
        {
            self.outdated.extend(&known.callers);
        }
        *known = Function {
            returns,
            uses_memory,
            preserved,
            callers: std::mem::take(&mut known.callers),
            code,
            ..found
        };
    }

    fn end(&mut self, start: u64, found: &mut Function, walk: &mut Walk<'_, '_>, end: End) {
        let End {
            address,
            next,
            exit,
        } = end;
        let after_gap = walk.path() != Path::Direct;
        let assume_return = |walk: &mut Walk<'_, '_>, found: &mut Function, state| {
            if let Some(end) = self.image.code_end(address) {
                walk.assume_return(next, end, state);
            } else {
                // no range does not mean that the call is the last instruction
                found.unfinished();
            }
        };
        match exit {
            Exit::Jump(targets) => {
                for (target, state) in targets {
                    if let Some(excluded) = &self.excluded {
                        if target == excluded.failure {
                            if excluded.in_entry(address) {
                                continue;
                            }
                            found.note(address, GapReason::Reentry, after_gap);
                            continue;
                        }
                        if (!excluded.in_entry(address) && excluded.is_entry(target))
                            || excluded.adapter == Some(target)
                        {
                            found.note(address, GapReason::Reentry, after_gap);
                        }
                    }
                    if self.starts.contains_key(&target) {
                        let callee = target;
                        let arguments = self.arguments(&state);
                        found.call(Call { address, callee }, &arguments);
                    } else {
                        walk.enter(target, state);
                    }
                }
            }
            Exit::Call(callees, mut after) => {
                if let Err(reason) = callee_start(&after) {
                    return found.note(address, reason, after_gap);
                }
                let arguments = self.arguments(&after);
                let mut kept = CALLEE_SAVED.to_vec();
                let mut returns = Returns::Never;
                let mut uses_memory = false;
                for callee in callees {
                    if let Some(excluded) = &self.excluded {
                        if callee == excluded.failure {
                            if excluded.in_entry(address) {
                                continue;
                            }
                            found.note(address, GapReason::Reentry, after_gap);
                            continue;
                        }
                        if excluded.is_entry(callee) {
                            found.note(address, GapReason::Reentry, after_gap);
                        }
                    }
                    found.call(Call { address, callee }, &arguments);
                    if self.starts.contains_key(&callee) {
                        continue;
                    }
                    self.function(callee);
                    let summary = self.functions.get_mut(&callee).expect("just followed");
                    summary.callers.insert(start);
                    // a function that never returns says nothing about later code
                    if summary.returns != Returns::Never {
                        returns = returns.join(summary.returns);
                        uses_memory |= summary.uses_memory;
                        kept.retain(|register| summary.preserved.contains(register));
                    }
                }
                if returns != Returns::Never {
                    let preserved = |register| kept.contains(&register);
                    if uses_memory {
                        after.call(address, preserved);
                    } else {
                        after.call_registers_only(address, preserved);
                    }
                    if returns == Returns::Assumed {
                        assume_return(walk, found, after);
                    } else {
                        if returns == Returns::Both {
                            walk.mark_gap();
                        }
                        walk.resume(next, after);
                    }
                }
            }
            Exit::Outside(outside) => {
                let known = outside
                    .import
                    .as_ref()
                    .is_some_and(|import| is_known(import, &self.image.callbacks));
                if !known {
                    found.gap_at(address, outside.reason(), after_gap);
                }
                let import = outside.import.as_ref();
                if import.is_some_and(|import| FINAL.contains(&&*import.name)) {
                    return;
                }
                // after a gap this only looks for more places that start a panic
                let Outside {
                    is_call, mut state, ..
                } = outside;
                if !is_call {
                    // the target returns to the caller of this function
                    if state.stack_pointer() != Some(StackAddress::ENTRY) {
                        found.note(address, GapReason::UnbalancedReturn, after_gap);
                    } else {
                        let returns = if known {
                            Returns::on(walk.path())
                        } else {
                            Returns::Assumed
                        };
                        found.give_back(&state, returns);
                    }
                    return;
                }
                if let Err(reason) = callee_start(&state) {
                    return found.note(address, reason, after_gap);
                }
                state.call(address, |_| true);
                if known {
                    walk.resume(next, state);
                } else {
                    assume_return(walk, found, state);
                }
            }
            Exit::Return(state) => found.give_back(&state, Returns::on(walk.path())),
            Exit::Stop => found.gap_at(address, GapReason::Trap, after_gap),
        }
    }

    fn arguments(&self, state: &State) -> Arguments {
        std::array::from_fn(|index| {
            let value = if let Some(&register) = ARGUMENTS.get(index) {
                state.register(register)
            } else {
                let offset = 8 * (index - ARGUMENTS.len()) as i64;
                let Some(slot) = state.stack_pointer().and_then(|sp| sp.add(offset)) else {
                    return Lines::default();
                };
                state.load(slot, 8)
            };
            let mut lines = Lines::default();
            match value {
                Value::Symbol(Symbol {
                    origin, bits: 64, ..
                }) if origin.address == 0 => {
                    let passed = match origin.place {
                        Place::Register(number) => {
                            ARGUMENTS.iter().position(|r| r.number() == number)
                        }
                        Place::Slot(slot) => (1..=STACK_WORDS)
                            .find(|&n| StackAddress::ENTRY.add(8 * n as i64) == Some(slot))
                            .map(|n| ARGUMENTS.len() + n - 1),
                    };
                    lines.passed.extend(passed);
                }
                value => {
                    let places = self.image.places(&value);
                    let places = places.filter(|places| places.len() <= MAX_SOURCES);
                    let known = places
                        .and_then(|places| places.iter().map(|&place| self.line(place)).collect());
                    lines.known = known.unwrap_or_default();
                }
            }
            lines
        })
    }

    /// Reads a [`std::panic::Location`], whose layout belongs to the reviewed compiler
    fn line(&self, place: u64) -> Option<SourceLocation> {
        let word = |offset, size| self.image.constant(place.checked_add(offset)?, size);
        let number = |offset, size| match word(offset, size) {
            Some(Word::Number(number)) => Some(number),
            _ => None,
        };
        let name = match word(0, 8)? {
            Word::Address(address) => self.image.addresses([address]),
            Word::Number(number) => Value::number(number),
            Word::Import(_) | Word::Unknown => return None,
        };
        let &[name] = self.image.places(&name)? else {
            return None;
        };
        let size = usize::try_from(number(8, 8)?).ok()?;
        let bytes = self.image.initial(name, size.checked_add(1)?)?;
        let (&0, file) = bytes.split_last()? else {
            return None;
        };
        let position = |offset| NonZeroU32::new(u32::try_from(number(offset, 4)?).ok()?);
        let file = str::from_utf8(file).ok()?;
        if file.is_empty() || file.contains(char::is_control) {
            return None;
        }

        Some(SourceLocation {
            file: file.to_owned(),
            line: position(16)?,
            column: position(20)?,
        })
    }

    /// Joins the results of all functions that the entry can reach
    fn conclude(&self, entry: u64) -> (PanicAnswer, BTreeSet<u64>) {
        // the program can also go on behind a call that always panics, when it catches the panic
        let (reached, parents) = self.order(entry, |_| true);
        let ways = self.ways(&reached);
        let mut known = BTreeMap::new();
        let mut code = BTreeSet::new();
        for start in &reached {
            code.extend(&self.functions[start].code);
        }
        let gap = reached
            .iter()
            .filter_map(|&start| Some((start, self.functions[&start].gap.as_ref()?)))
            .min_by_key(|(_, stop)| stop.after_gap)
            .map(|(start, stop)| Gap {
                reason: stop.reason.clone(),
                address: stop.address,
                path: self.names(&trail(&parents, start), start, stop.address),
            });

        let is_last = |call: Call| {
            self.starts.contains_key(&call.callee)
                || self.functions[&call.callee].returns == Returns::Never
                    && ways.distances.contains_key(&call.callee)
        };
        let (order, parents) = self.order(entry, |call| !is_last(call));
        let mut sites: Vec<PanicSite> = Vec::new();
        let mut places = BTreeMap::new();
        for start in order {
            let calls = self.functions[&start].calls.iter();
            for (&call, arguments) in calls.filter(|&(&call, _)| is_last(call)) {
                // a tail jump and an ordinary call can reach the same instruction
                let index = *places.entry(call).or_insert(sites.len());
                if index >= MAX_SITES {
                    continue;
                }
                let before = trail(&parents, start);
                let site = self.site(&before, start, call, arguments, &ways, &mut known);
                if let Some(first) = sites.get_mut(index) {
                    if site.path.len() < first.path.len() {
                        first.path = site.path;
                    }
                    for line in site.sources {
                        if first.sources.len() < MAX_SOURCES && !first.sources.contains(&line) {
                            first.sources.push(line);
                        }
                    }
                } else {
                    sites.push(site);
                }
            }
        }

        let total = places.len();
        let answer = match gap {
            gap if !sites.is_empty() => PanicAnswer::Possible { sites, total, gap },
            Some(gap) => PanicAnswer::Unknown(gap),
            None => PanicAnswer::Absent,
        };

        (answer, code)
    }

    /// Lists the functions in the order of their distance from the entry, with the call that leads
    /// to each on a shortest path
    fn order(&self, entry: u64, enters: impl Fn(Call) -> bool) -> (Vec<u64>, Parents) {
        let mut order = vec![entry];
        let mut parents = BTreeMap::from([(entry, None)]);
        let mut position = 0;
        while let Some(&start) = order.get(position) {
            position += 1;
            for &call in self.functions[&start].calls.keys() {
                if self.starts.contains_key(&call.callee) || !enters(call) {
                    continue;
                }
                if let Entry::Vacant(parent) = parents.entry(call.callee) {
                    parent.insert(Some((start, call)));
                    order.push(call.callee);
                }
            }
        }

        (order, parents)
    }

    fn ways(&self, reached: &[u64]) -> Ways {
        let mut callers = BTreeMap::<u64, Vec<(u64, Call)>>::new();
        for start in reached {
            for call in self.functions[start].calls.keys() {
                callers
                    .entry(call.callee)
                    .or_default()
                    .push((*start, *call));
            }
        }
        let mut distances = BTreeMap::new();
        let mut waiting = self
            .starts
            .keys()
            .map(|&start| (start, 0))
            .collect::<VecDeque<_>>();
        while let Some((callee, distance)) = waiting.pop_front() {
            for &(caller, _) in callers.get(&callee).into_iter().flatten() {
                distances.entry(caller).or_insert_with(|| {
                    waiting.push_back((caller, distance + 1));
                    distance + 1
                });
            }
        }

        Ways { distances, callers }
    }

    /// Describes a place, with the path before it and the shortest way to the start of the panic
    fn site(
        &self,
        before: &[(u64, Call)],
        start: u64,
        call: Call,
        arguments: &Arguments,
        ways: &Ways,
        known: &mut BTreeMap<u64, Lines>,
    ) -> PanicSite {
        let mut calls = before.to_vec();
        calls.push((start, call));
        let mut callee = call.callee;
        while !self.starts.contains_key(&callee) {
            let distance = |call: &Call| {
                if self.starts.contains_key(&call.callee) {
                    0
                } else {
                    let distance = ways.distances.get(&call.callee);
                    distance.copied().unwrap_or(usize::MAX)
                }
            };
            let next = self.functions[&callee]
                .calls
                .keys()
                .min_by_key(|call| distance(call));
            let next = *next.expect("a function with a distance has a call that leads there");
            calls.push((callee, next));
            callee = next.callee;
        }
        let (&(last, last_call), others) = calls.split_last().expect("at least the site");
        let mut path = self.names(others, last, last_call.address);
        path.push(self.starts[&callee].clone());

        let mut lines = self.lines_of_call(call, arguments, ways, known, 0);
        let passed = std::mem::take(&mut lines.passed);
        let mut waiting = passed
            .into_iter()
            .map(|index| (start, index))
            .collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        while let Some((function, index)) = waiting.pop() {
            if !seen.insert((function, index)) {
                continue;
            }
            for (caller, call) in ways.callers.get(&function).into_iter().flatten() {
                let argument = &self.functions[caller].calls[call][index];
                lines.know(&argument.known);
                waiting.extend(argument.passed.iter().map(|&index| (*caller, index)));
            }
        }

        PanicSite {
            address: call.address,
            path,
            sources: lines.known.into_iter().take(MAX_SOURCES).collect(),
        }
    }

    /// Collects the lines of all panics that start in a call, as its function sees them
    fn lines_of_call(
        &self,
        call: Call,
        arguments: &Arguments,
        ways: &Ways,
        known: &mut BTreeMap<u64, Lines>,
        depth: usize,
    ) -> Lines {
        if let Some(item) = self.starts.get(&call.callee) {
            // only these two items take a location directly, after a two-word argument
            return match item.as_str() {
                "core::panicking::panic_fmt" | "std::panicking::panic_with_hook" => {
                    arguments[2].clone()
                }
                _ => Lines::default(),
            };
        }

        let inner = self.lines_of_function(call.callee, ways, known, depth);
        let mut lines = Lines::default();
        lines.know(&inner.known);
        for &index in &inner.passed {
            lines.add(&arguments[index]);
        }

        lines
    }

    fn lines_of_function(
        &self,
        start: u64,
        ways: &Ways,
        known: &mut BTreeMap<u64, Lines>,
        depth: usize,
    ) -> Lines {
        if let Some(lines) = known.get(&start) {
            return lines.clone();
        }
        let mut lines = Lines::default();
        if depth == MAX_NESTED || !ways.distances.contains_key(&start) {
            return lines;
        }
        // a function that calls itself adds nothing new to its own lines
        known.insert(start, Lines::default());
        for (&call, arguments) in &self.functions[&start].calls {
            lines.add(&self.lines_of_call(call, arguments, ways, known, depth + 1));
        }
        known.insert(start, lines.clone());

        lines
    }

    /// Names the functions of these calls and the one around a last instruction
    fn names(&self, calls: &[(u64, Call)], last: u64, address: u64) -> Vec<String> {
        let mut names = Vec::new();
        let calls = calls.iter().map(|(start, call)| (*start, call.address));
        for (start, address) in calls.chain([(last, address)]) {
            let name = self.image.name(start);
            // a jump at the end of a function can lead into another one
            let around = self.image.name_around(address).map(str::to_owned);
            names.push(name);
            names.extend(around.filter(|around| Some(around) != names.last()));
        }

        names
    }
}

/// Whether the loader finds reviewed code for this name
///
/// The version belongs to the file that the linker saw. A function of the program or of another
/// library with the same name has none, or the name of that library
fn is_known(import: &Import, callbacks: &Callbacks) -> bool {
    let Some(Version { library, name }) = &import.version else {
        return false;
    };

    if library == "libc.so.6" && ALLOCATION.contains(&import.name.as_str()) {
        return !callbacks.allocator;
    }
    if library == "libm.so.6" && callbacks.math {
        return false;
    }
    KNOWN.iter().any(|known| {
        known.library == library
            && known.version.is_none_or(|version| version == name)
            && known.names.contains(&&*import.name)
    })
}

/// Lists the calls from the entry to a function
fn trail(parents: &Parents, mut start: u64) -> Vec<(u64, Call)> {
    let mut calls = Vec::new();
    while let Some((caller, call)) = parents[&start] {
        calls.push((caller, call));
        start = caller;
    }
    calls.reverse();

    calls
}

#[cfg(test)]
mod tests {
    use super::{BTreeMap, GapReason, PanicAnswer, PanicReader, Returns};
    use crate::machine::image::test_support::{executable, framed};

    #[test]
    fn an_assumed_tail_return_stays_assumed() {
        // the call at 1 ends exactly where the unrelated function at 6 starts
        #[rustfmt::skip]
        let bytes = [
            0x50, 0xe8, 9, 0, 0, 0,       // 0: push rax, call guard
            0x48, 0x83, 0xe4, 0xf0,       // 6: and rsp, -16
            0xe8, 17, 0, 0, 0,            // 10: call panic
            0x50, 0xe8, 4, 0, 0, 0,       // 15: guard pushes rax and calls exit
            0x58, 0xeb, 0x00,             // 21: pop rax, jump to the leaf
            0xc3,                         // 24: ret
            0xb8, 231, 0, 0, 0, 0x0f, 5,  // 25: mov eax, 231, syscall
        ];
        let image = framed(&bytes, [(0, 6), (6, 15), (15, 24), (24, 25)]);
        let starts = BTreeMap::from([(32, "panic".into())]);
        let mut reader = PanicReader::new(&image, &starts);
        let (answer, code) = reader.answer(0);
        assert!(
            matches!(&answer, PanicAnswer::Unknown(gap)
            if gap.reason == GapReason::Instruction("syscall".into())),
            "{answer:?}"
        );
        assert!(code.contains(&24) && !code.contains(&6), "{code:?}");
        assert_eq!(reader.functions[&15].returns, Returns::Assumed);
        assert_eq!(reader.functions[&0].returns, Returns::Never);
    }

    #[test]
    fn an_assumed_path_follows_only_the_taken_branch_at_the_end() {
        #[rustfmt::skip]
        let image = framed(&[
            0x50, 0xe8, 16, 0, 0, 0,     // 0: push rax, call raw
            0x75, 5,                     // 6: jne 13, no fallthrough into the next function
            0xe8, 11, 0, 0, 0,           // 8: unrelated call to panic
            0xb8, 20, 0, 0, 0, 0xff, 0xe0, // 13: mov eax, 20, jmp rax
            0x58, 0xc3,                  // 20: pop rax, ret, without a frame record
            0x0f, 5,                     // 22: syscall
        ], [(0, 8), (8, 13), (13, 20)]);
        let starts = BTreeMap::from([(24, "panic".into())]);
        let mut reader = PanicReader::new(&image, &starts);
        let (answer, code) = reader.answer(0);
        assert!(
            matches!(&answer, PanicAnswer::Unknown(gap)
            if gap.reason == GapReason::Instruction("syscall".into())),
            "{answer:?}"
        );
        assert!(code.contains(&21) && !code.contains(&8), "{code:?}");
        assert_eq!(reader.functions[&0].returns, Returns::Assumed);
    }

    #[test]
    fn each_entry_has_its_own_limit() {
        // the large entry spends both blocks before calling the leaf shared with the small entry
        #[rustfmt::skip]
        let image = executable(&[
            0x50, 0xe8, 20, 0, 0, 0, 0xe8, 16, 0, 0, 0, // push rax, call 26, call 27
            0xe8, 12, 0, 0, 0, 0x58, 0xc3,              // call 28, pop rax, ret
            0x50, 0xe8, 4, 0, 0, 0, 0x58, 0xc3,         // push rax, call 28, pop rax, ret
            0xc3, 0xc3, 0xc3,                            // three leaves that return
        ]);
        let starts = BTreeMap::new();
        let judge = |order: [u64; 2]| {
            let mut reader = PanicReader::new(&image, &starts);
            reader.limit = 2;
            order.map(|entry| reader.answer(entry))
        };
        let [large, small] = judge([0, 18]);
        let [first, last] = judge([18, 0]);
        assert_eq!(first.0, PanicAnswer::Absent);
        assert_eq!(small, first);
        assert!(matches!(&large.0, PanicAnswer::Unknown(gap) if gap.reason == GapReason::Limit));
        assert_eq!(large, last);
    }

    fn if_valid_inputs() -> (super::Predicate, super::InputExample, BTreeMap<u64, String>) {
        (
            "n > 0".parse().unwrap(),
            "(n = 1)".parse().unwrap(),
            BTreeMap::new(),
        )
    }

    #[test]
    fn if_valid_jump_inside_range_is_accepted() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let ok = framed(&[
            0x74, 0x02,       // 0: je 4
            0xeb, 0x03,       // 2: jmp 7 (failure)
            0xeb, 0x00,       // 4: jmp 6 (inside range)
            0xc3,             // 6: ret
            0x0f, 0x0b,       // 7: ud2 (failure)
        ], [(0, 7), (7, 9)]);
        assert_eq!(ok.entry_range(0), Some(0..7));
        let (ans, _) = PanicReader::new(&ok, &starts).if_valid(0..7, None, 7, req, wit);
        assert!(matches!(ans, PanicAnswer::Conditional { .. }), "{ans:?}");
    }

    #[test]
    fn if_valid_failure_by_jump_from_outside_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let out_fail = framed(&[
            0xeb, 0x01,       // 0: jmp 3 (helper)
            0xc3,             // 2: ret
            0xeb, 0x00,       // 3: jmp 5 (failure)
            0x0f, 0x0b,       // 5: ud2 (failure)
        ], [(0, 3), (3, 5), (5, 7)]);
        let (ans, _) = PanicReader::new(&out_fail, &starts).if_valid(0..3, None, 5, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_failure_by_call_from_outside_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let out_call_fail = framed(&[
            0x50, 0xe8, 2, 0, 0, 0, 0x58, 0xc3,       // 0: push rax; call 8 (helper); pop rax; ret
            0x50, 0xe8, 2, 0, 0, 0, 0x58, 0xc3,       // 8: push rax; call 16 (failure); pop rax; ret
            0x0f, 0x0b,                               // 16: ud2 (failure)
        ], [(0, 8), (8, 16), (16, 18)]);
        let (ans, _) = PanicReader::new(&out_call_fail, &starts).if_valid(0..8, None, 16, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_call_into_range_from_outside_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let call_out = framed(&[
            0x50, 0xe8, 2, 0, 0, 0, 0x58, 0xc3,             // 0: push rax; call 8; pop rax; ret
            0x50, 0xe8, 0xf2, 0xff, 0xff, 0xff, 0x58, 0xc3, // 8: push rax; call 0; pop rax; ret
        ], [(0, 8), (8, 16)]);
        let (ans, _) = PanicReader::new(&call_out, &starts).if_valid(0..8, None, 100, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_call_into_range_from_inside_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let call_in = framed(&[
            0x50, 0xe8, 0xfa, 0xff, 0xff, 0xff, 0x58, 0xc3, // 0: push rax; call 0; pop rax; ret
        ], [(0, 8)]);
        let (ans, _) = PanicReader::new(&call_in, &starts).if_valid(0..8, None, 100, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_jump_into_range_from_outside_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let jmp_out = framed(&[
            0xeb, 0x01,       // 0: jmp 3 (helper)
            0xc3,             // 2: ret
            0xeb, 0xfb,       // 3: jmp 0 (entry)
        ], [(0, 3), (3, 5)]);
        let (ans, _) =
            PanicReader::new(&jmp_out, &starts).if_valid(0..3, None, 100, req.clone(), wit.clone());
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );

        #[rustfmt::skip]
        let jcc_out = framed(&[
            0xeb, 0x01,       // 0: jmp 3 (helper)
            0xc3,             // 2: ret
            0x74, 0xfb,       // 3: je 0 (entry)
            0xc3,             // 5: ret
        ], [(0, 3), (3, 6)]);
        let (ans, _) = PanicReader::new(&jcc_out, &starts).if_valid(0..3, None, 100, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_jump_to_adapter_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let jmp_adapter = framed(&[
            0xeb, 0x01,       // 0: jmp 3 (adapter)
            0xc3,             // 2: ret
            0xc3,             // 3: adapter ret
        ], [(0, 3), (3, 4)]);
        let (ans, _) =
            PanicReader::new(&jmp_adapter, &starts).if_valid(0..3, Some(3), 100, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_call_to_adapter_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let to_adapter = framed(&[
            0x50, 0xe8, 2, 0, 0, 0, 0x58, 0xc3, // 0: push rax; call 8 (adapter); pop rax; ret
            0xc3,                               // 8: ret
        ], [(0, 8), (8, 9)]);
        let (ans, _) =
            PanicReader::new(&to_adapter, &starts).if_valid(0..8, Some(8), 100, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_straight_fallthrough_into_range_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        #[rustfmt::skip]
        let fallthrough = framed(&[
            0x90, 0x90,       // 0: nop; nop (falls through into 2!)
            0xeb, 0xfc,       // 2: jmp 0 (helper)
            0xc3,             // 4: ret
        ], [(0, 2), (2, 5)]);
        let (ans, _) = PanicReader::new(&fallthrough, &starts).if_valid(2..5, None, 100, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_call_return_fallthrough_into_range_is_reentry() {
        let (req, wit, starts) = if_valid_inputs();
        // helper at 0..6 calls leaf at 10 (returns), and next ip is 6 (start of entry range 6..10)
        #[rustfmt::skip]
        let call_fallthrough = framed(&[
            0x50, 0xe8, 4, 0, 0, 0, // 0: push rax; call 10 (leaf), next ip = 6!
            0xeb, 0xf8,             // 6: jmp 0 (helper)
            0x58, 0xc3,             // 8: pop rax; ret
            0xc3,                   // 10: leaf ret
        ], [(0, 6), (6, 10), (10, 11)]);
        let (ans, _) =
            PanicReader::new(&call_fallthrough, &starts).if_valid(6..10, None, 100, req, wit);
        assert!(
            matches!(&ans, PanicAnswer::Unknown(g) if g.reason == GapReason::Reentry),
            "{ans:?}"
        );
    }

    #[test]
    fn if_valid_no_exact_range_is_none() {
        let no_exact = framed(&[0x90, 0xc3], [(0, 2)]);
        assert_eq!(no_exact.entry_range(1), None);
    }

    #[test]
    fn if_valid_overlapping_ranges_is_none() {
        let overlap = framed(&[0x90, 0xc3], [(0, 2), (1, 2)]);
        assert_eq!(overlap.entry_range(0), None);
    }
}
