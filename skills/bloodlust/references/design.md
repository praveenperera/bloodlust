# Design

Shape the code so that most of it needs no service and little heap. Such code needs fewer changes to pass a contract.

## Start with the workload

Before you write a type or a contract, answer these questions. They decide more than any later tuning.

- How large is the usual input, and how large is the largest one that you accept? Who controls it?
- What does the caller need: every result or the first one, sorted or in any order, now or later?
- How long does each piece of data live, and which threads or tasks touch it?
- What can fail, and what must still be true afterwards?

Choose the algorithm and the storage from the answers, with the help of [Performance](performance.md). Then settle types and ownership, and place contracts last. Don't weaken types, error variants, `linear::run` or a limit to gain speed. Change the design instead.

Hold each guarantee with the simplest tool that can keep it.

| Guarantee | Tool |
|---|---|
| An invalid value or state can't exist | A type with private fields, or an enum |
| Callers can tell the outcomes apart | `Result` or an enum of your own |
| A resource is finished or aborted before a normal return | [`linear::run`](#resources-that-must-be-finished) |
| A resource that is stored, returned or sent still gets finished | [`linear::Duty`](#resources-that-travel) and the checker |
| A call that runs has valid input and an acceptable result | [`requires` and `ensures`](contracts.md#conditions) |
| Core logic reaches no clock, file or other service | `effects()` and the checker |
| A hot path stays off the heap, or below a bound | `no_alloc` or `budget(...)`, see [Contracts](contracts.md) |
| A callback or a frame never waits | [`no_block`](contracts.md#code-that-must-not-wait) and the checker |
| A result has no listed source of variation | [`deterministic`](contracts.md#code-whose-result-must-not-vary) and the checker |
| No path panics, or the stack stays below a bound | `no_panic` or `budget(stack = n)`, and `cargo bloodlust build` on the finished executable |
| A request stops at a fixed amount of temporary storage or charged work | [`Scratch`](performance.md#lists-without-the-heap) or [`Steps`](testing.md#test-both-sides-of-a-limit) |
| The result is right | [Tests](testing.md) |

## Types first

- Parse external data into a type with private fields, once, where it enters the program. Code behind that point takes the type and doesn't check again
- Put each rule in the constructor or the method that owns the state. A caller that sets two fields in the right order is a rule that nobody checks
- Use an enum when only some states have data. `Active { until }` and `Revoked` replace a flag next to an optional time
- Take `self` when a step may happen only once, so the old state is gone afterwards
- Give values that are easy to swap their own types, such as two kinds of ID, or bytes and rows
- Match your own enums without a `_` arm where a new variant needs a decision
- Decide what overflow means for sizes and amounts that come from input. Use `checked_add` where a wrapped or saturated result would be wrong

## API boundaries

- Ask for the least that works, such as `&str`, `&[T]` or `impl Write`. Pass the two values that a function needs instead of the whole configuration
- Return owned data when it outlives the call, and a borrowed view when the caller keeps the source anyway
- Keep wire formats, database rows and command-line arguments at the edge, and convert them to your own types there
- Keep a public type small. Private fields and a few methods can change later, public fields can't
- Let the final program choose the global allocator, the async runtime and the logger. A library should not. A run-time contract in a library also [reaches its users](contracts.md#set-up-the-allocator-and-threads)
- Start with modules in one crate. Split off a crate when it has a stable interface and is useful or testable without the rest

## Errors

- Return `Result` for failures that can happen in a correct program. Panic only for bugs
- Return a named variant for each outcome that callers treat differently, such as missing and forbidden. Never recover one by searching a message
- Never turn a failure into a normal value. A list that could not be read isn't an empty list
- Keep the source error. Use a blanket `From` conversion only when every error of that type means the same thing here. Opening the input and writing the output can both give `io::Error` and still need different answers
- Say what has already changed when an operation fails halfway, and whether the caller can try again
- Keep typed errors until a caller has decided to retry, refuse or give up. Add text for people after that
- Treat `ScratchFull` and `StepsExhausted` as outcomes of your operation, with variants of their own
- Use plain enums for errors on a path with `no_alloc`. A boxed error or a formatted message needs the heap

## Ownership

- Borrow for the operation, and own only what outlives it
- Copy a small result when a borrowed view would keep a much larger buffer alive
- Use `Rc` or `Arc` when several owners need the same lifetime, not to quiet the borrow checker
- Give state that changes together one owner, with one method for each complete change
- Keep a lock guard in the smallest scope. Before you hold one across I/O or an `await`, check who needs that lock to make progress
- Give every thread and task [an owner](#threads-and-tasks)
- `Drop` can't return an error. When a flush or a commit can fail, offer a method that reports it, or use `linear::run`

## Threads and tasks

Decide who owns each task, who stops new ones and who waits after a failure. The checker doesn't follow async code or work that a contract hands to another thread, so the design has to hold this.

- Use scoped threads or `rayon::scope` for computations on borrowed data. Both wait for their work. An error in one job doesn't stop the others, so share a flag that they read
- Await futures directly when they only wait for I/O. `try_join!` returns at the first error and drops the other futures, which stops each one at its current `await`. Spawn when work has to run in parallel or on its own
- Keep spawned tasks in a `JoinSet`, and read every result with `join_next`. It reports a panic apart from an error that the task returned
- Before you return an error, call `shutdown().await` on the set. It aborts the tasks and waits for them. Dropping the set only asks them to stop
- To let tasks end cleanly, signal a `CancellationToken` and then wait for them. A task that never looks at the token keeps running
- Dropping a `JoinHandle` detaches the task, also when a `timeout` owned it. Pass `&mut handle` to `timeout`. When the time is up, abort the task and await the handle
- Take a `Semaphore` permit before you spawn, not inside the task. Otherwise the number of waiting tasks has no limit. `buffer_unordered(n)` limits futures that you don't spawn
- `spawn_blocking` can't be stopped once it runs. Limit how many run, and give long work a flag to read
- A dropped future runs no more code after its current `await`, and `Drop` can't wait. Give cleanup that has to wait to a task that outlives the request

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
