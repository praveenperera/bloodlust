//! Cache keys of a proxy, built for a batch of requests in one buffer that the worker reuses
//!
//! Requests that mean the same get the same key. The path has no `.` and `..`, the parameters are
//! sorted by name, those that only track a visitor are gone, and every escape has one spelling
//!
//! Each request needs decoded text, a list of path segments and a list of parameters. Their types
//! differ, and their lengths are only known at the end. Borrowed slices would need a guess for
//! each of them. Here they share the storage that one request may use, and the keys take the rest

// the pinned Miri compiler predates stabilization of the scratch allocator API
#![cfg_attr(miri, feature(allocator_api))]

use bloodlust::{Scratch, ScratchFull, ScratchVecExt, contract};

/// Bytes that the lists of one request may use, before it counts as too large
pub const WORK: usize = 512;

/// Parts of a request that select a response
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// Host name in any case
    pub host: &'a str,
    /// Path and query as they were sent
    pub target: &'a str,
}

/// Problem of one request, which more storage for keys does not solve
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The target does not start with a slash, or `%` is not followed by two hexadecimal digits
    Malformed,
    /// The lists of the request do not fit the storage that one request may use
    TooLarge,
}

/// Reason why there is no key
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// The request itself cannot have a key
    Refused(Refused),
    /// The request is fine, but the buffer has no space left
    Full(ScratchFull),
}

impl From<Refused> for KeyError {
    fn from(refused: Refused) -> Self {
        Self::Refused(refused)
    }
}

/// Normalized host, path and query
#[derive(Debug)]
pub struct Key<'s, const SLOTS: usize = 4>(Vec<u8, &'s Scratch<'s, SLOTS>>);

impl<const SLOTS: usize> Key<'_, SLOTS> {
    /// Returns the text of the key, which is always ASCII
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Outcome for each request from the front, up to the first one that has to wait
pub type Keys<'s> = Vec<Result<Key<'s>, Refused>, &'s Scratch<'s>>;

/// Range of the decoded text
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}

#[derive(Clone, Copy)]
struct Parameter {
    name: Span,
    value: Span,
}

/// Builds the key of one request
///
/// # Errors
///
/// Fails when the request is malformed or too large, or when the buffer is full. The buffer then
/// has as much space as before
#[contract(effects(), no_alloc(runtime))]
pub fn cache_key<'s>(space: &'s Scratch<'_>, request: Request<'_>) -> Result<Key<'s>, KeyError> {
    build_key(space, WORK, request, |name| name.starts_with(b"utm_"))
}

/// Builds as many keys as fit, and keeps them when the buffer is full
///
/// A shorter result than the input means that the rest needs a new batch. A refused request has
/// its place in the result and does not stop the others
///
/// # Errors
///
/// Fails when the buffer cannot even hold the list
#[contract(effects(), no_alloc(runtime))]
pub fn batch_keys<'s>(
    space: &'s Scratch<'_>,
    requests: &[Request<'_>],
) -> Result<Keys<'s>, ScratchFull> {
    let mut keys: Keys<'s> = Vec::new_in(space);
    keys.try_reserve_exact(requests.len())
        .map_err(|_| ScratchFull)?;
    for request in requests {
        let key = match cache_key(space, *request) {
            Ok(key) => Ok(key),
            Err(KeyError::Refused(refused)) => Err(refused),
            Err(KeyError::Full(_)) => break,
        };
        keys.try_push(key)?;
    }

    Ok(keys)
}

/// Builds a key with at most `work` bytes for its lists, without the parameters that `ignore` names
///
/// # Errors
///
/// Fails like [`cache_key`]
pub fn build_key<'s, const SLOTS: usize>(
    space: &'s Scratch<'_, SLOTS>,
    work: usize,
    request: Request<'_>,
    ignore: impl Fn(&[u8]) -> bool,
) -> Result<Key<'s, SLOTS>, KeyError> {
    let work = space.scope_with_limit(work).map_err(KeyError::Full)?;
    let parts = Parts::parse(&work, request, ignore)?;

    // the lists stay in use while the key is written next to them
    let mut length = 0;
    parts
        .write(|_| {
            length += 1;
            Ok::<_, ScratchFull>(())
        })
        .map_err(KeyError::Full)?;
    let mut key = Vec::new_in(space);
    key.try_reserve_exact(length)
        .map_err(|_| KeyError::Full(ScratchFull))?;
    parts
        .write(|byte| key.try_push(byte).map_err(ScratchFull::from))
        .map_err(KeyError::Full)?;

    Ok(Key(key))
}

/// Everything that is known about a request before its key is written
struct Parts<'w, 'a, const SLOTS: usize> {
    host: &'a str,
    text: Vec<u8, &'w Scratch<'w, SLOTS>>,
    segments: Vec<Span, &'w Scratch<'w, SLOTS>>,
    parameters: Vec<Parameter, &'w Scratch<'w, SLOTS>>,
}

impl<'w, 'a, const SLOTS: usize> Parts<'w, 'a, SLOTS> {
    fn parse(
        work: &'w Scratch<'_, SLOTS>,
        request: Request<'a>,
        ignore: impl Fn(&[u8]) -> bool,
    ) -> Result<Self, Refused> {
        let Request { host, target } = request;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let path = path.strip_prefix('/').ok_or(Refused::Malformed)?;

        // decoding never makes a text longer
        let mut text = Vec::new_in(work);
        text.try_reserve_exact(target.len())
            .map_err(|_| Refused::TooLarge)?;

        let mut segments = Vec::new_in(work);
        let mut rest = path.split('/').peekable();
        while let Some(part) = rest.next() {
            let mut span = decode(&mut text, part, b'+')?;
            let name = &text[span.start..span.end];
            if name == b"." || name == b".." {
                if name == b".." {
                    segments.pop();
                }
                if rest.peek().is_some() {
                    continue;
                }
                // a path that ends with one of them names a directory, like one that ends with `/`
                span.start = span.end;
            }
            segments.try_push(span).map_err(|_| Refused::TooLarge)?;
        }

        let mut parameters = Vec::new_in(work);
        for part in query.split('&').filter(|part| !part.is_empty()) {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            let name = decode(&mut text, name, b' ')?;
            let value = decode(&mut text, value, b' ')?;
            parameters
                .try_push(Parameter { name, value })
                .map_err(|_| Refused::TooLarge)?;
        }
        parameters.retain(|parameter| !ignore(&text[parameter.name.start..parameter.name.end]));
        // the order of values with the same name can matter, and a stable sort needs the heap
        parameters.sort_unstable_by(|left, right| {
            let name = |span: Span| &text[span.start..span.end];
            name(left.name)
                .cmp(name(right.name))
                .then(left.name.start.cmp(&right.name.start))
        });

        Ok(Self {
            host,
            text,
            segments,
            parameters,
        })
    }

    /// Passes on each byte of the key, until `emit` fails
    fn write<E>(&self, mut emit: impl FnMut(u8) -> Result<(), E>) -> Result<(), E> {
        for byte in self.host.bytes() {
            emit(byte.to_ascii_lowercase())?;
        }
        for segment in &self.segments {
            emit(b'/')?;
            self.encode(*segment, &mut emit)?;
        }
        for (index, parameter) in self.parameters.iter().enumerate() {
            emit(if index == 0 { b'?' } else { b'&' })?;
            self.encode(parameter.name, &mut emit)?;
            emit(b'=')?;
            self.encode(parameter.value, &mut emit)?;
        }

        Ok(())
    }

    fn encode<E>(&self, span: Span, emit: &mut impl FnMut(u8) -> Result<(), E>) -> Result<(), E> {
        const DIGITS: &[u8; 16] = b"0123456789ABCDEF";

        for byte in &self.text[span.start..span.end] {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(byte) {
                emit(*byte)?;
            } else {
                emit(b'%')?;
                emit(DIGITS[usize::from(byte >> 4)])?;
                emit(DIGITS[usize::from(byte & 15)])?;
            }
        }

        Ok(())
    }
}

/// Appends a part of the target without its escapes, and with `plus` for each plus sign
fn decode<const SLOTS: usize>(
    text: &mut Vec<u8, &Scratch<'_, SLOTS>>,
    part: &str,
    plus: u8,
) -> Result<Span, Refused> {
    let start = text.len();
    let mut bytes = part.bytes();
    while let Some(byte) = bytes.next() {
        let byte = match byte {
            b'%' => {
                let mut digit = || {
                    let digit = char::from(bytes.next()?).to_digit(16)?;
                    u8::try_from(digit).ok()
                };
                let (high, low) = digit().zip(digit()).ok_or(Refused::Malformed)?;
                high << 4 | low
            }
            b'+' => plus,
            byte => byte,
        };
        text.try_push(byte).map_err(|_| Refused::TooLarge)?;
    }

    Ok(Span {
        start,
        end: text.len(),
    })
}
