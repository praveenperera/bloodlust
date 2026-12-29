//! Fills the buffer to its last byte, overfills it and unwinds through it, also under Miri

use std::{
    alloc::System,
    cell::Cell,
    mem::MaybeUninit,
    panic::{AssertUnwindSafe, catch_unwind},
};

use bloodlust::{Counting, Limits, Run, Scratch, ScratchFull, check, prepare_counting};
use cache_key::{KeyError, Refused, Request, WORK, batch_keys, build_key, cache_key};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

/// Storage whose first byte has the same alignment in every run, so that sizes are exact
#[repr(align(16))]
struct Buffer<const SIZE: usize>([MaybeUninit<u8>; SIZE]);

impl<const SIZE: usize> Buffer<SIZE> {
    fn new() -> Self {
        Self([MaybeUninit::uninit(); SIZE])
    }
}

const REQUEST: Request<'_> = Request {
    host: "hh",
    target: "/a?b=c",
};

/// Bytes of the key `hh/a?b=c`
const KEY: usize = 8;

/// Six bytes of text and two of padding, one segment of 16 bytes and one parameter of 32
const LISTS: usize = 56;

fn build<'s>(space: &'s Scratch<'_>, work: usize) -> Result<cache_key::Key<'s>, KeyError> {
    let run = check(Limits::NONE, || build_key(space, work, REQUEST, |_| false)).unwrap();
    let Run::Within { value, .. } = run else {
        panic!("a key used the heap");
    };

    value
}

#[test]
fn the_exact_size_is_enough_and_one_byte_less_is_not() {
    prepare_counting().unwrap();
    let mut buffer = Buffer::<{ KEY + LISTS }>::new();

    let space = Scratch::new(&mut buffer.0);
    let key = build(&space, LISTS).unwrap();
    assert_eq!(key.as_bytes(), b"hh/a?b=c");
    assert_eq!((space.peak(), space.used()), (KEY + LISTS, KEY));
    drop(key);
    assert_eq!(space.used(), 0);
    drop(space);

    // without the last byte of the lists, the request is too large, and the key would still fit
    let space = Scratch::new(&mut buffer.0[..KEY + LISTS - 1]);
    let error = build(&space, LISTS - 1).unwrap_err();
    assert_eq!(error, KeyError::Refused(Refused::TooLarge));
    assert_eq!(space.used(), 0);
    drop(space);

    // without the first byte of the key, the lists have the same place as before and still fit
    let space = Scratch::new(&mut buffer.0[1..]);
    let error = build(&space, LISTS).unwrap_err();
    assert_eq!(error, KeyError::Full(ScratchFull));
    assert_eq!((space.peak(), space.used()), (LISTS, 0));
    drop(space);

    // a buffer that is smaller than the lists may be is full before the request is read
    let space = Scratch::new(&mut buffer.0[..LISTS - 1]);
    let error = build(&space, LISTS).unwrap_err();
    assert_eq!(error, KeyError::Full(ScratchFull));
    assert_eq!(space.peak(), 0);
}

const TARGETS: [&str; 5] = [
    "/news/../logo.png?utm_source=mail",
    "/search?q=caf%C3%A9+bar&page=2",
    "/broken?q=100%",
    "/tags?t=b&t=a&lang=en",
    "/",
];

const KEYS: [Result<&str, Refused>; 5] = [
    Ok("h/logo.png"),
    Ok("h/search?page=2&q=caf%C3%A9%20bar"),
    Err(Refused::Malformed),
    Ok("h/tags?lang=en&t=b&t=a"),
    Ok("h/"),
];

#[test]
fn a_full_buffer_keeps_the_finished_keys_and_the_rest_follows() {
    prepare_counting().unwrap();
    let requests = TARGETS.map(|target| Request { host: "h", target });
    // the first batch has room for its list and the first two keys only
    let list = 5 * size_of::<Result<cache_key::Key<'_>, Refused>>();
    let mut buffer = vec![MaybeUninit::uninit(); list + 45 + WORK];
    let mut space = Scratch::new(&mut buffer);
    let mut rest = requests.as_slice();
    let mut expected = KEYS.as_slice();
    let mut lengths = Vec::new();

    while !rest.is_empty() {
        space.reset();
        let run = check(Limits::NONE, || batch_keys(&space, rest)).unwrap();
        let Run::Within { value, .. } = run else {
            panic!("a batch used the heap");
        };
        let keys = value.unwrap();
        assert!(!keys.is_empty());
        for (key, expected) in keys.iter().zip(expected) {
            match (key, expected) {
                (Ok(key), Ok(expected)) => assert_eq!(key.as_bytes(), expected.as_bytes()),
                (key, expected) => assert_eq!(key.as_ref().err(), expected.as_ref().err()),
            }
        }
        lengths.push(keys.len());
        rest = &rest[keys.len()..];
        expected = &expected[keys.len()..];
    }
    // the refused request needs no space for a key, so it still belongs to the first batch
    assert_eq!(lengths, [3, 2]);
}

#[derive(Debug)]
struct Token<'a>(&'a Cell<u32>);

impl Drop for Token<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

#[test]
fn a_panic_drops_every_value_once_and_returns_the_space() {
    prepare_counting().unwrap();
    let dropped = Cell::new(0);
    let mut buffer = Buffer::<{ 2 * WORK }>::new();
    let space = Scratch::new(&mut buffer.0);
    let kept = cache_key(&space, REQUEST).unwrap();
    let used = space.used();

    let panic = catch_unwind(AssertUnwindSafe(|| {
        let tokens = space.try_collect([Token(&dropped), Token(&dropped)]);
        let _token = space.try_box(Token(&dropped)).unwrap();
        // both parameters are in their list when the second one stops the call
        let asked = Cell::new(0);
        let key = build_key(
            &space,
            WORK,
            Request {
                host: "h",
                target: "/?a&b",
            },
            |_| {
                asked.set(asked.get() + 1);
                assert!(asked.get() < 2, "stop at the second parameter");
                false
            },
        );
        drop((key, tokens));
    }))
    .unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"stop at the second parameter")
    );
    assert_eq!(dropped.get(), 3);
    assert_eq!(space.used(), used);

    // the same space goes on as if nothing had happened
    assert_eq!(kept.as_bytes(), b"hh/a?b=c");
    let next = cache_key(&space, REQUEST).unwrap();
    assert_eq!(next.as_bytes(), kept.as_bytes());
    drop((kept, next));
    assert_eq!(space.used(), 0);
}
