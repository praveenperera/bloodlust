# Contracts and budgets

## Is a contract worth it?

Use one where a regression would hurt and is easy to miss in review.

- A hot loop, a frame, or an audio callback that must not allocate
- Parsing, pricing, or a decision that must not read a clock, a file, or the environment
- One function that is allowed to use a service, while the code around it isn't
- A copy or a render step whose heap use must stay below a known bound

Skip it for glue, setup code, and functions whose whole job is I/O. A few contracts at the top of important call trees cover the helpers below them. Every contract needs a reviewed line in the expectation file, so don't annotate everything.

Settle the [algorithm and storage](performance.md) first. A contract keeps a design from getting worse, and can't make a slow one fast. A runtime guard costs a little on every call, so put it on the function that handles a batch and not on a tiny helper that runs for each item.

Each clause promises only what its row below says. `effects()` alone still allows shared state, atomics, locks and panics, so add `no_block`, `no_panic` or `deterministic` when you need them. No clause shows that a result is right for every input. [Test](testing.md) that.

## Choose the clause

| You want | Write | Stable Rust | `cargo bloodlust check` |
|---|---|---|---|
| Check inputs and results in every build | `requires(n < 255), ensures(\|r\| r == n + 1)` | Panics on failure | Records both checks as `not-run` |
| Only the named services are reachable | `effects(clock)`, or `effects()` for none | Checks the syntax only | Follows every call |
| No heap request, guarded in every build | `effects(), no_alloc` | Panics after a call that made one | Fails when a request is possible |
| No heap request, without any setup | `effects(), no_alloc(static)` | Checks the syntax only | Fails when a request is possible |
| A bounded number or size of requests | `effects(), budget(allocations = 1, bytes = 4096)` | Panics after a call that went over | Reports a bound, and leaves the limit to the runtime |
| A bounded number of buffer copies | `effects(), budget(copies = 1)`, or `no_copy` for none | Checks the syntax only | Fails when a path can copy more |
| No wait for a lock, a thread, a timer or I/O | `effects(), no_block` | Checks the syntax only | Fails when an operation may wait |
| No listed source of variation, such as addresses or hash order | `effects(), deterministic` | Checks the syntax only | Fails when an operation may vary |
| A bounded stack for a call | `effects(), budget(stack = 2048)` | Checks the syntax only | Leaves it to `cargo bloodlust build`, which judges the finished executable |
| No path to a panic | `effects(), no_panic` | Checks the syntax only | Leaves it to `cargo bloodlust build`, which judges the finished executable |
| No panic for valid calls | `effects(), requires(n > 0), no_panic(if_valid)` | Checks the input on every call | `cargo bloodlust build` can give a conditional guarantee |
| Work that the caller's budget limits | `effects(), steps` | `Steps` limits the charged work | Fails when a cycle can skip the charge |
| The value and the numbers instead of a panic | `check(limits, \|\| ...)` | Returns `Run` | Doesn't judge it |

Only contracts with just conditions can omit `effects(...)`. The services are `fs`, `net`, `stdio`, `clock`, `env`, and `process`. Leave out `no_alloc` and a heap `budget` when you make no claim about the heap. The checker then judges only the services, and notes possible allocation in its JSON file.

Prefer zero when it's possible, because it's the only heap limit that the checker judges. Take `no_alloc(static)` only where the checker runs in CI, because nothing else enforces it. Use `check` in tests, for measurements, and where the caller needs the value even though the call went over.

## Conditions

After 0.3.3, use `requires` before the body and `ensures` on every normal return, including `?`. Use distinct parameter names, including in macros. Use integers, booleans, shared slice lengths, checked arithmetic and lossless conversions. Use references for other arguments and an owned `Copy` result with `ensures`. Input names keep their entry values. For Kani, put `#[requires_fn(valid)]` below the contract. The helper returns a primitive boolean. Assume `valid(n)` only in the callee proof. Assert it in each caller, run the real function and require coverage of entry, return and boundaries.

With `requires` alone, a failure points to the contract. Add `#[track_caller]` to report the caller for both the check and the body. With `ensures`, only the checks track the caller. A `deterministic` function fails with `BL108` if every frame from the contract to `Location::caller()` tracks the caller. Converting a tracked function to a function pointer breaks this chain. A trait object forwards the caller only if the trait method tracks it.

## Copy and step limits

Since 0.3.1, `no_copy` and `budget(copies = n)` need the checker. They cover all paths, including cleanup. A copy limit alone needs no allocator setup. A call to `to_vec` counts once even for a long slice. Cloning the elements can copy more buffers. The checker also reports a bound for heap requests when it can prove one. A higher bound leaves a positive heap limit to the runtime.

Since 0.3.1, collecting `a.iter().copied()`, `a.iter().cloned()` or `s.bytes()` counts once per destination collection, even through `take` or `rev`. For example, `unzip` into two vectors counts twice. A user iterator defines its own output, even if its `next` method forwards a `Copied` iterator. A loop with `push`, `s.chars().collect()`, `a.iter().map(|x| *x).collect()` and exchanging two slices with `swap_with_slice` do not count. Arrays are values. Cloning a `Box<[T; N]>` can allocate without a buffer copy. Check for copies inside each element too.

Since 0.3.1, `steps` requires a successful charge on every cycle, including recursion. With `ensures`, give the function a direct budget parameter, because a field of `self` does not qualify. Take a `Steps` argument from the caller and use `steps.tick()?` before repeating the work. A charge helper with `ensures` can cause `BL105`. Charge in the loop itself or use a helper without `ensures`. A failed charge does not count. Read the assumptions in the report for library loops that are bounded by their inputs.

The checker does not look inside the global allocator. When a result lists `allocator-internals`, copy limits and `steps` assume that every heap request ends and copies nothing except the contents of a block it resizes. Review a `GlobalAlloc` of your own for loops and copies.

## Code that must not wait

`budget(stack = n)` is newer than 0.3.3. It limits the bytes that a call uses with everything that it calls, in one executable on x86-64 Linux. It suits a thread with a small stack or a callback. Put it on the outermost function that has to fit, because the code of an inlined function belongs to its caller. The function cannot be generic or async. A path that can panic has no bound, and neither has the guard of plain `no_alloc`, so write `no_alloc(static)` and use `get` instead of an index. See [Checking](checking.md#stack-limits). Include `effects(...)` with a stack limit. The checks and the closure of `ensures` count toward it. With `ensures` or `#[track_caller]`, the larger bound of the direct call and the function pointer adapter counts. The adapter of a `dyn Fn` call belongs to the caller and can copy large arguments, so pass those by reference. A condition that can still panic leaves the bound unknown.

`no_panic` is newer than 0.3.3 and also needs `cargo bloodlust build`. It includes both `requires` and `ensures` if their panic paths remain. A pass means that no call in that executable starts a panic, not even one that is caught. It does not exclude an abort, an endless loop or running out of memory. Use `get`, `checked_div`, `try_reserve` and patterns instead of an index, `/`, `push` and `unwrap`. Sorting, formatting, locks and most trait objects don't pass. See [Checking](checking.md#no-panic).

`no_block` is newer than 0.3.3. It suits an audio callback, a frame or an executor thread. Pair it with `no_alloc`, because the clause does not look inside the global allocator. It sets no time limit, and a loop that spins passes.

- Replace `lock()` with `try_lock()` and handle the case that the lock is taken
- `mpsc` channels fail even with `try_recv` and `send`, because they take a lock inside. Use a ring buffer with atomics
- Move files, sockets, printing and `JoinHandle::join` to another thread. Waking that thread with `unpark` passes
- Watch destructors. Dropping a `File` or the last end of a channel can wait too
- A generic contract leaves calls on its parameters to the caller. Check a concrete caller

## Code whose result must not vary

`deterministic` is newer than 0.3.3. It suits a cache key, a simulation step, a codec or generated output. A pass means "no listed sources of variation". Use those words, and never say that the checker proved the function deterministic.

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

A contract needs a safe, synchronous function or method with a body and the Rust ABI. Type, lifetime and const parameters and `impl Trait` arguments work. A `const fn` can use `effects` and `no_alloc(static)`.

A generic contract checks the body with its declared bounds. Read the operations listed under `through its caller`. To check those implementations too, put a contract on a concrete caller. Use one as well for copy limits and `steps` when the caller's code runs inside, because their cost is unknown in the generic function. The checker follows the possible library implementations of `to_vec`, `extend_from_slice`, slice comparisons, sorting and collecting from a slice. A `Copy` type can still have a hand-written `Clone`, so `to_vec` can give an unknown copy count. To copy elements directly, use `slice.iter().copied().collect::<Vec<_>>()`. For `to_string` on a generic `Display` or `collect` on an arbitrary iterator, a concrete caller can resolve an unknown.

## Set up the allocator and threads

Code with only `effects(...)`, `no_alloc(static)`, `linear` or `Scratch` needs no setup. `no_alloc`, a heap `budget`, and `check` need two things, or they stop before the body runs.

1. The final executable wraps its existing global allocator in `Counting`, once. Each test, example, and benchmark is an executable of its own
2. Every thread that enters a budget calls `prepare_thread()` first

```rust
use std::thread;

use bloodlust::{Counting, contract, prepare_thread};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

struct Mixer {
    gain: i16,
}

impl Mixer {
    #[contract(effects(), no_alloc)]
    fn mix(&self, samples: &mut [i16]) {
        for sample in samples {
            *sample = sample.saturating_mul(self.gain);
        }
    }
}

fn main() {
    prepare_thread().expect("Counting is the global allocator");

    let mixer = Mixer { gain: 2 };
    let (mut left, mut right) = ([1, 2, 3], [20_000, 5, 6]);
    mixer.mix(&mut left);
    thread::scope(|scope| {
        scope.spawn(|| {
            // a prepared parent does not prepare its children
            prepare_thread().expect("Counting is the global allocator");
            mixer.mix(&mut right);
        });
    });
    assert_eq!((left, right), ([2, 4, 6], [i16::MAX, 10, 12]));
}
```

- A test runner starts each test on its own thread, so call `prepare_thread()` in every test that enters a budget
- Prepare the workers of a pool in its start hook, such as `start_handler` in Rayon or `on_thread_start` in Tokio
- A budget sees only its own thread. Work handed to a pool isn't counted

**In a library,** `no_alloc` and a heap `budget` reach your users: a call panics in every program that doesn't install `Counting`. Publish contracts with `effects(...)`, alone or with `no_alloc(static)`. They cost nothing at run time and need only `bloodlust = { version = "0.3", default-features = false, features = ["contract"] }`. For guards in your own tests, put `no_alloc` or `budget` behind an optional feature with `#[cfg_attr(feature = "contracts", bloodlust::contract(effects(), no_alloc))]`, and turn that feature on in the check and in your tests.

**In an application,** `no_alloc` and a heap `budget` stay active in release builds. A call that breaks its limit panics in production, and `Counting` adds work to every heap request of the program. Say so when you add one. If a panic there is worse than the allocation, use `no_alloc(static)` and run the checker in CI.

| Message | Cause |
|---|---|
| `this thread is not prepared` | The thread didn't call `prepare_thread()` |
| `the probe allocation was not observed` | This executable has no `Counting` allocator, wraps it twice, or has two versions of `bloodlust`. See `cargo tree -d` |

## Measure, then choose a limit

Never guess a budget. Run the real function through `check` with the largest input that it accepts, in the profile you ship. First remove requests that aren't needed, then take the limit from a bound that the input can't exceed, such as a type that refuses more.

```rust
use std::{alloc::System, fmt::Write};

use bloodlust::{Counting, Limits, Run, Usage, check, contract, prepare_thread};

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
#[contract(effects(), budget(allocations = 1, bytes = 2048))]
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
    prepare_thread().expect("Counting is the global allocator");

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

Keep a test that goes over the limit, so you know that the budget works.

```rust,should_panic
use std::alloc::System;

use bloodlust::{Counting, contract, prepare_thread};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

#[contract(effects(), budget(allocations = 1, bytes = 4096))]
fn copy_frame(frame: &[u8]) -> Vec<u8> {
    frame.to_vec()
}

fn main() {
    prepare_thread().expect("Counting is the global allocator");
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
