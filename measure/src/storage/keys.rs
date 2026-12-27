//! Cache keys as an ordinary program builds them, and their reference

use std::{alloc::Allocator, hint::black_box, iter, marker::PhantomData};

use cache_key::Request;
use color_eyre::eyre::{Result, ensure};

use super::{Method, Store};
use crate::{noise, worker::Workload};

/// Requests in one pass
const REQUESTS: usize = 1024;

/// Requests in one batch
pub const BATCH: usize = 16;

/// Targets of one batch
pub type Targets = [String; BATCH];

/// Bytes that hold the decoded text of any request here, or any key
pub const LONGEST: usize = 512;

/// Segments or parameters of any request here
const MOST_PARTS: usize = 8;

const HOST: &str = "Example.ORG";
const WORDS: [&str; 8] = [
    "img",
    "news",
    "caf%C3%A9",
    "search",
    "%7euser",
    "a%2Fb",
    "2026",
    "index.html",
];
const NAMES: [&str; 8] = [
    "q",
    "page",
    "utm_source",
    "lang",
    "utm_campaign",
    "sort",
    "w%69dth",
    "tag",
];

/// Request for a target of this workload
pub fn request(target: &str) -> Request<'_> {
    Request { host: HOST, target }
}

/// Says which parameters are not part of a key
pub fn is_tracking(name: &[u8]) -> bool {
    name.starts_with(b"utm_")
}

fn target(index: usize) -> String {
    let mut draws = (0..).map(|draw| noise(20, (index * 64 + draw) as u64) as usize);
    let mut draw = |limit: usize| draws.next().map_or(0, |value| value % limit);

    let mut target = String::new();
    for _ in 0..1 + draw(5) {
        target.push('/');
        target.push_str(match draw(12) {
            0 => ".",
            1 => "..",
            word => WORDS[word % WORDS.len()],
        });
    }
    for parameter in 0..draw(9) {
        target.push(if parameter == 0 { '?' } else { '&' });
        target.push_str(NAMES[draw(NAMES.len())]);
        target.push('=');
        target.push_str(WORDS[draw(WORDS.len())]);
        target.push('+');
    }
    // one request in 64 is malformed
    if draw(64) == 0 {
        target.push_str("%x");
    }

    target
}

/// Returns the targets of every batch in one pass
pub fn batches() -> Vec<Targets> {
    (0..REQUESTS / BATCH)
        .map(|batch| std::array::from_fn(|index| target(batch * BATCH + index)))
        .collect()
}

/// Range of the decoded text
#[derive(Clone, Copy)]
pub struct Span {
    start: usize,
    end: usize,
}

/// Name and value of a parameter
#[derive(Clone, Copy)]
pub struct Parameter {
    name: Span,
    value: Span,
}

/// Lists behind one key, in the storage of `A`
pub struct Lists<A: Allocator> {
    pub text: Vec<u8, A>,
    pub segments: Vec<Span, A>,
    pub parameters: Vec<Parameter, A>,
}

impl<A: Allocator + Copy> Lists<A> {
    /// Creates empty lists
    pub fn new_in(storage: A) -> Self {
        Self {
            text: Vec::new_in(storage),
            segments: Vec::new_in(storage),
            parameters: Vec::new_in(storage),
        }
    }

    /// Creates empty lists with room for the largest request of this workload
    pub fn with_room_in(storage: A) -> Self {
        Self {
            text: Vec::with_capacity_in(LONGEST, storage),
            segments: Vec::with_capacity_in(MOST_PARTS, storage),
            parameters: Vec::with_capacity_in(MOST_PARTS, storage),
        }
    }
}

impl<A: Allocator> Lists<A> {
    /// Empties all lists and keeps their storage
    pub fn clear(&mut self) {
        self.text.clear();
        self.segments.clear();
        self.parameters.clear();
    }
}

/// Builds the same key as the fixture, and adds every value with `M`
///
/// `lists` must be empty. Returns nothing for a malformed request
#[inline(always)]
pub fn build_key<M: Method<L> + Method<K>, L: Allocator, K: Allocator>(
    lists: &mut Lists<L>,
    key: &mut Vec<u8, K>,
    request: Request<'_>,
) -> Option<()> {
    let Lists {
        text,
        segments,
        parameters,
    } = lists;
    let Request { host, target } = request;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = path.strip_prefix('/')?;
    text.reserve_exact(target.len());

    let mut rest = path.split('/').peekable();
    while let Some(part) = rest.next() {
        let mut span = decode::<M, L>(text, part, b'+')?;
        let name = &text[span.start..span.end];
        if name == b"." || name == b".." {
            if name == b".." {
                segments.pop();
            }
            if rest.peek().is_some() {
                continue;
            }
            span.start = span.end;
        }
        M::push(segments, span);
    }

    for part in query.split('&').filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let name = decode::<M, L>(text, name, b' ')?;
        let value = decode::<M, L>(text, value, b' ')?;
        M::push(parameters, Parameter { name, value });
    }
    parameters.retain(|parameter| !is_tracking(&text[parameter.name.start..parameter.name.end]));
    parameters.sort_unstable_by(|left, right| {
        let name = |span: Span| &text[span.start..span.end];
        name(left.name)
            .cmp(name(right.name))
            .then(left.name.start.cmp(&right.name.start))
    });

    let mut length = 0;
    write(host, text, segments, parameters, |_| length += 1);
    key.reserve_exact(length);
    write(host, text, segments, parameters, |byte| M::push(key, byte));

    Some(())
}

fn decode<M: Method<L>, L: Allocator>(text: &mut Vec<u8, L>, part: &str, plus: u8) -> Option<Span> {
    let start = text.len();
    let mut bytes = part.bytes();
    while let Some(byte) = bytes.next() {
        let byte = match byte {
            b'%' => {
                let mut digit = || {
                    let digit = char::from(bytes.next()?).to_digit(16)?;
                    u8::try_from(digit).ok()
                };
                let (high, low) = digit().zip(digit())?;
                high << 4 | low
            }
            b'+' => plus,
            byte => byte,
        };
        M::push(text, byte);
    }

    Some(Span {
        start,
        end: text.len(),
    })
}

fn write(
    host: &str,
    text: &[u8],
    segments: &[Span],
    parameters: &[Parameter],
    mut emit: impl FnMut(u8),
) {
    for byte in host.bytes() {
        emit(byte.to_ascii_lowercase());
    }
    for segment in segments {
        emit(b'/');
        encode(text, *segment, &mut emit);
    }
    for (index, parameter) in parameters.iter().enumerate() {
        emit(if index == 0 { b'?' } else { b'&' });
        encode(text, parameter.name, &mut emit);
        emit(b'=');
        encode(text, parameter.value, &mut emit);
    }
}

fn encode(text: &[u8], span: Span, emit: &mut impl FnMut(u8)) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";

    for byte in &text[span.start..span.end] {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(byte) {
            emit(*byte);
        } else {
            emit(b'%');
            emit(DIGITS[usize::from(byte >> 4)]);
            emit(DIGITS[usize::from(byte & 15)]);
        }
    }
}

/// Builds a key in the plainest way, without any code of the measured versions
fn reference(target: &str) -> Option<String> {
    let decode = |part: &str, plus: char| {
        let mut chunks = part.split('%');
        let mut bytes = chunks.next()?.replace('+', &plus.to_string()).into_bytes();
        for chunk in chunks {
            bytes.push(u8::from_str_radix(chunk.get(..2)?, 16).ok()?);
            bytes.extend(chunk[2..].replace('+', &plus.to_string()).bytes());
        }
        Some(bytes)
    };
    let encode = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| match char::from(*byte) {
                plain @ ('a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '.' | '_' | '~') => {
                    plain.to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect::<String>()
    };

    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let parts = path
        .split('/')
        .skip(1)
        .map(|part| decode(part, '+'))
        .collect::<Option<Vec<_>>>()?;
    let mut segments = Vec::new();
    for part in &parts {
        match part.as_slice() {
            b"." => {}
            b".." => drop(segments.pop()),
            _ => segments.push(format!("/{}", encode(part))),
        }
    }
    if matches!(parts.last().map(Vec::as_slice), Some(b"." | b"..")) {
        segments.push("/".to_owned());
    }

    let mut parameters = query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            Some((decode(name, ' ')?, decode(value, ' ')?))
        })
        .collect::<Option<Vec<_>>>()?;
    parameters.retain(|(name, _)| !name.starts_with(b"utm_"));
    parameters.sort_by(|left, right| left.0.cmp(&right.0));
    let query = parameters
        .iter()
        .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let mark = if query.is_empty() { "" } else { "?" };

    Some(format!("example.org{}{mark}{query}", segments.concat()))
}

/// Batches of cache keys
pub struct KeysWorkload<S>(PhantomData<S>);

/// Requests and storage of one worker
pub struct KeysState<S: Store> {
    store: S::State,
    batches: Vec<Targets>,
    expected: Vec<Option<String>>,
}

impl<S: Store> KeysState<S> {
    fn check(&mut self) -> Result<()> {
        let mut keys = Vec::new();
        for targets in &self.batches {
            S::keys(&mut self.store, targets, |key| {
                keys.push(key.map(<[u8]>::to_vec));
            });
        }
        let expected = self.expected.iter().map(|key| key.as_deref());
        ensure!(
            keys.len() == REQUESTS
                && iter::zip(&keys, expected)
                    .all(|(key, expected)| key.as_deref() == expected.map(str::as_bytes)),
            "a key differs from its reference"
        );

        Ok(())
    }
}

impl<S: Store> Workload for KeysWorkload<S> {
    const OPERATIONS: u64 = REQUESTS as u64;
    type State = KeysState<S>;

    fn state() -> Self::State {
        let expected = (0..REQUESTS).map(|index| reference(&target(index)));

        KeysState {
            store: S::state(),
            batches: batches(),
            expected: expected.collect(),
        }
    }

    fn once(state: &mut Self::State) {
        S::keys(&mut state.store, &state.batches[0], |key| {
            black_box(key);
        });
    }

    fn pass(state: &mut Self::State) -> u64 {
        let mut completed = 0;
        for targets in &state.batches {
            S::keys(&mut state.store, black_box(targets), |key| {
                black_box(key);
                completed += 1;
            });
        }

        completed
    }

    fn verify(state: &mut Self::State) -> Result<()> {
        let refused = state.expected.iter().filter(|key| key.is_none()).count();
        ensure!(
            (1..REQUESTS / 16).contains(&refused),
            "{refused} of the requests are malformed"
        );
        state.check()?;

        // the comparison itself must notice a single wrong byte
        let key = state.expected.iter_mut().flatten().next();
        let right = key.map(|key| std::mem::replace(key, key.replacen('e', "E", 1)));
        ensure!(state.check().is_err(), "a changed byte went unnoticed");
        if let (Some(key), Some(right)) = (state.expected.iter_mut().flatten().next(), right) {
            *key = right;
        }

        state.check()
    }

    fn verify_last(state: &Self::State) -> Result<()> {
        // a batch is gone when it was read, and every pass repeats the verified batches
        S::verify_storage(&state.store)
    }
}
