//! Fills batch after batch in one buffer, and has the mistakes that undo what the library promises
//!
//! Stable Rust accepts all of them. The budget of a run only notices the ones that use the heap,
//! and only when the buffer is full

use std::{
    alloc::{AllocError, Allocator, Global, Layout, System},
    env,
    fs::File,
    hint::black_box,
    mem::MaybeUninit,
    ptr::NonNull,
    time::Instant,
};

use bloodlust::{
    Counting, Limits, Run, Scratch, ScratchFull, ScratchVecExt, check, contract, prepare_counting,
};
use cache_key::{Request, batch_keys};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

/// Host name that knows when it was stored
struct Dated<'a>(&'a str);

impl Drop for Dated<'_> {
    fn drop(&mut self) {
        black_box(Instant::now());
    }
}

/// Scratch space that continues on the heap
struct Spill<'a>(&'a Scratch<'a>);

// SAFETY: a block of the heap is never returned, and every other one goes back to its scratch space
unsafe impl Allocator for Spill<'_> {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        self.0.allocate(layout).or_else(|_| Global.allocate(layout))
    }

    unsafe fn deallocate(&self, _block: NonNull<u8>, _layout: Layout) {}
}

/// Breaks its contract in the destructor of an element
#[contract(effects(), no_alloc(runtime))]
fn stores_a_clock(space: &Scratch<'_>, hosts: &[&str]) -> Result<usize, ScratchFull> {
    let mut dated = Vec::new_in(space);
    for host in hosts {
        dated.try_push(Dated(host))?;
    }

    Ok(dated.iter().map(|host| host.0.len()).sum())
}

/// Breaks its contract when the box closes the file
#[contract(effects(), no_alloc(runtime))]
fn stores_a_file(space: &Scratch<'_>, log: File) -> Result<(), ScratchFull> {
    let _log = space.try_box(log)?;

    Ok(())
}

/// Breaks its contract in the allocator, once the buffer is full
#[contract(effects(), no_alloc(runtime))]
fn spills_in_the_allocator(space: &Scratch<'_>, host: &str) -> usize {
    let mut copy = Vec::new_in(Spill(space));
    copy.extend_from_slice(host.as_bytes());

    black_box(copy).len()
}

/// Breaks its contract where it handles the full buffer
#[contract(effects(), no_alloc(runtime))]
fn spills_in_the_program(space: &Scratch<'_>, host: &str) -> usize {
    match space.try_collect(host.bytes()) {
        Ok(copy) => copy.len(),
        Err(_) => black_box(host.as_bytes().to_vec()).len(),
    }
}

/// Holds its contract, but ends the program when the buffer is full
#[contract(effects(), no_alloc(runtime))]
fn aborts_when_full(space: &Scratch<'_>, host: &str) -> usize {
    let mut copy = Vec::with_capacity_in(host.len(), space);
    copy.extend_from_slice(host.as_bytes());
    copy.push(b'/');

    copy.len()
}

/// Bytes for the lists of one request and all keys of a batch
const BUFFER: usize = 768;

const REQUESTS: &[Request<'_>] = &[
    request("Example.org", "/news/../img/./logo.png?utm_source=mail"),
    request("example.org", "/img/logo%2Epng"),
    request(
        "example.org",
        "/search?q=caf%C3%A9+bar&page=2&utm_medium=post",
    ),
    request("example.org", "/search?page=2&q=caf%c3%a9%20bar"),
    request("example.org", "/broken?q=100%"),
    request("example.org", "/tags?t=b&t=a&lang=en"),
];

const fn request(host: &'static str, target: &'static str) -> Request<'static> {
    Request { host, target }
}

/// Outcome of all batches
#[derive(Debug, Default)]
struct Totals {
    batches: usize,
    /// Keys that differ from the one before in the same batch
    distinct: usize,
    refused: usize,
    /// Most bytes that one batch used
    peak: usize,
}

fn run(buffer: &mut [MaybeUninit<u8>]) -> Result<Totals, ScratchFull> {
    let mut space = Scratch::new(buffer);
    let mut totals = Totals::default();
    let mut rest = REQUESTS;
    while !rest.is_empty() {
        // this only compiles because nothing of the last batch is in use
        space.reset();
        let keys = batch_keys(&space, rest)?;
        if keys.is_empty() {
            return Err(ScratchFull);
        }

        let mut last = None;
        for key in &keys {
            match key {
                Ok(key) => {
                    totals.distinct += usize::from(last != Some(key.as_bytes()));
                    last = Some(key.as_bytes());
                }
                Err(_) => totals.refused += 1,
            }
        }
        totals.batches += 1;
        totals.peak = totals.peak.max(space.peak());
        rest = &rest[keys.len()..];
    }

    Ok(totals)
}

/// Runs one of the functions that only look like they keep their contract
fn run_control(space: &Scratch<'_>, name: &str, input: &str) -> usize {
    match name {
        "--clock" => stores_a_clock(space, &[input]).unwrap(),
        "--file" => {
            stores_a_file(space, File::open(input).unwrap()).unwrap();
            0
        }
        "--allocator" => spills_in_the_allocator(space, input),
        "--program" => spills_in_the_program(space, input),
        "--abort" => aborts_when_full(space, input),
        _ => {
            panic!("usage: cache-key [--clock | --file | --allocator | --program | --abort <text>]")
        }
    }
}

fn main() {
    prepare_counting().unwrap();
    let mut buffer = [MaybeUninit::uninit(); BUFFER];
    let mut arguments = env::args().skip(1);
    if let Some((name, input)) = arguments.next().zip(arguments.next()) {
        let length = run_control(&Scratch::new(&mut buffer), &name, &input);
        println!("{length} bytes");
        return;
    }

    let run = check(Limits::NONE, || run(&mut buffer)).unwrap();
    let Run::Within { value, usage } = run else {
        panic!("a batch used the heap: {run:?}");
    };
    let Totals {
        batches,
        distinct,
        refused,
        peak,
    } = value.unwrap();
    println!(
        "{distinct} keys and {refused} refused in {batches} batches, {} heap requests, {peak} of {BUFFER} bytes",
        usage.requests()
    );
}
