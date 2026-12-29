# Rules and limits

What Bloodlust checks, what it trusts, and where it stops.

## Five kinds of answer

Keep these apart when you read a result. Only the first one is a guarantee of the language.

| Answer | What it covers | What it does not cover |
|---|---|---|
| **Type guarantee** | Safe code that enters `linear::run` can only return normally with the receipt of a finish or an abort of that scope | Panics, process exit, endless loops, unsafe code, raw owners outside a scope and what the adapter itself does |
| **Static finding** | A function can reach an operation that its contract excludes, or a crate can lose a value that [must be finished](#values-that-must-be-finished), in the build that was checked | A pass is conditional on that compiler, target, profile and feature set, on the rules below and on the [trust assumptions](#trust-assumptions). It is no formal proof and no security boundary |
| **Runtime result** | What one call requested on one thread, or that a [`linear::Duty`](obligations.md) was dropped before it was fulfilled | Other inputs and other calls. A budget notices excess after it happened. It prevents nothing and rolls nothing back. A duty is silent in [these cases](obligations.md#what-is-not-noticed) |
| **Unknown** (`BL201`) | A call or fact could not be resolved | It is neither a pass nor evidence of a violation |
| **Unsupported** (`BL202`) | The code uses a form outside the implemented contract | It is neither a pass nor evidence of a violation |

A broken build, a missing report or a crash of the checker is a tool failure with exit status 2. It says nothing about the contracts.

A contract does not say that a function always returns the same result, or that it is isolated from other threads. Only [`no_panic`](#no-panic) says something about panics. Shared state, atomics and locks are allowed, unless [`no_block`](#waiting) excludes the locks that can wait or [`deterministic`](#sources-of-variation) excludes all of them.

## What each part of a contract checks

| Clause | Stable Rust | `cargo bloodlust check` |
|---|---|---|
| [`requires` and `ensures`](#conditions) | Panic on a false input or result check, also in release builds | Records each condition as `run-time`, `not-run` |
| `effects(...)` | Syntax only | Declare every service the function reaches within the [static check](#generic-functions-and-methods) |
| No allocation clause | No claim | Allocation is reported in the result file, but never judged |
| `no_alloc`, `budget(allocations = 0)` | Syntax only | No heap request within the [static check](#generic-functions-and-methods) |
| `budget(allocations = n)` | Syntax only | Requires a finite [bound on requests](counts.md#limit-heap-requests) on every path, including unwinding |
| `no_alloc(runtime)`, or a zero limit with `runtime` | Panics after the body when it made a request | No heap request within the [static check](#generic-functions-and-methods) |
| `budget(allocations = n, bytes = m, runtime)` with positive limits | Panics after the body when it went over a limit | Reports bounds on requests. A bound over the limit is a note |
| `no_copy`, `budget(copies = n)` | Syntax only | Requires a finite [copy bound](counts.md) on every path, including unwinding |
| `steps` | Each explicit charge can return `StepsExhausted` | [Checks every cycle](counts.md#check-every-loop) and rejects fresh budgets |
| `no_block` | Syntax only | No known operation that may [wait](#waiting) for a lock, another thread, a timer or I/O |
| `deterministic` | Syntax only | No listed [source of variation](#sources-of-variation), such as an address, hash order, an atomic or float arithmetic |
| `budget(stack = n)` | Syntax only | Not judged. [`cargo bloodlust build`](cli.md#build) judges it in the finished executable |
| `no_panic` | Syntax only | Not judged. [`cargo bloodlust build`](cli.md#build) judges it in the finished executable |
| `no_panic(if_valid)` | Needs `requires` in the same contract | The same executable check for calls that meet `requires` |

No clause asks for the check of [values that must be finished](#values-that-must-be-finished). It covers the whole crate.

A frame that allocates only for some inputs passes at run time until such an input arrives. The static check reports it for every input. `fixtures/conditional-growth` shows both.

## Conditions

```rust
use bloodlust::contract;

#[contract(requires(n <= 4096), ensures(|end| u32::from(end) == 7 + u32::from(n)))]
fn frame_end(mut n: u16) -> u16 {
    n += 7;
    n
}
```

Here `frame_end(4096)` returns 4103. A call with 4097 panics before the body runs. The result check uses the original `n`. It runs after the body's locals drop on every normal exit, including `return`, `?`, `Err` and the final expression. It does not run during a panic. A failure names the function and condition.

With `requires` alone, a failure points to the contract. Add `#[track_caller]` to point to the caller instead. This also affects the body, including `Location::caller()`, indexing and `unwrap()`. With `ensures`, the macro tracks the caller for both checks and keeps the body in its own untracked closure. A function pointer or an untracked trait method can still report the function site.

Write at most one of each clause. Combine tests with `&&`, `||` and `!`. Evaluation stops as soon as the answer is known. Use parentheses to group expressions. A constant or import in the body cannot hide an input from a condition.

- Read a named primitive integer or `bool` input, with its type written as `u32` and not as `core::primitive::u32`, or the length of a shared slice with `xs.len()`. You can use `mut` parameters. Use distinct parameter names, even in a macro. For `requires` and `ensures` alone, you can use `&self` or `&mut self` on a method and leave the receiver out of the condition (`no_panic(if_valid)` does not support receivers).
- Compare values of the same type. Use integer or boolean literals and lossless conversions such as `u32::from(n)`. Give a literal inside a conversion a suffix. Arithmetic with `+`, `-`, `*`, `/` and `%` is checked. Overflow or division by zero anywhere in an evaluated expression fails the whole condition, even inside a negation. The body keeps its own arithmetic rules.
- Give the result a new name or use `|_|`. Compare primitive results, or test a `Result` with `is_ok()` or `is_err()`, or an `Option` with `is_some()` or `is_none()`. There are no user functions, overloaded operators, macros, casts or indexing in conditions.
- With `ensures`, pass only integers, booleans and references. Return an owned `Copy` value. The macro uses a closure to catch normal exits. It rejects explicit `#[track_caller]`, borrowed return types, `impl Trait` results and `-> !` with this clause. Use an ordinary synchronous Rust function with a body. A `const fn` cannot run these checks.

Only a contract made entirely of conditions may omit `effects(...)`. It makes no source claim. Add `effects()` to ask the checker to exclude services. All source checks include the guards under the usual rules for panic handling. No check assumes a condition holds. See [counts](counts.md) and the [Kani recipe](verification.md#conditions).

Include `effects(...)` when you combine a condition with a [stack limit](#stack-limits). The bound includes the checks and the body inside the `ensures` closure. If a check can still panic in the executable, the bound is unknown. A source pass or a Kani proof cannot supply a missing stack bound.

## Stack limits

`budget(stack = n)` limits the bytes of stack that a call uses, together with everything that it calls. It fits next to the other limits, as in `budget(allocations = 4, stack = 2048)`. The limit exists only for [`cargo bloodlust build`](cli.md#build). The program has no guard for it.

```rust
#[contract(effects(), no_alloc, budget(stack = 256))]
fn decode(packet: &[u8; 32], mask: u8) -> Option<u32> {
```

The compiler decides how much stack a function needs, so only the machine code of one file can answer. A pass holds for calls of this function in that file. It says nothing about another build, even of the same source.

- The count starts at the first instruction of the function. The return address, and arguments that the caller puts on its stack, belong to the caller
- With `#[track_caller]` or `ensures`, the compiler can add an adapter for calls through a function pointer, or for a method of a trait object. The checker counts the larger of the direct and adapter bounds. If either is unknown, the limit has no bound
- **A call through `dyn Fn`, `dyn FnMut` or `dyn FnOnce` uses another adapter, which belongs to the caller.** Every function has one, and it can copy large arguments: for a `[u64; 64]` it used 512 bytes in one release build. The limit does not count it. Pass a function pointer or a reference to the data, or put the limit on a function that makes such a call where the compiler can see the target
- **Code that was inlined into a caller belongs to the limit of that caller.** The compiler can also make further copies of a small function, for example in another crate. The limit is about the copy that `build` keeps in the file for it. Put the limit on the outermost function that has to fit, such as the entry of a thread or a callback
- To choose the size of a thread, add what the standard library and the kernel use before and next to your function. Signal handlers can run on the same stack
- A path that can panic has no bound today, because the panic hook can run any code. An index, a division or `unwrap` that the compiler cannot rule out gives an unknown. Use `get`, checked arithmetic or a fixed size
- The guard of a `runtime` limit can panic. Leave `runtime` out next to a stack limit
- Recursion, calls through function pointers and most trait objects, and calls of dynamic libraries have no bound. For a large copy or cleared memory, the compiler calls `memcpy` or `memset` of the C library
- Code without optimization rarely has a bound

A function with a stack limit needs one body. The macro refuses type and const parameters and `impl Trait` arguments, and the checker refuses a method of a generic `impl` and an `async fn`. Put the limit on a function that calls the generic one with fixed types. Coverage and profiling builds, `-C linker-plugin-lto` and other targets than x86-64 Linux are refused.

[How the bound is found](architecture.md#stack-bounds-of-an-executable) describes the method and its assumptions.

## No panic

`no_panic` says that a call of this function in one finished executable cannot start or resume a Rust panic, not even one that it would catch itself. [`cargo bloodlust build`](cli.md#build) judges it, and the program has no guard for it. It includes any check of `requires` or `ensures` that can still panic. For example, `requires(n > 0)` on a `u64` input can fail with zero. The compiler can remove `ensures(|r| r == n)` from a function that returns `n`.

```rust
#[contract(effects(), no_alloc, budget(stack = 256), no_panic)]
fn reading(packet: &[u8; 32], index: usize) -> Option<u8> {
```

The source rarely shows whether a check can fail. `packet[index & 31]` has a check that the compiler removes, so the answer comes from the machine code of the shipped file. A pass holds for this file only, and another compiler or another option can bring a check back.

| Result | Meaning |
|---|---|
| `pass` | Every instruction that a call can reach was followed, and none starts a panic |
| `conditional` | The caller must meet `requires`. The output gives one input that meets it |
| `FAIL` with `BL110` | Some path leads to the start of a panic. The output lists the source lines that the checker can trace |
| `UNKNOWN` with `BL201` | Some code could not be followed. This never becomes a pass |

Use `no_panic(if_valid)` when the caller has to supply valid arguments.

```rust
#[contract(effects(), requires(n + 1 > 1), no_panic(if_valid))]
fn reading(n: u8) -> u8 {
    n
}
```

Here `1` is a valid input. Both `0` and `255` still panic in every build. At `255` the addition fails. Only the failure of this call's own `requires` is left out of the panic check. A failing `ensures`, an assertion in the body or a callee's input check still counts, even if the callee has the same condition. A stack limit still includes every guard.

The result is at best `conditional`, even if the compiler removes the check. The caller must meet the condition on each call. The checker tries up to 256 inputs for at most eight parameters. It can use primitive integers, booleans and lengths of shared slices of those types (not `&self` or `&mut self`). It can miss a valid input. If a parameter is unsupported, no valid input is found, the program defines a Rust function with a fixed symbol name (`no_mangle` or `export_name`), or a call back into this function cannot be ruled out, the result is `UNKNOWN`. This includes recursion, calls through unresolved function pointers and unreviewed operations. In the last two cases another path to a panic in the machine code is still a finding.

**Neither guarantee promises that the program keeps running.** Neither excludes an abort, a failed allocation that ends the process, an endless loop, a signal, too little stack, or a panic in another thread that the function started. With `panic = "abort"`, a path to a panic is still a finding.

What to expect in practice:

- An index, a division, `unwrap`, `RefCell::borrow_mut` or `copy_from_slice` is a finding unless the compiler can show that it never fails. Use `get`, `checked_div`, `try_borrow_mut`, or a condition that the compiler understands
- Allocation is judged by the code that is there. `Vec::push` can panic when the capacity overflows, and a failed allocation calls a hook that the program can replace. `try_reserve` and `pop` pass with the system allocator
- `sort` and `sort_unstable` are findings, because they panic when an order contradicts itself. The machine code does not show that the order of integers never does
- `format!` is a finding because it can panic when a formatter returns an error. `write!` through an unresolved trait object or function pointer is unknown. So are `Mutex::lock`, most trait objects, system calls and functions of other libraries
- The C library is known for copying, comparing and filling memory. Calls to `malloc` and related functions are unknown if the executable imports or defines an allocator hook. Before glibc 2.34 these hooks could run program code. The version recorded for `malloc` does not tell the checker which glibc will run
- The checker recognizes specific versions of numeric functions such as `sin` and, from glibc 2.29 on, `exp`, `ln` and `powf`. Others, such as `atan2`, can call `matherr` in the program. Numeric imports are also unknown when the executable supplies `__errno_location`, `memset` or `memmove`, which older math libraries can call
- Plain `no_panic` allows recursion and long loops when all of their code is known
- The guard of a `runtime` limit can panic, so it is a finding. Leave `runtime` out
- A build without optimization has checks for arguments that never fail. Use `--release`
- A program without the standard library, with its own `#[panic_handler]`, gets no answer, because the compiler can copy a short handler into any function

The functions that can have the clause are the same as for a [stack limit](#stack-limits), and so are the refused builds. Code that was inlined into a caller belongs to that caller.

[How a panic is recognized](architecture.md#find-the-start-of-a-panic) describes the method and its assumptions.

## Facts without contracts

[`facts`](cli.md#facts) covers the functions and methods with bodies in one compiled target, closures that the checker can follow, and concrete instances reached in that build. It cannot predict the instances that another crate will use. The definition of a generic function lists the work left to its caller. A generic closure shares its caller context. Its list can include work done only by the enclosing function. For a concrete instance or closure with several known inputs, the report combines the possible facts and takes the larger bound for each count. A missing bound stays unknown.

Counts cover prefixes, including an unwind or a call that never returns. An existing heap guard can reduce the requests counted on a normal return to a caller. The function's own prefix bound still includes requests before the guard checks the result. Only a heap limit with `runtime` adds such a guard, and suggested contracts have none.

Async functions, async blocks and async closures are gaps. Other unsupported forms include unsafe functions, functions with another ABI and default bodies in trait declarations. A closure that the walk cannot reach gets `not-followed`. It can still run, for example on another thread. A closure in an array length, an enum discriminant or a const argument cannot run, so `facts` leaves it out. If the walk stops early, an unreached closure gets `expansion-cap` because the missing calls could lead to it. The whole-target walk allows 200,000 instances and 1,000,000 edges. It starts with the local definitions and follows calls in breadth-first order. If the walk reaches a limit, the text counts affected entries, including gaps. Contract checks still allow 50,000 instances and 250,000 edges. A local body cut off at a limit is a gap. A limit in a dependency leaves an unknown at the call. A gap or an unknown cannot establish absence of work.

## Generic functions and methods

Put a contract on a function, an inherent method, an associated function or a method in a trait implementation. The checker examines the definition even if nothing calls it. Type parameters, const parameters and `impl Trait` arguments need no sample values.

For a generic function, `effects()` says the function uses no service of its own. `no_alloc` says it makes no heap request of its own. These checks include helpers, closures and destructors. Work that depends on the caller appears under `through its caller`.

- A call through a trait bound written on the function or its `impl`, including its supertraits. The trait, receiver and trait arguments must match. For example, `C: Clock` covers `<C as Clock>::tick`. It cannot cover a call on another parameter. A bound on a helper alone does not count.
- A call through a bound on an associated type or on `impl Trait` returned by a trait method. The caller must supply the trait that owns the type, directly or through a supertrait. For example, with `C: Clock` and `type Instant: Sub` in `Clock`, subtraction on `C::Instant` uses the caller's implementation. If the type is known, the checker follows it.
- Dropping a type parameter such as `T` or a type supplied by that parameter as above. Dropping `Wrapper<T>` still checks the wrapper's destructor and fields.

For example, if `Alarm: Clock`, a function with `C: Alarm` can use `Clock::tick` through the caller. The same rule applies to a chain of associated types. Each step must come from a bound on the previous type.

A function without type or const parameters can return a function pointer or a trait object without running its code. Lifetime parameters do not count. The checker judges the call where it runs.

A generic function remains responsible for the code it gives to the caller. A value lent to the caller counts as dropped when the caller can replace it. In `iter.for_each(|_| read_clock())`, the caller chooses `for_each`. The checker still checks `read_clock`. It checks the implementations available through bounds on method and trait arguments, and the destructors of arguments passed by value and callback results. It also checks functions and trait objects created by coercion in a generic body or helper, even when stored for later. This can report work that the caller never runs.

The checker follows bounds on associated types too. In `out.extend(bytes.iter().map(f))`, the caller can run `f` through the iterator returned by `into_iter`. An unbounded chain of associated types gives `handed-over`. The checker can follow several implementations when a library function [chooses its code by element type](#library-code-chosen-by-element-type).

The checker follows function pointers and trait objects in constants, statics and thread-local storage, including nested fields and references. It checks associated constants available through a bound, including default values and their destructors. When the caller selects the constant, the checker still checks drops of known types. It checks the initial value of each static. A mutable slot such as `Mutex<fn()>` can later hold different code, so it also gives `handed-over`. A constant that cannot be evaluated without a concrete type gives the same unknown if it can contain code.

[Counts and step coverage](counts.md#generic-calls) include caller operations. The checker cannot prove a copy limit or step coverage across a call or drop with an unknown implementation. A positive heap budget still checks actual requests at run time.

A concrete contract that calls the same function checks the selected implementations, including default methods and drops. A fixed clock can pass `effects()` where a host clock requires `effects(clock)`. See [clock-control](../fixtures/clock-control/src/lib.rs).

A `runtime` limit counts **all** requests in the [measured body](#what-a-budget-measures), including requests by the caller's implementations. A callback that allocates can therefore trip the guard of a generic `no_alloc(runtime)` even when the generic definition passes. Parameters that drop after the guard closes remain outside its window.

Use `no_alloc` where the checker runs for each build you rely on. It fits any library, because callers need no special allocator or thread setup. Add `runtime` when you also need to catch a heap request during execution. Both forms allow fixed storage, and both fail the check if the checker cannot resolve an allocation.

The choice applies to one function. A caller with `runtime` counts the requests of every function it calls. A callee with `runtime` needs `Counting` and a prepared thread, even when its caller has no guard.

## Rules

The checker follows calls and destructors through the bodies that the compiler provides. It stops at an operation that has a rule. This is rules version 11, for the reviewed compilers in [`toolchain-pin.json`](../checker/toolchain-pin.json).

Rules for the standard library apply only to the reviewed builds of `core`, `alloc`, `std`, `std_detect` and `hashbrown` in the pinned compiler’s sysroot. A Cargo dependency named `hashbrown` gets none of these rules.

If the selected package depends directly on `bloodlust`, the version must match the checker, even if the package uses a different name for the library. Other dependencies can use a different version.

The meter rules require a [verified build](architecture.md#driver) of the matching version. The checker verifies the runtime’s source files, edition and dependencies. Only the `bloodlust_macros` procedural macro crate can come from outside the pinned compiler’s sysroot. A different version, an edited runtime, a substituted dependency or a missing record gets no exemption. The checker follows the body of an operation without a rule. If the body is unavailable, the result is unknown.

- **Yes** under Allocation means that the operation can request heap storage, not that it always does
- **Followed** means that the rule states what is known and the body is visited as well, because it can run your code, such as a path conversion, a clone or a destructor

### Trait objects and hash tables

The checker can follow a call through `&dyn Trait` or `&mut dyn Trait` when it can trace the reference to one conversion from a concrete type. It follows copies and reborrows. A direct helper call can carry the concrete type of one such argument. The checker follows the selected method, including a closure that implements `Fn` or `FnMut`.

For example, `HashMap::get` and `HashSet::contains` can pass `effects(), no_alloc` with integer keys. The checker follows the key's hashing and equality checks. It reports a clock read or allocation in either one.

Creating a `HashMap` or `HashSet` with the default `RandomState` can read `/dev/urandom` on Linux. Declare `effects(fs)` or pass the table in. For trusted keys only, a fixed builder such as `BuildHasherDefault<DefaultHasher>` avoids this file access. Keep randomized hashing when an outside party can choose the keys.

With plain keys and values, a function that grows a supplied table can pass `effects()`. Operations such as `insert`, `HashMap::entry`, `reserve`, `extend`, `collect` and `with_capacity` can request heap storage and fail `no_alloc`. The checker also follows the destructors of elements that cleanup can drop during rehashing. An unresolved cleanup callback stays unknown.

With `K: Eq + Hash`, inserting into a supplied `HashMap<K, V>` leaves hashing, comparison and drops of `K` and `V` to the caller. A concrete caller checks all four operations. With a generic builder `S: BuildHasher`, its `hash_one` method can choose another hasher. If the checker cannot follow the calls on that hasher, the result is `handed-over`. See the [map examples](../fixtures/static-matrix/maps/src/generic.rs).

Rebuilding a table in place can copy a group of control bytes. It can fail `no_copy` even when all keys and values move. The checker follows the loops in table growth. They can fail `steps`. The default seed can retry a read after an interruption, so its step coverage is unknown. See [counts](counts.md#copies-and-relocations).

`try_reserve` can allocate too, but it returns an error if the request fails. The checker reports a possible abort for a request that can reach the allocation error handler. It keeps that note when it cannot prove that the request returns an error. A capacity overflow can return an error or panic under the [panic assumption](#trust-assumptions).

### Clock

| Rule | Operations | Service | Allocation | Followed |
|---|---|---|---|---|
| `clock::instant-now` | `Instant::now` | `clock` | no | no |
| `clock::instant-elapsed` | `Instant::elapsed` | `clock` | no | no |
| `clock::system-time-now` | `SystemTime::now` | `clock` | no | no |
| `clock::system-time-elapsed` | `SystemTime::elapsed` | `clock` | no | no |

Arithmetic on times that you already have uses no service. See `support::time-arithmetic`.

### Files

| Rule | Operations | Service | Allocation | Followed |
|---|---|---|---|---|
| `fs::hash-seed` | Seed `RandomState` on Linux. The fallback opens a short, fixed path and reads 16 bytes into a stack buffer | `fs` | no | no |
| `fs::read` | `fs::read` | `fs` | yes | yes |
| `fs::read-to-string` | `fs::read_to_string` | `fs` | yes | yes |
| `fs::write` | `fs::write` | `fs` | yes | yes |
| `fs::file-open` | `File::open` | `fs` | yes | yes |
| `fs::file-create` | `File::create`, `File::create_new` | `fs` | yes | yes |
| `fs::open-options-open` | `OpenOptions::open` | `fs` | yes | yes |
| `fs::metadata` | `std::fs::exists`, metadata and symlink metadata, `Path` existence and file type checks | `fs` | yes | generic forms |
| `fs::read-dir` | `fs::read_dir` and advancing the iterator | `fs` | yes | yes |
| `fs::create-dir` | `fs::create_dir`, `fs::create_dir_all` | `fs` | yes | yes |
| `fs::remove` | `fs::remove_file`, `fs::remove_dir`, `fs::remove_dir_all` | `fs` | yes | yes |
| `fs::rename` | `fs::rename` | `fs` | yes | yes |
| `fs::copy` | `fs::copy` | `fs` | yes | yes |
| `fs::handle-io` | [Stream methods](#stream-methods) of `File`, positioned I/O, file locks, sync, length, times, permissions, handle copies, directory handle and entry queries | `fs` | by method | no |
| `fs::handle-drop` | Dropping a `File`, `Dir`, `ReadDir` or `DirEntry` | `fs` | no | no |
| `fs::path` | Hard and symbolic links, reading links, canonical paths, rename without replacement, permissions, times, ownership, root changes, FIFOs and paths relative to a directory handle | `fs` | yes | generic forms |
| `fs::media-dirs` | Unix media directory lookup reads the user configuration file | `fs`, `env` | yes | no |
| `alloc::path-copy` | `DirEntry::path`, `file_name`, copying, normalizing or changing a path and advancing `SplitPaths` | none | yes | no |

### Network

| Rule | Operations | Service | Allocation | Followed |
|---|---|---|---|---|
| `net::tcp-connect` | `TcpStream::connect`, `connect_timeout` | `net`, also `clock` for the timeout | name lookup | own address types |
| `net::tcp-bind` | `TcpListener::bind` | `net` | name lookup | own address types |
| `net::tcp-accept` | `TcpListener::accept`, advancing `Incoming` or `IntoIncoming` | `net` | no | no |
| `net::udp-bind` | `UdpSocket::bind` | `net` | name lookup | own address types |
| `net::udp-connect` | `UdpSocket::connect` | `net` | name lookup | own address types |
| `net::udp-send` | `UdpSocket::send`, `UdpSocket::send_to` | `net` | name lookup | own address types |
| `net::udp-receive` | `UdpSocket::recv`, `UdpSocket::recv_from` | `net` | no | no |
| `net::handle-io` | [Stream methods](#stream-methods) of TCP, UDP and Unix sockets | `net` | by method | no |
| `net::handle-drop` | Dropping a TCP, UDP or Unix socket | `net` | no | no |
| `net::hostname` | Host name of this machine | `net` | yes | no |
| `net::socket` | Addresses, cloning, shutdown, peeking, multicast membership, socket options and errors | `net` | no | no |
| `net::unix` | Unix stream, listener and datagram creation, connections, accept, advancing `Incoming`, options, addresses, credentials and I/O including ancillary data | `net` | no | the path's `AsRef<Path>` conversion and destructor |
| `net::resolve` | `ToSocketAddrs` on text or a host and port | `net` | yes | no |
| `support::numeric-address` | Parsing ASCII addresses and `ToSocketAddrs` on socket addresses, IP and port pairs and socket address slices | none | no | no |

The C library resolves a host name, and the files and requests that this needs count as `net`. Strings, `SocketAddr`, `IpAddr`, their V4 and V6 forms, and tuples and slices of them count as standard addresses. Any other address type is followed, because resolving it runs its own code.

If `HOME` is unset or empty, `env::home_dir` and `HomeDirs::xdg` can look up the user in the system account database. This lookup can read files or contact a local name service. Both forms count as `fs` in addition to `env`.

### Standard streams

| Rule | Operations | Service | Allocation | Followed |
|---|---|---|---|---|
| `stdio::stdin` | `io::stdin` | `stdio` | yes | no |
| `stdio::stdout` | `io::stdout` | `stdio` | yes | no |
| `stdio::stderr` | `io::stderr` | `stdio` | no | no |
| `stdio::lock` | `lock` of all three and `Stdin::lines` | `stdio` | no | no |
| `stdio::read-line` | `Stdin::read_line` | `stdio` | yes | no |
| `stdio::print` | `print!`, `println!` | `stdio` | yes | formatted values |
| `stdio::eprint` | `eprint!`, `eprintln!` | `stdio` | yes | formatted values |
| `stdio::handle-io` | [Stream methods](#stream-methods) of the streams and their locks | `stdio` | by method | no |
| `stdio::handle-drop` | Dropping a stream or its lock | `stdio` | no | no |
| `stdio::take-fd` | Unix `StdioExt::take_fd` opens `/dev/null` and replaces the stream | `fs`, `stdio` | yes | no |
| `stdio::replace-fd` | Unix `set_fd` and `replace_fd` | `stdio` | no | argument conversion. Closing an untyped descriptor gives `raw-ffi` |
| `support::stream-copy` | `io::copy` between two known stream handles | both handles | no | other readers or writers |

### Environment and processes

| Rule | Operations | Service | Allocation | Followed |
|---|---|---|---|---|
| `env::var` | `env::var` | `env` | yes | yes |
| `env::var-os` | `env::var_os` | `env` | yes | yes |
| `env::vars` | `env::vars`, `env::vars_os`, `Command::get_resolved_envs` | `env` | yes | no |
| `env::args` | `env::args`, `env::args_os` | `env` | yes | no |
| `env::current-dir` | `env::current_dir`, `set_current_dir`, `path::absolute`, `Path::absolute` | `env` | yes | generic forms |
| `env::temp-dir` | `env::temp_dir` | `env` | yes | no |
| `env::current-exe` | `env::current_exe` | `env` | yes | no |
| `env::home-dir` | `env::home_dir` and Unix `HomeDirs::xdg` | `env`, `fs` | yes | no |
| `env::change` | Set and remove variables | `env` | yes | generic forms |
| `process::id` | Process and parent IDs | `process` | no | no |
| `process::child` | Send signals, kill, wait and collect output | `process` | collecting output | no |
| `process::exec` | Replace the calling process | `process` | yes | stored `pre_exec` callbacks give `dynamic-dispatch` |
| `process::spawn` | `Command::spawn` | `process` | yes | no |
| `process::output` | `Command::output` | `process` | yes | no |
| `process::status` | `Command::status` | `process` | yes | no |
| `process::describe` | Build commands, set arguments, environment, groups and directories, register `pre_exec` | none | yes | generic forms. A stored callback can have an unknown destructor |
| `process::pipe-io` | `io::pipe` and [Stream methods](#stream-methods) of `ChildStdin`, `ChildStdout` and `ChildStderr` | `process` | by method | no |
| `process::pipe-drop` | Dropping one of these pipes, or a `Child` | `process` | no | no |

A `pre_exec` closure runs in the child process. It belongs to the `process` service and is not visited. Passing on the environment and searching `PATH` for the program belong to `process` too, not to `env`.

### Stream methods

| Methods of `Read`, `BufRead`, `Write` and `Seek` | Allocation |
|---|---|
| `read`, `read_vectored`, `read_buf`, `read_exact`, `read_buf_exact`, `fill_buf`, `consume`, `skip_until` | no |
| `read_to_end`, `read_to_string`, `read_until`, `read_line` | yes |
| `write`, `write_vectored`, `write_all`, `write_all_vectored`, `flush`, seek, rewind, position, length and terminal checks | no |
| `write_fmt`, which `write!` uses | no, but formatted values are followed |

The same methods on a byte buffer use no service. Their bodies are followed like any other call.

### Allocation

| Rule | Operations | Service | Allocation | Followed |
|---|---|---|---|---|
| `alloc::global-alloc` | `std::alloc::alloc`, `Global` | none | yes | no |
| `alloc::global-alloc-zeroed` | `std::alloc::alloc_zeroed` | none | yes | no |
| `alloc::global-realloc` | `std::alloc::realloc` | none | yes | no |
| `alloc::global-grow`, `alloc::global-shrink` | Resizing a block of `Global` | none | yes | no |
| `alloc::system-alloc`, `alloc::system-alloc-zeroed`, `alloc::system-realloc`, `alloc::system-grow` | Direct requests to `System` | none | yes | no |
| `alloc::box-new` | `Box::new` and boxed storage of `vec!` | none | yes | yes |
| `alloc::vec-with-capacity` | `Vec::with_capacity` | none | yes | yes |
| `alloc::vec-push` | `Vec::push` | none | yes | yes |
| `alloc::vec-reserve` | `Vec::reserve`, `Vec::reserve_exact` | none | yes | yes |
| `alloc::vec-extend` | `Vec::extend_from_slice`, `Vec::resize` | none | yes | yes |
| `alloc::raw-vec-allocate`, `alloc::raw-vec-grow` | Storage behind `Vec`, `String` and `VecDeque` | none | yes | yes |
| `alloc::string-clone` | `String::clone` copies its byte vector into new storage with at most one request | none | yes | no |
| `alloc::string-grow` | `String::push`, `String::push_str`, `String::reserve` | none | yes | yes |
| `alloc::string-try-reserve` | `String::try_reserve` returns a storage error | none | yes | no |
| `alloc::string-with-capacity` | `String::with_capacity` | none | yes | yes |
| `alloc::slice-to-vec` | `slice::to_vec` | none | yes | yes |
| `alloc::format` | `format!` | none | yes | formatted values |
| `alloc::string-format` | `write!` into a `String` | none | yes | formatted values |
| `alloc::path-join` | `Path::join` | none | yes | generic forms |
| `alloc::lossy-text` | `String::from_utf8_lossy` can copy invalid text | none | yes | no |

`support::zero-sized` applies when the compiler gives the concrete element or boxed value a size of zero. Boxes and vector buffers need no storage in this case. The checker still follows element cloning and destruction. For other types, it cannot use a capacity or length of zero to rule out allocation. Use `Vec::new()` instead of `Vec::with_capacity(0)` or `[].to_vec()` to make an empty vector.

Freeing storage is not a request. See `support::deallocate`.

With the global allocator, `Vec::into_boxed_slice` can shrink the allocation and fails `no_alloc`. Rust guarantees in-place conversion when `len() == capacity()`. The checker does not track that equality, even inside a branch that tests it.

#### Vectors and boxes with their own allocator

A rule of this table means the heap. It applies to a `Vec` or `Box` whose allocator is `Global` or `System`, the two that stand for the heap. The compiler says which type parameters of an operation are allocators, so this holds for every operation in the standard library and does not depend on a name.

With any other allocator, the checker assumes nothing and follows its code. That covers requests, growing, shrinking, returning and zeroing, and what happens when the allocator is cloned or dropped. So a vector on fixed storage passes `no_alloc`, and an allocator that continues on the heap, reads the clock or calls foreign code is reported with the call path to that line. [`fixtures/fixed-storage`](../fixtures/fixed-storage/src/lib.rs) shows both.

| With an allocator that only uses fixed storage | Result |
|---|---|
| `with_capacity_in`, `push`, `extend`, `extend_from_slice`, `reserve`, `insert`, `resize`, `append`, `into_boxed_slice`, `shrink_to_fit`, `clone`, `Box::new_in` | Pass, and [can abort](#when-storage-runs-out) |
| `Vec::new_in`, `try_reserve`, `try_reserve_exact`, `spare_capacity_mut` with `set_len`, `pop`, `remove`, `truncate`, `clear`, `retain`, `dedup`, iteration, `into_iter`, `sort_unstable`, comparing and dropping | Pass |
| `sort`, `sort_by_key`, `sort_by_cached_key`, `to_vec`, `splice`, and `collect` into an ordinary vector | `BL102`. They use the heap for a buffer or for their result, whatever the allocator of the input is |
| Any operation that uses or returns storage through `&dyn Allocator` | `BL201`, `dynamic-dispatch`. Use the concrete allocator type |
| Any operation that uses or returns storage through an allocator written in another language | `BL201`, `raw-ffi` |
| Dropping an element of type `Box<dyn Trait, _>` | `BL201`, `dynamic-dispatch`. Use a concrete element type |

Stable Rust 1.101 does not offer `drain`, `splice`, `Box::try_new_in` and `Vec::try_with_capacity_in` for these allocators. The checker follows them like the others.

#### When storage runs out

| Rule | Operations | Service | Allocation | Followed |
|---|---|---|---|---|
| `support::storage-exhaustion` | The handler of failed requests. It can end the program or panic. A proved fallible hash table request returns an error | none | no | no |

An operation such as `push` cannot return an error, so it ends the program when its allocator has nothing left. This is not heap use and breaks no contract. A result lists it separately for each contract, in the field `exhaustion`. The text output shows it as a note for contracts that allow no allocation.

```text
pass crate::grow
  note: aborts when an allocator has no storage left, in 1 place
    calls alloc::vec::Vec::push at src/lib.rs:12:5
```

Calls to the same handler at different positions count separately. [Reading a call path](cli.md#reading-a-call-path) explains the limits on the list.

The checker does not judge whether there is enough storage. `push` keeps the note after a successful `try_reserve`, because the call is still in its code. To avoid it, reserve with `try_reserve_exact`, write into `spare_capacity_mut` and then call `set_len`, as `try_append` in the example does. The absence of the note only says something about a contract without unknown operations. A panic or an abort in the code of the allocator itself is not included.

### Threads and thread locals

| Rule | Operations | Result |
|---|---|---|
| `task::thread-spawn` | `thread::spawn`, `Builder::spawn`, `Builder::spawn_unchecked`, `Builder::spawn_scoped`, `Scope::spawn` | Can allocate, and `task-spawn` is unsupported |
| `task::thread-scope` | `thread::scope` | Can allocate, and `task-spawn` is unsupported |
| `tls::local-key` | `LocalKey` access, including cell methods | Follow the accessor of a constant key and the callback. A key supplied at run time gives `tls-init` |
| `tls::register` | Register a thread-local destructor, including for output capture | Can allocate. The Linux fallback grows a list with the system allocator |
| `support::once` | `Once::call_once`, `call_once_force` and initialization through `OnceLock` | Follow the initializer and the drop of an unused closure |
| `support::lazy` | Dereference or force a `LazyLock` | Follow a typed initializer or a function pointer stored in a shared static whose type is `LazyLock`. A foreign static or a lock inside a struct or array can leave the pointer unknown |
| `support::lock-wait` | The contended path of `RwLock`, `Condvar::wait` and its forms with a timeout, `Barrier::wait` | Waits. Services and allocation are unknown, `opaque-dependency` |
| `task::sleep` | `thread::sleep`, `sleep_until` | Waits. Services and allocation are unknown, `opaque-dependency` |
| `task::park` | `thread::park`, `park_timeout` | Waits. Services and allocation are unknown, `opaque-dependency` |
| `task::join` | `JoinHandle::join` | Waits. Services and allocation are unknown, `opaque-dependency` |

A contract covers every call, including the first. The checker follows lazy initializers even if an earlier call usually ran them. A `const` thread-local value needs no run-time initializer. `LocalKey::set` supplies its own initial value. Either form can register a destructor. Destruction at thread exit is outside the call. Destruction during the call, including replacement after recursive initialization, counts.

On Unix, converting a `JoinHandle` with `into_pthread_t` can drop the thread result and wake a waiting scope. The wakeup has no visible body on this compiler and remains `opaque-dependency`.

### Waiting

`no_block` rejects every path from the function to a known operation that may wait for a lock, another thread, a timer or I/O. One such path is a finding (`BL107`), even if the lock is nearly always free. An operation that nobody reviewed for waits is unknown. The clause covers helpers, dependencies, callbacks that run in the call, destructors on normal paths and while unwinding, and allocators passed to a `Vec` or `Box`.

```rust,ignore
#[contract(effects(), no_alloc, no_block)]
fn render(out: &mut [f32], gain: &Mutex<f32>) {
    let gain = gain.try_lock().map_or(1.0, |gain| *gain);
    engine::mix(out, gain);
}
```

| Operation | Result with `no_block` |
|---|---|
| Integer and floating point arithmetic, slices, sorting, parsing, formatting numbers | Pass |
| `Vec`, `String`, `VecDeque`, `BTreeMap`, `Box`, `Rc`, `Arc`, lookups and inserts in a supplied `HashMap` | Pass. An allocation counts as no wait, see below |
| [`Scratch`](scratch-memory.md), `Steps`, `Cell`, `RefCell` | Pass |
| Atomics, `fence`, a loop with `spin_loop` | Pass |
| `Mutex::try_lock`, `RwLock::try_read`, `RwLock::try_write`, `get_mut`, `OnceLock::get`, dropping a lock guard | Pass |
| `Condvar::notify_one`, `Condvar::notify_all`, `Thread::unpark` | Pass. They wake a thread and do not wait for it |
| `Instant::now`, `SystemTime::now` with `effects(clock)` | Pass |
| A `const` thread-local value whose type needs no destructor | Pass |
| `panic::catch_unwind` | Follows the closure |
| `Mutex::lock`, `RwLock::read`, `RwLock::write`, `Condvar::wait`, `Once`, `OnceLock::get_or_init`, `LazyLock`, `Barrier::wait` | `BL107` |
| `thread::sleep`, `thread::park`, `JoinHandle::join`, starting a thread | `BL107` |
| Sending, receiving and dropping an end of an `mpsc` channel, including `try_recv` and `try_send` | `BL107`. They take a lock inside the channel |
| An operation with the service `fs`, `net`, `stdio` or `process`, except for reading a process ID. This includes closing a file and sockets set to return at once, because their type does not show it | `BL107` |
| Reading or changing an environment variable, `std::process::exit` | `BL107`. The environment has a lock, and `exit` flushes the standard output |
| `HashMap::new` with the default hasher | `BL107`. The [first seed](#trait-objects-and-hash-tables) can come from a file |
| `env::args`, `env::current_dir`, `env::current_exe`, a thread-local value that needs a destructor | `BL201`. Nobody reviewed their waits |
| Any `asm!` block, also a [`pure`](counts.md#assembly) one | `BL202`. No option promises that the block does not wait |
| Foreign functions, unresolved calls through `dyn` or a function pointer | `BL201` |

A pass is no promise about time.

- A loop can run for any length, and so can a loop that spins until another thread is done
- The global allocator can take a lock or ask the operating system for memory. Add `no_alloc` to exclude heap requests. Releasing memory also calls the allocator
- The operating system can suspend the thread, or load a page from a disk
- Panic hooks, the runtime that unwinds and the end of the process are outside the check
- A future or a guard that the function returns can wait later, in the caller
- In a generic contract, the operations under `through its caller` can wait. Check a concrete caller

A result with such a contract lists the assumption `unseen-waits`, and the text output repeats that the clause is not a time limit.

### Sources of variation

`deterministic` rejects every path from the function to a listed source of variation. Such a source can give another result for the same input in the same build, for example an address, the order of a hash table or a relaxed load. One path is a finding (`BL108`), even if nothing in your code depends on the result. An operation that nobody reviewed for variation is unknown. The clause covers the same code as [`no_block`](#waiting).

```rust,ignore
#[contract(effects(), deterministic)]
fn total_by_name(entries: &[Entry]) -> BTreeMap<&str, u64> {
    let mut totals = BTreeMap::new();
    for entry in entries {
        *totals.entry(entry.name.as_str()).or_insert(0) += entry.amount;
    }
    totals
}
```

A pass means **no listed sources of variation**. It does not prove that two calls have equal results. The table assumes the checker can follow each call. Some library functions ship without a body the checker can read. For example, converting Unicode text to uppercase, printing an `i128` or formatting a slice with `Debug` can give `BL201` (`opaque-dependency`).

| Operation | Result with `deterministic` |
|---|---|
| Integer arithmetic, slices, sorting, searching, parsing integers, printing a `u64`, splitting text | Pass |
| `Vec`, `String`, `Box`, `VecDeque`, `BTreeMap`, `BTreeSet`, `BinaryHeap`, `Rc`, `Cell`, `RefCell` | Pass, also with their capacity and the counts of an `Rc` |
| Steps, and a vector on [`Scratch`](scratch-memory.md) that ends the program when the buffer is full | Pass |
| Comparing floats, their sign and bits, and casts between floats and integers | Pass |
| Any call with a service, also a declared one: files, network, standard streams, clock, environment, process | `BL108` |
| Lookups, inserts and walks in `HashMap` and `HashSet`, whatever the hasher | `BL108` |
| Turning a pointer into a number, printing or hashing it, asking for its alignment | `BL108` |
| Comparing two addresses: `ptr::eq`, `Rc::ptr_eq`, comparing, sorting or searching raw pointers and function pointers | `BL108` |
| Atomic operations (including relaxed loads), fences, locks, `OnceLock`, `LazyLock`, channels, cloning, counting and dropping an `Arc` | `BL108` |
| A `static mut`, a static with a cell or an atomic, a thread-local value, the current thread, starting a thread | `BL108` |
| Float arithmetic, rounding, `min`, `max`, `sqrt`, `sin` and conversion between float types | `BL108` |
| Asking whether storage is left: `try_reserve`, `read_to_end` even on a byte slice (it can return `OutOfMemory`), `try_push`, `Scratch::used`, a null pointer from `alloc` | `BL108` |
| Detecting processor features, volatile reads and writes | `BL108` |
| `Location::caller()` | `BL108` if the contract and each function down to the read track the caller. An untracked frame fixes the location in this build. This includes the adapter for a function pointer or a trait object whose trait method is untracked |
| Reading a value as other bytes when its type has padding, a pointer or an open layout, and a union whose fields differ | `BL202` |
| Moving a pointer with `wrapping_add` and its relatives | `BL201` |
| An allocator of your own that releases or resizes storage, because it can read what the storage held | `BL202` |
| Any `asm!` block, also a [`pure`](counts.md#assembly) one | `BL202` |
| Foreign functions, unresolved calls through `dyn` or a function pointer | `BL201` |

Some of these decisions are not obvious.

- **Capacity passes.** It is a number in the vector, and the same requests in the same build give the same number
- **A plain read uses the input.** This includes a plain read of atomic storage through `as_ptr` or `ptr::read`. An unsynchronized write by another thread would cause undefined behavior. An atomic load still fails, even with relaxed ordering
- **Float arithmetic fails without a `NaN` too.** Rust leaves the sign and payload of a new `NaN` open, and the types do not show whether an input creates one
- **Address comparisons inside slice iterators and sorts pass.** They compare two places in the same slice, so the result is a position. Each of these library functions has its own review, and your callbacks and element comparisons are judged separately
- **`Rc` counts pass and `Arc` counts fail.** Only the current thread can change the first
- **A `HashMap` fails with a fixed hasher too.** Its order also depends on what the table held before. Use a `BTreeMap`
- **A generic contract leaves the operations of its parameters to the caller.** Check a concrete caller for the calls and drops listed under `through its caller`
- **Constants can hide casts.** The checker follows each stored pointer, including behind references. It uses the active variant of an enum. For a pointer into a table, it checks the whole allocation against the element type. For a trait object, it uses the method table to find the concrete type and check the data. If it cannot match the table to the trait, it gives `BL202`. Compiler type identifiers are fixed for a build. An address in a number, a union or a field with no known layout gives `BL202`. A call through a constant function pointer with a changed signature gives `BL201` for every contract. Lifetimes can differ and a safe function can have an unsafe pointer type
- **A raw pointer to a field can reach its neighbors.** A pointer made with `&raw const n.count` can reach other fields of `n`. The checker gives `BL202` when the field and the enclosing storage have different contents. If you first take a reference, as in `&n.count as *const usize`, the checker assumes that the pointer stays inside `count`. Rust has not settled this rule. By default, Miri rejects a read of the next field through a pointer made from `&n.count`. The checker assumes that field pointers in the pinned `core`, `alloc`, `std`, `hashbrown` and the verified Bloodlust runtime do not expose addresses or padding. For example, the header beside the value returned by `Rc::as_ptr` holds only counts
- **A wide pointer has a second part.** The checker distinguishes a slice length from a method table or another address. Reading two addresses as a slice pointer gives `BL202`
- **`is_null` passes.** No object has the address zero. A pointer that moved with wrapping arithmetic can reach it, so that move is unknown
- **`Scratch` shows its fill level.** The padding in front of a block depends on the address of the buffer. That is why `try_push`, `used`, `remaining`, `peak` and scopes fail, although the bytes that you asked for are the same

These differences are outside the clause.

- Another compiler, target, profile, set of features or version of a dependency
- What the caller passes in, including the contents of memory behind a pointer
- A pointer or reference that the function returns. Its address counts where code compares it or turns it into a number
- Running out of storage or stack when that ends the program, and a panic or abort that depends on it
- Panic hooks, and what other threads do
- Time. Two calls with equal results can take different times

The checker has no exemption for a crate by its name. Most operations of `arrayvec` 0.7.6 and all tested ones of `either` pass because their code has none of these sources. `ArrayVec::clone` and `extend` fail, because they compare two raw pointers.

A result with such a contract lists the assumption `unlisted-variation`, and the text output repeats what a pass means.

### Values that must be finished

The [guide](obligations.md#find-lost-values-before-the-program-runs) shows how to use the check for `linear::Duty`. A finding is `BL103`. These are its rules.

| Code | Answer |
|---|---|
| A normal path drops a value whose type can hold a duty, also inside `Option`, a collection, a closure or a type of another crate | `BL103` |
| The value goes into `mem::forget`, `ManuallyDrop`, `Rc`, `Arc`, a raw pointer, a trait object, a `static` or a thread-local value | `BL103` |
| The same drop while the thread unwinds from a panic | Accepted, because a duty is silent there. After `catch_unwind` and on a new thread, normal paths count again |
| Moving, returning, storing and lending the value, `mem::replace`, `mem::swap`, `Vec::push`, `Vec::pop`, `VecDeque`, collecting into a `Vec` | Accepted. Whatever `replace` or `pop` returns is judged where it goes |
| A generic function | Judged for each type and constant that the crate uses it with, also when no type at the call mentions a duty. If the crate never uses it, the result lists it as open |
| A value that a dependency, or for a binary the library of its package, creates and hands to a type or closure of the crate | Judged like a value of the crate, also when the crate never names a duty |
| A trait object that a dependency calls with a duty of its own | `BL201`. The dependency could call other objects there |
| A closure or function that takes the value | Judged where the crate creates it, also when it becomes a `fn` pointer or `dyn Fn` |
| Library code that moves the value through raw memory and has no review | `BL201` or `BL202`. The [reviewed operations](../checker/src/driver/duties/library.rs) are in the source |
| Foreign functions, inline assembly, a future that holds the value | `BL201` or `BL202` |

The check looks at types and paths, not at values. A drop of an empty `Option<Upload>` or an empty `Vec<Upload>` is a finding too, because only the program knows that it is empty. [Keep several of them](obligations.md#keep-several-of-them) shows the forms without such a drop.

A pass does not cover a process exit, an endless loop, a duty that never leaves the dependency or package library that created it, or a function that fulfils its duty without doing the work.

### Bare descriptors

A service belongs to a type such as `File` or `TcpStream`. An `OwnedFd` does not say what it was opened as, so its service is unknown.

| Rule | Operations | Result |
|---|---|---|
| `support::close-descriptor` | Dropping an `OwnedFd`, also inside a type without a rule such as `PipeReader` or `Stdio` | Unknown, `raw-ffi` |
| `support::bare-descriptor` | Duplicating or adopting an untyped descriptor, replacing command streams, reading or writing an anonymous pipe | Unknown, `raw-ffi`. A pipe handle can come from an arbitrary descriptor |
| `support::adopt-descriptor` | `From<OwnedFd>` and `FromRawFd` of a file, socket or pipe of a child | Unknown, `raw-ffi` |

Converting a handle into an `OwnedFd` and returning it is fine. A caller without a contract can turn a socket into a `File` and pass it on. A contract that uses it sees a file, and reports `fs`.

### Formatting and errors

| Rule | Operations | Result |
|---|---|---|
| `format::argument` | One value in a formatting macro | Primitive types, `str` and `String` are reviewed. Other types are followed into their `Display`, `Debug` or other formatting code |
| `format::dynamic-sink` | `fmt::write` into a `dyn Write` | Unknown, `dynamic-dispatch` |
| `error::custom-payload` | Dropping an `io::Error` | Unknown, `dynamic-dispatch`. It can hold a boxed error with any destructor |
| `support::catch-unwind` | `panic::catch_unwind` | Follow the closure. Every call can allocate because a caught panic needs storage for its payload. Panic hook output is outside the check. Dropping the caught `Box<dyn Any + Send>` gives `dynamic-dispatch` because the payload can have its own destructor. Return the result to the caller |

So a contract that discards an `io::Error` cannot pass. Return the error to the caller instead.

### Reviewed support

These use no service and no heap storage, so they can appear in every contract.

| Rule | Why it is complete |
|---|---|
| `support::time-arithmetic` | Adds, subtracts and compares two supplied `Instant` or `SystemTime` values |
| `support::borrow-descriptor` | Borrow the descriptor of a file, directory, socket or pipe |
| `support::buffer-data` | Search for a byte, move buffered data, compute the layout of an `Rc` or update a string after `retain` or `drain`. The checker follows the reader, writer and predicate |
| `support::process-data` | Inspect command arguments and exit results, clear stored environment changes, advance argument and environment snapshots |
| `support::path-data` | Inspect path components, prefixes, file names and cached metadata. Move existing path storage, set directory fields and iterate borrowed paths |
| `support::socket-data` | Encode or inspect a Unix socket address, fill and parse existing ancillary buffers |
| `support::memory-intrinsic` | [Listed compiler operations](../checker/src/driver/rules/intrinsics.rs) compute or use existing memory. The x86 list covers carry and borrow, bit operations, SSE, AVX, AVX2, AVX-512, conversions and vector round operations. Unlisted operations, including `rdtsc`, `rdtscp`, `rdrand` and `rdseed`, stay unknown |
| `support::text-scan` | Searches or validates bytes in its arguments |
| `support::number-text` | Writes the digits of an integer into a buffer on the stack |
| `support::integer-arithmetic` | Computes with its arguments |
| `support::error-kind` | Reads the kind of an `io::Error` |
| `support::cpu-features` | The pinned x86-64 detector reads CPU registers and stores three atomic words. This build has no environment override, heap requests, buffer copies or loops |
| `support::lock` | Changes a lock word, and can park or wake a thread. Parking is a [wait](#waiting) |
| `support::wake` | Wakes a thread that waits for a lock or a signal, and does not wait for it to run |
| `support::deallocate` | Returns storage and requests none |
| `support::panic-machinery` | Starts a panic. See the assumption below |
| `support::process-termination` | Ends the process, including `ExitCode::exit_process`. See the assumption below |
| `meter::enter-budget`, `meter::budget-guard-drop` | The instrumentation that `#[contract]` adds, in a [verified build of the matching runtime](architecture.md#driver) only |

## Trust assumptions

A result lists the boundaries that it relied on.

| Assumption | Meaning |
|---|---|
| `panic-machinery` | When a panic leaves the contract, the checker excludes its message and the unwinder. A panic caught inside the contract can allocate. The check excludes panic hooks and their output in both cases. It follows your destructors during unwinding |
| `process-termination` | What happens after `std::process::exit` or an abort is outside the check |
| `allocator-internals` | The checker does not look inside the global allocator or `System`. It assumes that they use no service, that every request ends, and that they copy nothing except the contents of a block they resize. If your program installs its own `GlobalAlloc`, review that code yourself |
| `meter-instrumentation` | The entry and exit of a budget were reviewed instead of analyzed |
| `unseen-waits` | Listed when a contract has `no_block`. The operating system and the global allocator can stop a thread at any operation, for example for a page fault or a lock of the allocator. Panic hooks and what the process does after it ends are outside the check too. See [waiting](#waiting) |
| `unlisted-variation` | Listed when a contract has `deterministic`. A pass means no listed sources of variation, for the same build and the same input. It does not prove equal results. See [sources of variation](#sources-of-variation) |
| `pure-assembly` | The compiler can rely on `asm!` with `options(pure, nomem)` or `options(pure, readonly)` to have no side effects and to return. The checker relies on the same promise. With `nostack`, it also assumes that the block copies or moves no buffer inside memory of its own. See [what a pure block covers](counts.md#assembly) |

These hold for every result.

- The selected compiler gives correct bodies for the build that was checked, also when it reuses its own results from an earlier check. Use that same compiler for the release build
- The rules describe the selected standard library correctly. A test fails when a rule names nothing in it
- Cargo, the build scripts and procedural macros preserve the inputs and outputs of the compiler and the checker
- Keep the cache private to trusted builds. Cargo and the checker assume that registry sources and installed tools stay intact, that registry build scripts and procedural macros declare their inputs, and that build scripts keep generated files in `OUT_DIR`. Changes to undeclared inputs can leave stale code. Do not edit source files during a build.
- Unsafe code keeps its promises. Undefined behavior can do anything

## What a budget measures

This is about limits with `runtime`. Such a budget counts requests that reach the installed `Counting` allocator on the thread of the call. Each `alloc`, `alloc_zeroed` and `realloc` is one request. A `realloc` adds its entire new size, also when the block shrinks. A failed request counts too. Freeing changes nothing.

| Part of a call | Measured at run time | Checked statically |
|---|---|---|
| Evaluating the arguments | No | No, it belongs to the caller |
| Body, including `return` and `?` | Yes | Yes |
| Destructors of local variables | Yes | Yes |
| **Destructors of parameters** | **No** | **Yes** |
| Destructor of the returned value | No | No, it belongs to the caller |

**Parameters differ.** They are dropped after the runtime guard has closed. A function with `no_alloc(runtime)` whose concrete parameter allocates in its destructor therefore returns normally at run time, and fails the static check with `BL102`. Borrow the value to keep that cost out of the function. An enclosing `check` also counts it.

These are not measured.

- Stack storage, and allocations that the optimizer removed
- Other threads, which each need their own scope
- Requests that go directly to `System`, a custom arena, an allocator of your own or a foreign library
- Memory that the allocator itself requests from the operating system
- Live or peak memory

When a panic is caught inside an outer scope, the allocations of the panic count for that scope.

## Unsupported cases

### Contracts

A contract needs a synchronous, safe function with the Rust ABI and a body. The macro rejects these cases with a compiler error.

- Trait declarations without a body
- `async fn`, `unsafe fn`, variadic functions and other ABIs
- A `runtime` limit on a `const fn`. A guard cannot run in a constant expression
- More than one contract on a function, under whatever name the attribute was imported

Put a contract on the implementation. A trait method with a default body looks like an implementation to the attribute macro. The checker rejects a contract there with `BL202` because an override can replace the body.

### Library code chosen by element type

The standard library can use different implementations for different element types. For a private trait in the reviewed library, the checker follows every possible implementation, including the default. A service or allocation in any of them counts. A bound used only inside the library cannot move work to the caller.

The table shows what the checker can follow under `effects()`. A checked operation can still allocate, call a method through a bound or run a destructor. For example, `to_vec` can allocate and use the caller's `Clone` implementation, even with `T: Copy`. See [generic counts](counts.md#generic-calls).

| With `T` as a type parameter | Result |
|---|---|
| Collecting from a slice into a vector, deque or B-tree set, `extend`, `extend_from_slice`, `to_vec`, `vec![x; n]`, `resize`, `concat` | Checked |
| Cloning a `Vec<T>`, `Box<[T]>` or `[T; N]`, `fill`, `clone_from_slice` | Checked |
| Comparing slices with `==` or `<`, `contains`, `sort`, `sort_unstable` | Checked |
| `into_iter` on a `Vec<T>`, `drain`, `map` on an array | Checked |
| `with_capacity`, `reserve`, `push`, `insert`, `append`, `retain`, `dedup`, `truncate`, `Vec::from` an array, `Box::new`, `Rc::new` | Checked |
| `iter` with `map`, `zip`, `sum`, `max` or `chunks`, `copy_from_slice`, `reverse`, `binary_search`, inserting into a B-tree set | Checked |
| `insert` and `contains` on `HashSet<T, S>` with a generic hash builder | Unknown. The checker cannot resolve the hasher that a callback supplies |
| `to_string` on `T: Display` | Unknown. Some specialized bodies and formatting callbacks are unavailable |
| `collect::<Vec<u8>>()` on an arbitrary `I: Iterator<Item = u8>` | Unknown. The caller's `collect` can invoke the collector with an iterator of its own choice |

For an unknown, put a contract on a concrete caller to check the selected code.

### Code that a contract reaches

| Reason | Code | Typical cause | What to do |
|---|---|---|---|
| `dynamic-dispatch` | `BL201` | A drop through `dyn Trait` or a call with no single known method table | Use a concrete type or a [traceable reference](#trait-objects-and-hash-tables) |
| `function-pointer` | `BL201` | A call through a `fn(...)` whose target is unknown | Pass a closure to a generic helper |
| `raw-ffi` | `BL201` | A foreign function, or a [bare descriptor](#bare-descriptors) | Call it outside of the contract. Pass and drop a `File` or socket instead of an `OwnedFd` |
| `opaque-dependency` | `BL201` | A library function without a body or a rule, such as `thread::yield_now` | Call it outside of the contract |
| `unmodeled-intrinsic` | `BL201` | A compiler intrinsic without a rule | Use a stable library function |
| `unresolved-generic` | `BL201` | A type that is not concrete at the call | Call the helper with a concrete type |
| `handed-over` | `BL201` | An argument or implementation given to caller code could not be checked | Call the operation in the body and pass its result |
| `inlined-call-loss` | `BL201` | The library was shipped with a call already merged into its caller | Use another library function |
| `missing-drop-glue` | `BL201` | A destructor that could not be resolved | Use a concrete type |
| `expansion-cap` | `BL201` | More than 50,000 functions or 250,000 calls | Put contracts on smaller functions |
| `inline-assembly` | `BL202` | Assembly without the pure and memory promises. For a limit on copies, also a pure block without `nostack`. For `no_block`, `deterministic` and `steps` any assembly, because no option excludes a wait, an open result or a loop | Call it outside of the contract |
| `coroutine` | `BL202` | Polling or dropping a future | Await in the caller |
| `task-spawn` | `BL202` | Starting a thread | Create workers before the contract |
| `tls-init` | `BL202` | Raw thread-local storage or a key whose initializer is unknown | Pass the value in |
| `unsupported-shim` | `BL202` | Code generated for async closures and async destructors | Keep it outside of the contract |
| `unsupported-operation` | `BL202` | A form that the checker does not know | Keep it outside of the contract |
| `unsupported-root` | `BL202` | A contract on a trait declaration | Put it on the implementation |

An unknown says which facts it hides. One that can affect services fails every contract that declares services. One that hides only whether an operation can wait fails contracts with `no_block`, and one that hides only variation fails contracts with `deterministic`. The other contracts list it under `unknowns`.

### Builds

- The checker runs on `x86_64-unknown-linux-gnu` and checks that target only
- One run checks one library or binary with one feature set and profile. Tests, examples, benchmarks and procedural macros cannot be selected
- Contracts in dependencies are followed when they are called, but not listed. Check each package that declares contracts
- Code that runs during the build is not judged. That covers build scripts, procedural macros and every crate that they use. A crate that is also a dependency of the target is followed there
- The runtime is tested on the same target. Targets without native thread locals are untested

## Troubleshooting

### Unprepared threads and allocators

| Message | Cause and fix |
|---|---|
| `this thread is not prepared` | Call `prepare_counting()` at the start of the thread. Every worker needs its own call, also when its parent is prepared |
| `the probe allocation was not observed` | The final executable has no `Counting` global allocator, wraps it twice, or installed the one of another copy of the crate. Look for two versions with `cargo tree -d` |
| `not allowed at this nesting depth` | `prepare_counting()` was called inside a measured call. Move it to the start of the thread |
| `cannot start while the thread is unwinding` | A destructor called a function with a budget during a panic. Do not measure there |
| `measured scopes closed out of order` | A guard was forgotten or outlived its scope. Do not call the hidden functions of the crate |
| `contract budget exceeded` | The call finished, but took more than the budget. Use `check` when you need the value or its error |

A test runner starts every test on a thread of its own. Call `prepare_counting()` in each test that calls a function with a `runtime` limit.

### Stale and unexpected builds

| Symptom | Cause and fix |
|---|---|
| The check reports code that you already changed | Look at the paths in the output. `--manifest-path` can point to another copy. A check always analyzes the selected target again. Check that build scripts declare their inputs and write only under `OUT_DIR` |
| A contract passes on your machine and fails in CI | Compare the profile, the features and `Cargo.lock`, which are part of the result |
| `BL301` after a change of features | The contract is not compiled in this build. Use one expectation file for each feature set |
| `BL303` | The contract was changed. Look at the change with `cargo bloodlust review`, then update the expectation file with `--accept` |
| `rules version ... does not match` | The command and the driver come from different revisions. Install both again |
| A checker built earlier fails after a pin upgrade | The driver only runs with the exact compiler it was built with. Build it again |

The [command reference](cli.md#troubleshooting) covers setup errors.

## Dependencies and licenses

Every external crate in the lockfiles, with the license that its package declares. This includes crates that are only used on other platforms or behind optional features. A direct dependency is named by a package of that workspace, also for its tests or build.

Bloodlust itself is licensed under [Apache-2.0](../LICENSE). `bloodlust`, `bloodlust-macros` and `bloodlust-checker` are published. All other packages of this repository have `publish = false`.

- `root` holds the library and its macro. Users of the library build only its normal dependencies, and `mimalloc` only when they choose it themselves
- `checker` holds the separate command, which users of the library never build
- `fixtures` holds the example consumers

<!-- licenses:start -->
| Crate | Version | License | `root` | `checker` | `fixtures` | `measure` |
|---|---|---|---|---|---|---|
| `addr2line` | 0.27.1 | Apache-2.0 OR MIT |  | transitive |  | transitive |
| `adler2` | 2.0.1 | 0BSD OR MIT OR Apache-2.0 |  | transitive |  | transitive |
| `aho-corasick` | 1.1.5 | Unlicense OR MIT |  |  | transitive |  |
| `allocator-api2` | 0.2.22 | MIT OR Apache-2.0 |  |  | transitive |  |
| `anstream` | 1.0.1 | MIT OR Apache-2.0 |  |  | transitive |  |
| `anstyle` | 1.0.15 | MIT OR Apache-2.0 |  |  | transitive |  |
| `anstyle-parse` | 1.0.1 | MIT OR Apache-2.0 |  |  | transitive |  |
| `anstyle-query` | 1.1.6 | MIT OR Apache-2.0 |  |  | transitive |  |
| `anstyle-wincon` | 3.0.12 | MIT OR Apache-2.0 |  |  | transitive |  |
| `arrayvec` | 0.7.6 | MIT OR Apache-2.0 |  |  | direct |  |
| `arrayvec` | 0.7.9 | MIT OR Apache-2.0 |  | transitive |  |  |
| `autocfg` | 1.5.2 | Apache-2.0 OR MIT |  | transitive | transitive | transitive |
| `backtrace` | 0.3.77 | MIT OR Apache-2.0 |  | transitive |  | transitive |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 |  |  |  | transitive |
| `blake3` | 1.8.9 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception |  | direct |  |  |
| `block-buffer` | 0.10.4 | MIT OR Apache-2.0 |  | transitive |  |  |
| `bump-scope` | 3.0.4 | MIT OR Apache-2.0 |  |  |  | direct |
| `bytes` | 1.12.2 | MIT |  |  | direct |  |
| `camino` | 1.2.6 | MIT OR Apache-2.0 |  | transitive |  |  |
| `cargo-platform` | 0.3.5 | MIT OR Apache-2.0 |  | transitive |  |  |
| `cargo_metadata` | 0.23.1 | MIT |  | direct |  |  |
| `cc` | 1.16.0 | MIT OR Apache-2.0 | transitive | transitive | transitive | transitive |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 |  | transitive |  | transitive |
| `clap` | 4.6.10 | MIT OR Apache-2.0 |  |  | direct |  |
| `clap_builder` | 4.6.10 | MIT OR Apache-2.0 |  |  | transitive |  |
| `clap_derive` | 4.6.9 | MIT OR Apache-2.0 |  |  | transitive |  |
| `clap_lex` | 1.1.2 | MIT OR Apache-2.0 |  |  | transitive |  |
| `color-eyre` | 0.6.5 | MIT OR Apache-2.0 |  | direct |  | direct |
| `color-spantrace` | 0.3.0 | MIT OR Apache-2.0 |  | transitive |  | transitive |
| `colorchoice` | 1.0.6 | MIT OR Apache-2.0 |  |  | transitive |  |
| `constant_time_eq` | 0.6.2 | CC0-1.0 OR MIT-0 OR Apache-2.0 |  | transitive |  |  |
| `cpufeatures` | 0.2.17 | MIT OR Apache-2.0 |  | transitive |  |  |
| `cpufeatures` | 0.3.2 | MIT OR Apache-2.0 |  | transitive |  |  |
| `crossbeam-deque` | 0.8.8 | MIT OR Apache-2.0 |  |  | transitive |  |
| `crossbeam-epoch` | 0.9.21 | MIT OR Apache-2.0 |  |  | transitive |  |
| `crossbeam-utils` | 0.8.23 | MIT OR Apache-2.0 |  |  | transitive |  |
| `crypto-common` | 0.1.7 | MIT OR Apache-2.0 |  | transitive |  |  |
| `digest` | 0.10.7 | MIT OR Apache-2.0 |  | transitive |  |  |
| `either` | 1.19.0 | MIT OR Apache-2.0 |  |  | direct |  |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT | transitive | transitive | transitive | transitive |
| `errno` | 0.3.15 | MIT OR Apache-2.0 |  |  |  | transitive |
| `eyre` | 0.6.14 | MIT OR Apache-2.0 |  | transitive | direct | transitive |
| `find-msvc-tools` | 0.1.18 | MIT OR Apache-2.0 | transitive | transitive | transitive | transitive |
| `foldhash` | 0.2.0 | Zlib |  |  | transitive |  |
| `generic-array` | 0.14.7 | MIT |  | transitive |  |  |
| `gimli` | 0.34.1 | MIT OR Apache-2.0 |  | direct |  | transitive |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 | transitive | transitive | direct | transitive |
| `heck` | 0.5.0 | MIT OR Apache-2.0 |  |  | transitive |  |
| `iced-x86` | 1.22.0 | MIT |  | direct |  |  |
| `indenter` | 0.3.4 | MIT OR Apache-2.0 |  | transitive | transitive | transitive |
| `indexmap` | 2.15.0 | Apache-2.0 OR MIT | transitive | transitive | transitive | transitive |
| `is_terminal_polyfill` | 1.70.2 | MIT OR Apache-2.0 |  |  | transitive |  |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 |  | transitive | transitive | transitive |
| `lazy_static` | 1.5.1 | MIT OR Apache-2.0 |  | transitive |  | transitive |
| `libc` | 0.2.192 | MIT OR Apache-2.0 |  | transitive |  | transitive |
| `libmimalloc-sys` | 0.1.49 | MIT | transitive |  | transitive | transitive |
| `linux-raw-sys` | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |  |  |  | transitive |
| `memchr` | 2.8.4 | Unlicense OR MIT | transitive | transitive | transitive | transitive |
| `mimalloc` | 0.1.52 | MIT | direct |  | direct | direct |
| `miniz_oxide` | 0.9.1 | MIT OR Zlib OR Apache-2.0 |  | transitive |  | transitive |
| `object` | 0.40.0 | Apache-2.0 OR MIT |  | direct |  | transitive |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 |  | transitive | transitive | transitive |
| `once_cell_polyfill` | 1.70.2 | MIT OR Apache-2.0 |  |  | transitive |  |
| `owo-colors` | 4.4.2 | MIT |  | transitive |  | transitive |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT |  | transitive | transitive | transitive |
| `proc-macro-crate` | 3.5.0 | MIT OR Apache-2.0 | direct |  | direct | direct |
| `proc-macro2` | 1.0.109 | MIT OR Apache-2.0 | direct | transitive | direct |  |
| `proc-macro2` | 1.0.112 | MIT OR Apache-2.0 |  |  |  | direct |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | direct | transitive | direct | direct |
| `rayon` | 1.12.0 | MIT OR Apache-2.0 |  |  | direct |  |
| `rayon-core` | 1.13.0 | MIT OR Apache-2.0 |  |  | transitive |  |
| `regex` | 1.13.2 | MIT OR Apache-2.0 |  |  | direct |  |
| `regex-automata` | 0.4.19 | MIT OR Apache-2.0 |  |  | transitive |  |
| `regex-syntax` | 0.8.12 | MIT OR Apache-2.0 |  |  | transitive |  |
| `rustc-demangle` | 0.1.28 | MIT/Apache-2.0 |  | direct |  | transitive |
| `rustix` | 1.1.7 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |  |  |  | direct |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 |  | transitive |  |  |
| `semver` | 1.0.28 | MIT OR Apache-2.0 |  | transitive |  |  |
| `serde` | 1.0.230 | MIT OR Apache-2.0 |  | direct | direct | direct |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 | transitive | transitive | transitive | transitive |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 | transitive | transitive | transitive | transitive |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 |  | direct | direct | direct |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 |  | direct |  |  |
| `sharded-slab` | 0.1.7 | MIT |  | transitive |  | transitive |
| `shlex` | 2.0.1 | MIT OR Apache-2.0 | transitive | transitive | transitive | transitive |
| `strsim` | 0.11.1 | MIT |  |  | transitive |  |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | direct |  | direct | direct |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | transitive | transitive | transitive | transitive |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 |  |  | direct |  |
| `thiserror` | 2.0.24 | MIT OR Apache-2.0 |  | direct |  |  |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 |  |  | transitive |  |
| `thiserror-impl` | 2.0.24 | MIT OR Apache-2.0 |  | transitive |  |  |
| `thread_local` | 1.1.10 | MIT OR Apache-2.0 |  | transitive |  | transitive |
| `tokio` | 1.55.0 | MIT |  |  | direct |  |
| `tokio-macros` | 2.7.2 | MIT |  |  | transitive |  |
| `toml_datetime` | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | transitive | transitive | transitive | transitive |
| `toml_edit` | 0.25.22+spec-1.1.0 | MIT OR Apache-2.0 | transitive | direct | transitive | transitive |
| `toml_parser` | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | transitive | transitive | transitive | transitive |
| `toml_writer` | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 |  | transitive |  |  |
| `tracing` | 0.1.45 | MIT |  | transitive | direct | transitive |
| `tracing-attributes` | 0.1.32 | MIT |  |  | transitive |  |
| `tracing-core` | 0.1.37 | MIT |  | transitive | transitive | transitive |
| `tracing-error` | 0.2.1 | MIT |  | transitive |  | transitive |
| `tracing-subscriber` | 0.3.24 | MIT |  | transitive |  | transitive |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 |  | transitive |  |  |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | transitive | transitive | transitive | transitive |
| `utf8parse` | 0.2.2 | Apache-2.0 OR MIT |  |  | transitive |  |
| `valuable` | 0.1.1 | MIT |  | transitive |  | transitive |
| `version_check` | 0.9.5 | MIT/Apache-2.0 |  | transitive |  |  |
| `windows-link` | 0.101.0 | MIT OR Apache-2.0 |  |  | transitive | transitive |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 |  | transitive |  | transitive |
| `windows-sys` | 0.101.0 | MIT OR Apache-2.0 |  |  | transitive | transitive |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 |  |  |  | transitive |
| `winnow` | 1.0.5 | MIT | transitive | transitive | direct | transitive |
| `zmij` | 1.0.23 | MIT |  | transitive | transitive | transitive |
<!-- licenses:end -->

The checker also links the compiler libraries of the pinned Rust toolchain. They are installed with the toolchain and are not part of this repository.
