# Contracts and budgets

## Is a contract worth it?

Use one where a regression would hurt and is easy to miss in review.

- A hot loop, a frame, or an audio callback that must not allocate
- Parsing, pricing, or a decision that must not read a clock, a file, or the environment
- One function that is allowed to use a service, while the code around it isn't
- A copy or a render step whose heap use must stay below a known bound

Skip it for glue, setup code, and functions whose whole job is I/O. A few contracts at the top of important call trees cover the helpers below them. Every contract needs a reviewed line in the expectation file, so don't annotate everything.

Settle the [algorithm and storage](performance.md) first. A contract keeps a design from getting worse, and can't make a slow one fast. Since 0.6.0, a contract adds no code unless it has `runtime` or a condition. Those cost a little on every call, and so does each `steps.tick()` that you write, so put them on the function that handles a batch and not on a tiny helper that runs for each item.

Each clause promises only what its row below says. `effects()` alone still allows shared state, atomics, locks and panics, so add `no_block`, `no_panic` or `deterministic` when you need them. No clause shows that a result is right for every input. [Test](testing.md) that.

## Choose the clause

| You want | Write | Stable Rust | `cargo bloodlust check` |
|---|---|---|---|
| Check inputs and results in every build | `requires(n < 255), ensures(\|r\| r == n + 1)` | Panics on failure | Records both checks as `not-run` |
| Only the named services are reachable | `effects(clock)`, or `effects()` for none | Checks the syntax only | Follows every call |
| No heap request | `effects(), no_alloc` | Checks the syntax only | Fails when a request is possible |
| A bounded number of requests | `effects(), budget(allocations = 1)` | Checks the syntax only | Fails when a path can make more, or when it can't tell |
| No heap request, also checked on each call | `effects(), no_alloc(runtime)` | Panics after a call that made one | Fails when a request is possible |
| A bounded size, or a count that the checker can't limit | `effects(), budget(allocations = 1, bytes = 4096, runtime)` | Panics after a call that went over | Reports a bound, and leaves the limit to the runtime |
| A bounded number of buffer copies | `effects(), budget(copies = 1)`, or `no_copy` for none | Checks the syntax only | Fails when a path can copy more |
| No wait for a lock, a thread, a timer or I/O | `effects(), no_block` | Checks the syntax only | Fails when an operation may wait |
| No listed source of variation, such as addresses or hash order | `effects(), deterministic` | Checks the syntax only | Fails when an operation may vary |
| A bounded stack for a call | `effects(), budget(stack = 2048)` | Checks the syntax only | Leaves it to `cargo bloodlust build`, which judges the finished executable |
| No path to a panic | `effects(), no_panic` | Checks the syntax only | Leaves it to `cargo bloodlust build`, which judges the finished executable |
| No panic for valid calls | `effects(), requires(n > 0), no_panic(if_valid)` | Checks the input on every call | `cargo bloodlust build` can give a conditional guarantee |
| Work that the caller's budget limits | `effects(), steps` | `Steps` limits the charged work | Fails when a cycle can skip the charge |
| The value and the numbers instead of a panic | `check(limits, \|\| ...)` | Returns `Run` | Doesn't judge it |

Only contracts with just conditions can omit `effects(...)`. The services are `fs`, `net`, `stdio`, `clock`, `env`, and `process`. Leave out `no_alloc` and a heap `budget` when you make no claim about the heap. The checker then judges only the services, and notes possible allocation in its JSON file.

Prefer `no_alloc` when it's possible, then `budget(allocations = n)`. Run the checker in CI, because without `runtime` nothing else enforces them. Add `runtime` only for a size, for a count that the checker can't limit, such as a request in a loop, or where nobody runs the checker. Use `check` in tests, for measurements, and where the caller needs the value even though the call went over.

Before 0.6.0, `no_alloc` and a heap `budget` always checked each call at run time, only `no_alloc(static)` did not, and `prepare_counting` was called `prepare_thread`. Read the version in `Cargo.lock` first.

## Conditions

Since 0.4.0, use `requires` before the body and `ensures` on every normal return, including `?`. Use distinct parameter names, including in macros. Use integers, booleans, shared slice lengths, checked arithmetic and lossless conversions. Use references for other arguments and an owned `Copy` result with `ensures`. Input names keep their entry values. For Kani, put `#[requires_fn(valid)]` below the contract. The helper returns a primitive boolean. Assume `valid(n)` only in the callee proof. Assert it in each caller, run the real function and require coverage of entry, return and boundaries.

With `requires` alone, a failure points to the contract. Add `#[track_caller]` to report the caller for both the check and the body. With `ensures`, only the checks track the caller. A `deterministic` function fails with `BL108` if every frame from the contract to `Location::caller()` tracks the caller. Converting a tracked function to a function pointer breaks this chain. A trait object forwards the caller only if the trait method tracks it.

## Copy and step limits

Since 0.3.1, `no_copy` and `budget(copies = n)` need the checker. They cover all paths, including cleanup. A copy limit alone needs no allocator setup. A call to `to_vec` counts once even for a long slice. Cloning the elements can copy more buffers. The checker also reports a bound for heap requests when it can prove one. Since 0.6.0, `budget(allocations = n)` fails with `BL111` when the bound is above the limit or a loop can repeat a request, and with `BL201` when the checker can't follow a call. In a generic function, a limit above zero has to include the caller's work, so it often fails. `no_alloc` leaves that work to the caller. With `runtime`, a higher bound leaves the limit to the runtime.

Since 0.3.1, collecting `a.iter().copied()`, `a.iter().cloned()` or `s.bytes()` counts once per destination collection, even through `take` or `rev`. For example, `unzip` into two vectors counts twice. A user iterator defines its own output, even if its `next` method forwards a `Copied` iterator. A loop with `push`, `s.chars().collect()`, `a.iter().map(|x| *x).collect()` and exchanging two slices with `swap_with_slice` do not count. Arrays are values. Cloning a `Box<[T; N]>` can allocate without a buffer copy. Check for copies inside each element too.

Since 0.3.1, `steps` requires a successful charge on every cycle, including recursion. With `ensures`, give the function a direct budget parameter, because a field of `self` does not qualify. Take a `Steps` argument from the caller and use `steps.tick()?` before repeating the work. A charge helper with `ensures` can cause `BL105`. Charge in the loop itself or use a helper without `ensures`. A failed charge does not count. Read the assumptions in the report for library loops that are bounded by their inputs.

The checker does not look inside the global allocator. When a result lists `allocator-internals`, copy limits and `steps` assume that every heap request ends and copies nothing except the contents of a block it resizes. Review a `GlobalAlloc` of your own for loops and copies.

## Code that must not wait

Since 0.4.0, `budget(stack = n)` limits the bytes that a call uses with everything that it calls, in one executable on x86-64 Linux. It suits a thread with a small stack or a callback. Put it on the outermost function that has to fit, because the code of an inlined function belongs to its caller. The function cannot be generic or async. A path that can panic has no bound, and neither has the guard of `no_alloc(runtime)`, so leave out `runtime` and use `get` instead of an index. See [Checking](checking.md#stack-limits). Include `effects(...)` with a stack limit. The checks and the closure of `ensures` count toward it. With `ensures` or `#[track_caller]`, the larger bound of the direct call and the function pointer adapter counts. The adapter of a `dyn Fn` call belongs to the caller and can copy large arguments, so pass those by reference. A condition that can still panic leaves the bound unknown.

Since 0.4.0, `no_panic` excludes panics and also needs `cargo bloodlust build`. It includes both `requires` and `ensures` if their panic paths remain. A pass means that no call in that executable starts a panic, not even one that is caught. It does not exclude an abort, an endless loop or running out of memory. Use `get`, `checked_div`, `try_reserve` and patterns instead of an index, `/`, `push` and `unwrap`. Sorting, formatting, locks and most trait objects don't pass. See [Checking](checking.md#no-panic).

`no_block` works since 0.4.0. It suits an audio callback, a frame or an executor thread. Pair it with `no_alloc`, because the clause does not look inside the global allocator. It sets no time limit, and a loop that spins passes.

- Replace `lock()` with `try_lock()` and handle the case that the lock is taken
- `mpsc` channels fail even with `try_recv` and `send`, because they take a lock inside. Use a ring buffer with atomics
- Move files, sockets, printing and `JoinHandle::join` to another thread. Waking that thread with `unpark` passes
- Watch destructors. Dropping a `File` or the last end of a channel can wait too
- A generic contract leaves calls on its parameters to the caller. Check a concrete caller

## Code whose result must not vary

`deterministic` works since 0.4.0. It suits a cache key, a simulation step, a codec or generated output. A pass means "no listed sources of variation". Use those words, and never say that the checker proved the function deterministic.

A plain read uses the input, even when it reads atomic storage through `as_ptr` or `ptr::read`. A conflicting unsynchronized write would cause undefined behavior. Atomic operations, including relaxed loads, and fences still fail.

- Replace `HashMap` and `HashSet` with `BTreeMap`, `BTreeSet` or a sorted `Vec`. A fixed hasher does not help, because even a lookup fails
- Pass in the time, a seed or a setting as an argument. A declared service such as `effects(clock)` still fails the clause
- Use integers or fixed point. Float arithmetic fails, while comparisons and `to_bits` pass
- Compare values and not addresses. `ptr::eq`, `Rc::ptr_eq`, `{:p}` and sorting raw pointers fail
- Keep `Arc`, atomics, locks and `LazyLock` out of the function. Take `&T` instead of `Arc<T>`
- Reserve storage with `reserve` or `with_capacity`. `try_reserve` and `try_push` fail, because their result depends on the storage that is left
- Do not turn values with padding into bytes. Write each field with `to_le_bytes`
- A generic contract leaves calls on its parameters to the caller. Check a concrete caller

## Where it can go

A contract needs a safe, synchronous function or method with a body and the Rust ABI. Type, lifetime and const parameters and `impl Trait` arguments work. A `const fn` can use every clause that adds no code, such as `effects`, `no_alloc` and `budget(allocations = n)`.

A generic contract checks the body with its declared bounds. Read the operations listed under `through its caller`. To check those implementations too, put a contract on a concrete caller. Use one as well for allocation limits, copy limits and `steps` when the caller's code runs inside, because their cost is unknown in the generic function. The checker follows the possible library implementations of `to_vec`, `extend_from_slice`, slice comparisons, sorting and collecting from a slice. A `Copy` type can still have a hand-written `Clone`, so `to_vec` can give an unknown copy count. To copy elements directly, use `slice.iter().copied().collect::<Vec<_>>()`. For `to_string` on a generic `Display` or `collect` on an arbitrary iterator, a concrete caller can resolve an unknown.

## Set up the allocator and threads

Only `runtime` limits and `check` need a setup. Skip this section for everything else. They need two things, or they stop before the body runs.

1. The final executable wraps its existing global allocator in `Counting`, once. Each test, example, and benchmark is an executable of its own
2. Every thread that enters such a call uses `prepare_counting()` first

```rust
use std::thread;

use bloodlust::{Counting, contract, prepare_counting};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

struct Mixer {
    gain: i16,
}

impl Mixer {
    #[contract(effects(), no_alloc(runtime))]
    fn mix(&self, samples: &mut [i16]) {
        for sample in samples {
            *sample = sample.saturating_mul(self.gain);
        }
    }
}

fn main() {
    prepare_counting().expect("Counting is the global allocator");

    let mixer = Mixer { gain: 2 };
    let (mut left, mut right) = ([1, 2, 3], [20_000, 5, 6]);
    mixer.mix(&mut left);
    thread::scope(|scope| {
        scope.spawn(|| {
            // a prepared parent does not prepare its children
            prepare_counting().expect("Counting is the global allocator");
            mixer.mix(&mut right);
        });
    });
    assert_eq!((left, right), ([2, 4, 6], [i16::MAX, 10, 12]));
}
```

- A test runner starts each test on its own thread, so call `prepare_counting()` in every test that enters a `runtime` limit
- Prepare the workers of a pool in its start hook, such as `start_handler` in Rayon or `on_thread_start` in Tokio
- A budget sees only its own thread. Work handed to a pool isn't counted

**In a library,** a `runtime` limit reaches your users: a call panics in every program that doesn't install `Counting`. Publish contracts without it. They cost nothing at run time and need only `bloodlust = { version = "0.6", default-features = false, features = ["contract"] }`. For guards in your own tests, put the `runtime` limit behind an optional feature with `#[cfg_attr(feature = "contracts", bloodlust::contract(effects(), no_alloc(runtime)))]`, and turn that feature on in the check and in your tests.

**In an application,** a `runtime` limit stays active in release builds. A call that breaks it panics in production, and `Counting` adds work to every heap request of the program. Say so when you add one. If a panic there is worse than the allocation, leave out `runtime` and run the checker in CI.

| Message | Cause |
|---|---|
| `this thread is not prepared` | The thread didn't call `prepare_counting()` |
| `the probe allocation was not observed` | This executable has no `Counting` allocator, wraps it twice, or has two versions of `bloodlust`. See `cargo tree -d` |

## Measure, then choose a limit

For a number of requests, read the bound that `cargo bloodlust check` or [`facts`](checking.md) prints, and take the lowest limit that you mean to keep. For a size, never guess. Run the real function through `check` with the largest input that it accepts, in the profile you ship. First remove requests that aren't needed, then take the limit from a bound that the input can't exceed, such as a type that refuses more.

```rust
use std::{alloc::System, fmt::Write};

use bloodlust::{Counting, Limits, Run, Usage, check, contract, prepare_counting};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

const MAX_ROWS: usize = 64;
const MAX_NAME: usize = 20;
/// A name, a space, a `u32`, and a line break
const MAX_ROW_BYTES: usize = MAX_NAME + 12;

/// Rows that stay within the bounds above
struct Table<'a>(&'a [(&'a str, u32)]);

impl<'a> Table<'a> {
    fn new(rows: &'a [(&'a str, u32)]) -> Option<Self> {
        let fits = rows.len() <= MAX_ROWS && rows.iter().all(|(name, _)| name.len() <= MAX_NAME);
        fits.then_some(Self(rows))
    }
}

/// Grows again and again while it writes
fn render_growing(table: &Table<'_>) -> String {
    let mut out = String::new();
    write_rows(&mut out, table);
    out
}

/// Reserves once, and takes its budget from the bounds of a table: 64 rows of 32 bytes
#[contract(effects(), budget(allocations = 1, bytes = 2048, runtime))]
fn render(table: &Table<'_>) -> String {
    let mut out = String::with_capacity(table.0.len() * MAX_ROW_BYTES);
    write_rows(&mut out, table);
    out
}

fn write_rows(out: &mut String, table: &Table<'_>) {
    for (name, count) in table.0 {
        writeln!(out, "{name} {count}").expect("writing to a string cannot fail");
    }
}

/// Counts the requests of one call without stopping it
fn measure<T>(body: impl FnOnce() -> T) -> Usage {
    match check(Limits::requests(u64::MAX), body) {
        Ok(Run::Within { usage, .. }) => usage,
        Ok(_) => panic!("no limit was set, so the accounting is incomplete"),
        Err(error) => panic!("not measured: {error}"),
    }
}

fn main() {
    prepare_counting().expect("Counting is the global allocator");

    let rows = [("twenty-characters-ab", u32::MAX); MAX_ROWS + 1];
    assert!(Table::new(&rows).is_none());
    let table = Table::new(&rows[1..]).expect("64 rows fit");
    assert!(measure(|| render_growing(&table)).requests() > 1);

    let usage = measure(|| render(&table));
    println!(
        "render: {} request, {} bytes",
        usage.requests(),
        usage.bytes()
    );
}
```

```text
render: 1 request, 2048 bytes
```

Each `alloc` and `realloc` is one request, and a `realloc` adds its whole new size. Freeing gives nothing back, so this isn't peak memory. Destructors of parameters run after the count has ended, but the checker still judges them.

Keep a test that goes over a `runtime` limit, so you know that it works.

```rust,should_panic
use std::alloc::System;

use bloodlust::{Counting, contract, prepare_counting};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

#[contract(effects(), budget(allocations = 1, bytes = 4096, runtime))]
fn copy_frame(frame: &[u8]) -> Vec<u8> {
    frame.to_vec()
}

fn main() {
    prepare_counting().expect("Counting is the global allocator");
    assert_eq!(copy_frame(&[7; 4096]).len(), 4096);
    copy_frame(&[7; 6000]);
}
```

```text
bloodlust: contract budget exceeded in `demo::copy_frame`: 6000 of 4096 allowed bytes
```

**Observed:** what these calls requested on this thread, in this build. **Not proven:** other inputs and paths. The panic comes after the body, so the allocation and everything else that the body did has already happened.

## Repair a failure without weakening the contract

Find the operation at the end of the path, then change the code.

| The contract reaches | Do this |
|---|---|
| The clock | Take an `Instant`, a `Duration`, or a sample as an argument |
| A file, a socket, or the environment | Load and parse it in the caller, and pass bytes or a config type |
| `println!` or a logger | Return the value, and print it in the caller |
| `Vec`, `String`, or `format!` under `no_alloc` | Write into a slice from the caller and return the length, or build the lists in a [`Scratch`](performance.md#lists-without-the-heap). Do formatting outside |
| A map or list that adds missing entries under `no_alloc` | Add them in the caller first. Pass a slice with one slot for each, and update it by index |
| `Vec::with_capacity(0)` under `no_alloc` | Use `Vec::new()`. The checker doesn't track the number, so it reports a possible request |
| `sort` under `no_alloc` | Use `sort_unstable`, because `sort` takes a buffer from the heap for long slices |
| `ok_or(error)` with `BL201` | Use `ok_or_else(\|\| error)`. An unused error is dropped, and another variant can hold a boxed error |
| A dropped `io::Error` | Return the error to the caller |
| A parameter with a destructor | Borrow it |
| `dyn Trait` or a function pointer | Call a generic helper with a concrete type or a closure. A `&dyn Trait` made from one concrete type in the same function also passes |
| `HashMap::new()` or `HashSet::new()` with `BL101` for `fs` | The default hasher can read `/dev/urandom`. Pass in the table, or declare `effects(fs)` when the contract permits file access. Use a fixed hasher only for trusted keys |
| `insert`, `entry` or `reserve` with `BL102` | Growth can allocate. Pass a populated table in for lookups under `no_alloc`. When allocation is allowed, `try_reserve` lets you handle a failed request |
| A new thread | Start it in the caller, and put the contract on the work that it does |
| The first use of a `OnceLock`, `LazyLock`, or thread local | The checker follows the initializer. Run it in the caller when it needs more than the contract allows |

Loosen a contract only when the function is meant to do more now. Change the contract and the expectation file together, and name the change in your summary, so that a person can refuse it. Never delete a contract, raise a limit to the last measured number, or catch the panic to get a green run.

A contract is no sandbox. It finds mistakes in code that you build, and doesn't stop hostile code, unsafe code, or a linked C library. Use the isolation of the operating system for those.
