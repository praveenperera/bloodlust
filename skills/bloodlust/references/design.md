# Design

Shape the code so that most of it needs no service and little heap. Contracts then hold on the first run.

## Types first

- Parse external data into a type with private fields, once, where it enters the program
- Use an enum when only some states have data. `Active { until }` and `Revoked` replace a flag next to an optional time
- Return a named variant for each outcome that callers treat differently. Never recover one by searching a message
- Borrow for the operation, and own only what outlives it

## Services as arguments

Files, network, standard streams, clock, environment, and processes belong at the edge of the program. Read them there and pass the result in.

```rust
use std::time::{Duration, Instant};

use bloodlust::contract;

enum Session {
    Active { until: Instant },
    Revoked,
}

#[contract(effects())]
fn is_open(session: &Session, now: Instant) -> bool {
    match session {
        Session::Active { until } => now < *until,
        Session::Revoked => false,
    }
}

fn main() {
    let now = Instant::now();
    let until = now + Duration::from_secs(60);

    assert!(is_open(&Session::Active { until }, now));
    assert!(!is_open(&Session::Active { until }, until));
    assert!(!is_open(&Session::Revoked, now));
}
```

When code has to call a service in the middle of its work, take a narrow trait of your own as a generic parameter, such as `Clock` with one method. Pass the real one in `main` and a fixed one in tests. A trait shows the dependency, but any function can still call `Instant::now()` directly. Only the checker finds that.

## Resources that must be finished

Use `linear::run` when forgetting the last step loses data or leaves something open, such as a file to commit, a transaction, or an encoder. If dropping is a correct end, use a plain `Drop` type.

A value that is stored, returned or sent to a thread cannot stay in one scope. [Give it a duty](#resources-that-travel) instead.

```rust
use bloodlust::linear::{Abort, Closed, Open, Outcome, Resource, run};

/// Lines that only count once they are committed
struct Journal {
    name: String,
    lines: Vec<String>,
}

#[derive(Debug, PartialEq)]
enum JournalError {
    NoName,
    EmptyLine,
}

/// Every way in which nothing was saved
#[derive(Debug, PartialEq)]
enum SaveError {
    Open(JournalError),
    Commit(JournalError),
    Aborted {
        cause: Abort<JournalError>,
        cleanup: Result<(), JournalError>,
    },
}

/// All that a scope can do with the journal
struct Lines<'a>(&'a mut Vec<String>);

impl Lines<'_> {
    fn append(&mut self, line: &str) -> Result<(), JournalError> {
        if line.is_empty() {
            return Err(JournalError::EmptyLine);
        }
        self.0.push(line.to_owned());
        Ok(())
    }
}

impl Resource for Journal {
    type Output = String;
    type Error = JournalError;
    type View<'a> = Lines<'a>;

    fn view(&mut self) -> Lines<'_> {
        Lines(&mut self.lines)
    }

    fn finish(self) -> Result<String, JournalError> {
        Ok(format!("{}: {}", self.name, self.lines.join(", ")))
    }

    fn abort(self) -> Result<(), JournalError> {
        Ok(())
    }
}

/// The only way to open a journal, so nobody holds one outside a scope
///
/// The outer error means that it could not be opened, and then `body` does not run
fn journal(
    name: &str,
    body: impl for<'id> FnOnce(Open<'id, Journal>) -> Closed<'id, Journal>,
) -> Result<Outcome<String, JournalError>, JournalError> {
    if name.is_empty() {
        return Err(JournalError::NoName);
    }
    let journal = Journal {
        name: name.to_owned(),
        lines: Vec::new(),
    };
    Ok(run(journal, body))
}

/// Uses `?` freely, because it returns a plain `Result`
fn write_all(mut lines: Lines<'_>, input: &[&str]) -> Result<(), JournalError> {
    for line in input {
        lines.append(line)?;
    }
    Ok(())
}

fn save(name: &str, input: &[&str]) -> Result<String, SaveError> {
    let outcome = journal(name, |mut open| match write_all(open.view(), input) {
        Ok(()) => open.finish(),
        Err(error) => open.abort(Abort::Failed(error)),
    });
    match outcome.map_err(SaveError::Open)? {
        Outcome::Finished(committed) => committed.map_err(SaveError::Commit),
        Outcome::Aborted { cause, cleanup } => Err(SaveError::Aborted { cause, cleanup }),
    }
}

fn main() {
    assert_eq!(
        save("log", &["start", "stop"]),
        Ok("log: start, stop".to_owned())
    );
    assert_eq!(save("", &[]), Err(SaveError::Open(JournalError::NoName)));
    assert_eq!(
        save("log", &["start", ""]),
        Err(SaveError::Aborted {
            cause: Abort::Failed(JournalError::EmptyLine),
            cleanup: Ok(()),
        })
    );
}
```

Keep the constructor private to the module of the adapter, and never return `&mut Self` from `view`. Both would let a caller avoid the scope.

- Abort with `Abort::Failed(error)` after an error, and with `Abort::Cancelled` when the caller chose to stop
- `finish` takes the resource, so `abort` never runs after a failed `finish`. Clean up inside `finish` before you return its error

Stable Rust rejects a scope that drops the handle or leaves early.

```rust,compile_fail
use bloodlust::linear::{Outcome, Resource, run};

fn forget<R: Resource>(resource: R) -> Outcome<R::Output, R::Error> {
    run(resource, |open| drop(open))
}

fn leave<R: Resource>(resource: R, step: Result<(), R::Error>) -> Outcome<R::Output, R::Error> {
    run(resource, |open| {
        step?;
        open.finish()
    })
}

fn main() {}
```

```text
error[E0308]: mismatched types
error[E0277]: the `?` operator can only be used in a closure that returns `Result` or `Option`
```

**Proven:** safe code that returns normally from `run` has called `finish` or `abort` on that resource once. **Not proven:** that `finish` succeeded, that the caller handled the `Outcome`, or what happens on a panic, `process::exit`, or an endless loop. Match on every `Outcome`. If the resource needs cleanup after a panic, put it in `Drop` too.

## Resources that travel

After 0.3.3, `linear::Duty` in a struct marks a value that has to be finished wherever it goes. A dropped one panics at run time, and `cargo bloodlust check` reports each path that can lose one, without a contract.

```rust
use bloodlust::linear::{Duty, drain};

#[derive(Debug)]
pub struct EmptyUpload;

pub struct Upload {
    rows: Vec<String>,
    duty: Duty,
}

impl Upload {
    pub fn open(rows: Vec<String>) -> Self {
        let duty = Duty::new();
        Self { rows, duty }
    }

    pub fn finish(self) -> Result<usize, EmptyUpload> {
        // the upload is over either way, so the duty ends before the step that can fail
        let Self { rows, duty } = self;
        duty.fulfil();
        if rows.is_empty() {
            return Err(EmptyUpload);
        }
        Ok(rows.len())
    }

    pub fn abort(self) {
        self.duty.fulfil();
    }
}

fn main() {
    let upload = Upload::open(vec!["row".to_owned()]);
    assert_eq!(upload.finish().unwrap(), 1);
    drain(vec![Upload::open(Vec::new())], Upload::abort);
}
```

- Keep the field private and offer few functions that end the value. Fulfil the duty only there
- Never use `?` while an open value is in scope. Let a helper borrow it and return the `Result`, then end the value in both arms of a `match`
- If a failed finish can be tried again, return `Unfinished { value, error }`
- End a `Vec` with `drain` or `try_drain`, not with a `for` loop. Take an `Option` field out with `let Self { upload, .. } = self;`, not with `take()`. Build arrays element by element and sort keys instead of the values. End a value in a method that takes `self`, not in `Drop`
- Hand values to scoped threads with `linear::Queue`, then `drain` its `into_rest()`. A channel or a spawned closure can drop them
- Avoid `Rc`, `Arc`, `Box<dyn Trait>`, statics and futures around such a value. In async code, call a function that is not async to create and finish the value. Finishing it before the first `await` in an `async fn` still gives `BL202`
- End a `BufWriter` with `linear::finish_writer`

## Lists without the heap

Pick the simplest storage that fits.

- **A slice from the caller** for one or two results whose length you can compute first
- **`Scratch`** for several lists or boxes whose lengths are only known at the end. It lends a fixed buffer to the standard `Vec` and `Box`
- **A list on the heap that you `clear` and use again** when allocating is acceptable. It can't have `no_alloc`

Keep a list and `clear` it instead of making a new one when you can. That was the fastest choice on the heap and in `Scratch`, where kept lists take about the same time as on the heap with `push` and `extend`. A list in `Scratch` can be kept until its `Scratch` is reset or its scope ends.

```rust
use std::{alloc::System, mem::MaybeUninit};

use bloodlust::{Counting, Scratch, ScratchFull, ScratchVecExt, contract, prepare_thread};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

/// Lists that borrow the buffer of the caller
struct Batch<'s> {
    levels: Vec<i32, &'s Scratch<'s>>,
    /// Positions of the samples below zero
    refused: Vec<usize, &'s Scratch<'s>>,
}

#[contract(effects(), no_alloc)]
fn sort_out<'s>(space: &'s Scratch<'_>, samples: &[i32]) -> Result<Batch<'s>, ScratchFull> {
    let mut levels = Vec::new_in(space);
    let mut refused = Vec::new_in(space);
    for (position, &sample) in samples.iter().enumerate() {
        if sample < 0 {
            refused.try_push(position)?;
        } else {
            levels.try_push(sample)?;
        }
    }
    Ok(Batch { levels, refused })
}

fn main() {
    prepare_thread().expect("Counting is the global allocator");

    let mut buffer = [MaybeUninit::uninit(); 64];
    let mut space = Scratch::new(&mut buffer);
    let batch = sort_out(&space, &[5, -1, 7]).expect("three samples fit");
    assert_eq!((&*batch.levels, &*batch.refused), (&[5, 7][..], &[1][..]));
    drop(batch);

    // the whole buffer is free again
    space.reset();
    assert_eq!(sort_out(&space, &[1; 17]).err(), Some(ScratchFull));
}
```

- Create the buffer once, outside the contract, such as `Box::new_uninit_slice(size)`. A `Scratch` stays on its thread, so give each worker one
- Treat `ScratchFull` as an ordinary outcome, such as refusing one request. Never continue on the heap, because that breaks `no_alloc`
- `push`, `extend`, `Vec::with_capacity_in` and `Box::new_in` end the program when the buffer is full. Use `try_push`, `try_extend`, `try_extend_from_slice`, `try_collect` and `try_box`. The checker notes every place that can still end the program
- `scope_with_limit(bytes)` lends a part of the buffer to one step, so a bad input can't use up the rest
- Choose the size from `peak()` after your largest input on a generous buffer. Never search for the smallest size that works, because a slightly larger one can fail. A list that grows with another one behind it moves, and needs room for both copies
- Call `try_reserve_exact(count)?` before a loop when you know the count or a good guess. A list with enough room never moves, and long loops get much faster, also `try_extend` with a `filter`. Skip it for lists of one to three values
- Use `sort_unstable`. `sort` takes a buffer from the heap for long lists

**Proven:** nothing in the buffer outlives it or a `reset`. **Not proven:** that the buffer is large enough.

## Performance from the first pass

- Reserve from a bound that you trust. Cap a size that comes from input before you reserve it
- Create a buffer once, and `clear` it between batches
- Move setup such as compiling a pattern or building an index out of the loop
- Write into a slice from the caller when a function must not allocate. An ordinary `Vec::push` can always grow, so the checker refuses it under `no_alloc` even after `reserve`. For several lists, see [Lists without the heap](#lists-without-the-heap)
- Look up a borrowed key, and create an owned one only on a miss
- Hash trusted keys with `ahash::AHashMap`. Keep the standard hasher for keys that someone outside can choose
- Pass a map or set into a function with `effects()`. Creating one with the standard hasher can need `fs` for its seed. For trusted keys, a fixed `BuildHasherDefault<DefaultHasher>` avoids that. Growth can still allocate
- Consider `compact_str::CompactString` for many short strings and `smallvec::SmallVec` for lists that are nearly always short. Both allocate when they outgrow their inline space, and larger inline space costs more on every move
- Use `mimalloc` as the global allocator of a new executable where it's supported. A library never sets one

A test can hold such a claim. Here a second pass over known words requests nothing.

```rust
use std::{alloc::System, collections::HashMap};

use bloodlust::{Counting, Limits, Run, check, prepare_thread};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

fn count(counts: &mut HashMap<String, u32>, text: &str) {
    for word in text.split_whitespace() {
        if let Some(count) = counts.get_mut(word) {
            *count += 1;
        } else {
            counts.insert(word.to_owned(), 1);
        }
    }
}

fn main() {
    prepare_thread().expect("Counting is the global allocator");

    let mut counts = HashMap::new();
    count(&mut counts, "to be or not to be");

    let again = check(Limits::NONE, || count(&mut counts, "to be or not"));
    assert!(matches!(again, Ok(Run::Within { .. })), "{again:?}");
    assert_eq!(counts["to"], 3);
}
```

`no_alloc` on `count` would fail the check, because the code for a new word can allocate. To declare it, give each key an index while you parse, reserve one slot for each, and let the hot function update a slice of slots.

Fewer requests don't prove a faster program. Measure time on a fixed input before you claim a speedup.
