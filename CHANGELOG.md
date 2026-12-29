# Changelog

All three crates, `bloodlust`, `bloodlust-macros` and `bloodlust-checker`, share one version.

## 0.6.0

Limits on allocations cost nothing at run time. The checker enforces them, and a check of each call is now something you ask for.

**Upgrade**

- `no_alloc` and `budget(allocations = n)` no longer add a check to your program. Only `cargo bloodlust check` enforces them. To keep the check of each call, write `no_alloc(runtime)` or `budget(allocations = n, bytes = m, runtime)`
- A limit on `bytes` needs `runtime`, because the checker does not know sizes. Without it, the contract does not compile
- `prepare_thread` is now `prepare_counting`. The old name still works and gives a deprecation warning that explains the change. Contracts without `runtime` need neither this call nor the `Counting` allocator, so you can remove both if nothing else uses them
- With an existing expectation file, `check` stops with `BL303` and names each contract that lost its run-time check. Run [`cargo bloodlust review`](docs/cli.md#review) to see the list, add `runtime` where you want the check back, and accept the rest
- `budget(allocations = n)` can now fail the source check. The checker has to show the limit for every path, including unwinding. A higher count or a request that a loop can repeat fails with `BL111`. A call that it cannot follow fails with `BL201` or `BL202`. Restructure the code or add `runtime`
- Install the checker of the same version. Reports use schema 5 with rules version 11. Expectation files keep schema 2. Save new facts for [`--against`](docs/cli.md#compare-saved-facts), because reports from different rules cannot be compared

**Changes**

- The new code `BL111` lists the heap requests that go over the limit of a contract
- `effects`, `no_alloc`, limits on allocations and copies, and the other clauses that only the checker enforces leave the machine code identical. That includes `steps`, whose charges you write yourself. Only `runtime`, `requires` and `ensures` add code. A test compares the assembly with and without them in dev and in release
- `budget(allocations = n)` works on a `const fn`, in a library and in a `#![no_std]` crate, because it adds no code
- `no_alloc` no longer keeps a path to a panic, so it can stand next to `no_panic` and `budget(stack = n)`. `no_alloc(static)` still works and means the same as `no_alloc`
- [`facts --suggest`](docs/cli.md#choose-a-contract) suggests contracts without run-time checks

## 0.5.0

Results for functions without a contract, contracts suggested from them, and a check that fails when a change loses a result you chose to keep.

**Upgrade**

- Install the checker of the same version. Reports, rules and expectation files keep their versions
- The path of a function inside another function, a constant or a static now names what contains it, such as `crate::{fn clock}::now` in place of `crate::clock::now`. Inside a closure or an unnamed constant it has `{closure#0}` or `{constant#0}` in place of `anonymous_0`. If you have a contract on such a function, see the difference with [`cargo bloodlust review`](docs/cli.md#review) and accept it there

**Changes**

- [`cargo bloodlust facts`](docs/cli.md#facts) lists the services, allocations, buffer copies, waits and sources of variation of each function in a target. It needs no contract and changes no source. `--function` shows where each result comes from, and `--json` saves the [complete report](docs/architecture.md#facts-report-schema-1). Code that the checker cannot follow is [listed as a gap or an unknown](docs/rules-and-limits.md#facts-without-contracts), and that includes `async` functions
- [`facts --suggest`](docs/cli.md#choose-a-contract) prints contracts that pass the source checks for this build, with a reason for each clause it leaves out. You decide what a function should promise
- [`facts --against old.json`](docs/cli.md#compare-saved-facts) shows what a change did to the results. It names the call or operation behind each difference and lists the functions affected
- [`facts --against old.json --require keep.json`](docs/cli.md#keep-selected-facts-in-ci) fails with status 1 when a selected result is lost, also when the checker can no longer tell
- Two items with the same name, one in a module and one in a function, no longer share a path
- `check` accepts a contract on a function in the array length of a tuple struct field. It stopped with an error before
- Call paths in the counts of `check` print closures and local functions in type arguments by their definition path, so moving a line does not rename them

## 0.4.0

Checks for values that must be finished, for code that must not wait or panic, for hidden sources of different results and for stack use.

**Upgrade**

- Install the checker of the same version. Reports use schema 4 with rules version 10, and expectation files use schema 2. `cargo bloodlust review --accept` updates an older expectation file
- Scripts that read the JSON result have to use `findings` instead of `bound_findings`, `checks` instead of `check_mode` and the dimension `all` instead of `both`
- If you use automatic checks, upgrade. In 0.3.3 a build script of the checked crate could change what a dependency sees, and a violation could pass. `cargo bloodlust check` was not affected

**Changes**

- `cargo bloodlust check` now works without `--json`. Add `--json result.json` to save a report
- Repeated counts show the counted place and the loop once. The JSON report keeps every step
- `check --json` saves every place for each finding and storage exhaustion note. Gaps in counts and step coverage still have examples. Text shows eight, counts the rest and gives the JSON option. Files in your package and workspace come first
- For the same finding at one place, `check` prefers a path without cleanup or paths through functions marked `#[cold]`. `BL105` shows a shortest path
- [`linear::Duty`](docs/obligations.md) marks a value that must be finished, wherever it is stored or sent. `cargo bloodlust check` follows it through the whole crate and reports each normal path that loses one, with the new code `BL103`. An initializer can borrow the value briefly or finish it. A raw read, `ptr::replace`, `transmute_copy` or `copy_nonoverlapping` of the value gives `BL202`. The same code applies to unreviewed unsafe standard library calls and intrinsics with a type argument that can store the value, including `MaybeUninit` and `ManuallyDrop`. For `transmute`, the check covers the owner itself and can miss a change to its storage. A raw write to one union field can overwrite another and gives `BL202` if the union can store the value. The check follows generic constants even with some arguments still unknown. In each initializer it follows, every conversion to a function pointer counts, even in an unselected branch. Only standard library constants can narrow the choice to the stored functions. It follows function symbols in `asm!`, but misses symbols used only in `global_asm!` and initializers used only in patterns. This needs no contract. Without the checker, dropping an open duty panics
- `build` checks a workspace library again when an earlier `check` of the program used it only as a dependency. Both commands can use the same cache
- Automatic checks can detect settings from a member directory or `--config` that affect only one build. A changing value from the selected package's build script, such as a time stamp, can now pass if the crate does not read it. See the [limits of automatic environment checks](docs/architecture.md#limits-of-automatic-environment-checks)
- Automatic checks keep build script settings local to each crate. In 0.3.3 a dependency could see the selected crate's settings and a violation could pass. Automatic checks now stop if they cannot verify the parent Cargo process or read its initial environment through Linux `/proc`
- The checker uses the system allocator to reduce startup time for each compiler call
- The driver ignores empty library search entries separated by `:` or `;`. A build script or Cargo configuration that changes the private `BLOODLUST_DRIVER_LIB` setting now stops the check
- Applications and dependencies can set `CARGO_PKG_VERSION` in a build script. The checker reserves this setting only for packages named `bloodlust`, where it identifies the runtime
- Build scripts can set `LD_LIBRARY_PATH` without stopping the checker. Crates see the same path as in a normal Cargo build. Conflicting [request, marker or package settings](docs/cli.md#environment-and-cargo-configuration) now stop the check, including a package name that could make automatic checks skip the target
- `linear::Unfinished` returns a value with its error. `drain` and `try_drain` end every value of a vector. `Queue` hands values to scoped threads and returns what nobody received. `finish_writer` reports the write error that dropping a `BufWriter` hides
- [`must-finish`](docs/obligations.md#threads-to-join-and-writers-to-flush) in the manifest applies the same check to `JoinHandle` and `BufWriter`. A raw thread ID from `into_pthread_t` does not count as a join
- An expectation file can list the followed types in `must_finish`. The new code `BL304` means that a build follows others. Such a file needs no contract. One `bloodlust::linear::Duty` entry covers every runtime version. A re-export counts once. An unreviewed version can give `BL201`. Each finding names its type in `subject`
- Stack limits include the function pointer adapter for `ensures` and `#[track_caller]`, also used by an untracked trait method with a tracked implementation
- `deterministic` follows the same caller tracking rules for function pointers and trait objects in generic and concrete functions, including blanket implementations
- `#[requires_fn]` works when a `#![no_std]` crate imports `std` under another name, even with a local type named `bool`
- Conditions accept the smallest signed integer of each type, including `-128i8`
- Conditions accept primitive and slice types passed through a macro’s `$t:ty` argument
- Generated checks compile with `#![deny(unused_qualifications)]`
- `requires` alone keeps the body’s source positions. A failed check points to the contract unless the function has `#[track_caller]`. `deterministic` rejects reads of the contract caller’s location
- An input check reads the parameter even when the body declares or imports a constant with the same name
- A condition on a function with two parameters of the same name now gives a compile error, even when a macro made the two names distinct to Rust
- [`steps`](docs/counts.md#check-every-loop) now follows the caller’s budget into an immediately called closure with no arguments. A loop that charges the caller on every cycle can pass with `ensures`. Charge in the loop or use a charge helper without `ensures`
- [`requires` and `ensures`](docs/rules-and-limits.md#conditions) check inputs and normal returns in every build. The [Kani recipe](docs/verification.md#conditions) proves examples with those same checks. A contract with only conditions can omit `effects(...)`. The checker reports it as `run-time-only`
- The JSON result lists every reason for a failure in `findings`, including `BL104`, `BL105` and `BL106`. The field `bound_findings` is gone. Each contract also has [`checks`](docs/cli.md#result-file) with one outcome for every request, so a budget that only the running program can check is visibly `not-run`. `checks` replaces `check_mode`
- `BL104`, `BL105` and `BL106` count every place in your code that leads to a copy, an unmetered cycle or a new step budget. Two calls to the same library function count as two places
- [`cargo bloodlust review`](docs/cli.md#review) shows how the contracts differ from the expectation file and updates it with `--accept`
- [`no_block`](docs/rules-and-limits.md#waiting) asks the checker to reject every path to an operation that may wait for a lock, another thread, a timer or I/O, with the new code `BL107`. `try_lock`, atomics and waking a thread pass. Channel operations such as `try_recv` fail, because they take a lock inside. The clause is not a time limit
- [`deterministic`](docs/rules-and-limits.md#sources-of-variation) asks the checker to reject every path to a listed source of variation, with the new code `BL108`. That covers services, hash tables, addresses, atomics and other shared state, float arithmetic, and asking whether storage is left. The checker also follows allocation errors through library calls and checks pointers in constants. Some text conversions and formatters remain unknown. A pass means no listed sources of variation, and does not prove equal results
- Dropping an `RwLock` guard, `Condvar::notify_one`, `Condvar::notify_all`, `Thread::unpark` and `spin_loop` no longer give an unknown
- Expectation files use schema 2, where `clauses` lists `copies`, `steps`, `no-block`, `deterministic`, `stack`, `no-panic`, `no-panic-if-valid`, `requires` and `ensures`. `review --accept` updates a file of schema 1
- `inferred.unknowns` in the JSON result can list an entry with the dimension `waiting` for a contract without `no_block`, or `variation` for one without `deterministic`. The contract still passes. [Scripts that require an empty list](docs/cli.md#result-file) have to read `dimension` as well. The dimension `both` is now `all`
- `budget(stack = n)` [limits the bytes of stack](docs/rules-and-limits.md#stack-limits) that a call uses with everything that it calls. The new command [`cargo bloodlust build`](docs/cli.md#build) builds one x86-64 Linux executable, [follows its machine code](docs/architecture.md#stack-bounds-of-an-executable) and judges every limit in exactly the file that it then writes to `target/bloodlust/`. A bound above the limit has the new code `BL109`. Code that cannot be followed completely, such as a path that can panic, is unknown and never a pass
- `no_panic` says that a call [cannot start or resume a panic](docs/rules-and-limits.md#no-panic), not even one that it would catch. `cargo bloodlust build` judges it in the machine code of the finished executable. A path to a panic has the new code `BL110` and lists the known source lines. Code that cannot be followed is unknown and never a pass. A pass does not exclude an abort, an endless loop or a failed allocation
- [`no_panic(if_valid)`](docs/rules-and-limits.md#no-panic) asks for a guarantee when the caller meets `requires`. The check stays in the program. A `conditional` result shows the caller’s obligation and one valid input. A failing result check or a failing input check of a callee still counts
- `cargo bloodlust check` lists a stack limit and `no_panic` as `not-run` with the evidence `executable`, and says `pass (source only)` for such a contract. The stack bound includes condition checks and the body of `ensures`. A condition that can fail counts against `no_panic`
- `cargo bloodlust build` also reports values that are not finished, for the program and the workspace libraries in it
- [`cargo bloodlust verify`](docs/cli.md#verify) judges a program again with nothing but the report of `build`
- Two checks of the same target at the same moment no longer end with `cargo reused an earlier build of the selected target`. A rare case, and never a wrong pass
- The [`Scratch` guide](docs/scratch-memory.md#choose-the-size) explains why `peak()` is the size to use and when to reserve first
- The [skill for coding agents](README.md#skill-for-coding-agents) now covers general Rust design, performance, testing and the ownership of threads and tasks, so agents need no second Rust skill
- The [guide to `cargo fix`](docs/cli.md#after-cargo-fix) explains how to keep it from skipping automatic checks. Earlier versions have the same gap

## 0.3.3

Known counts for more code, and clearer JSON results.

- An `asm!` block that promises `pure` with `nomem` or `readonly` no longer makes the count of requests unknown. If it also promises `nostack`, the counts of copies and relocations stay known too. It still gives no answer for `steps`. See [assembly](docs/counts.md#assembly)
- `Vec::resize` and `vec![x; n]` with plain values such as numbers have a known copy count: [a fill makes no buffer copy](docs/counts.md#copies-and-relocations). With elements that own a buffer, each clone still counts
- The [result file reference](docs/cli.md#result-file) explains `bound_findings`, where `BL104`, `BL105` and `BL106` appear
- Reports use rules version 9

## 0.3.2

Faster checks, faster `Scratch` lists and cheaper budgets, and more generic library code.

- Generic contracts can check [collection operations](docs/rules-and-limits.md#library-code-chosen-by-element-type) such as collecting from a slice, `to_vec`, `extend_from_slice`, slice comparisons and sorting. The checker follows the possible library implementations and lists the work that the caller supplies
- Reports use rules version 8 with schema 3
- Repeated checks reuse compiler queries and still analyze every contract. On the largest library, [an unchanged check](docs/performance.md#repeated-checks-after-031) used about 70% less CPU time. The dev cache grew from 99 to 277 MiB
- [Installing the checker from source](docs/performance.md#building-the-checker-after-031) used 20% less CPU time in clean builds. The two binaries grew by 1.3 MiB together
- `Counting` skips idle requests with one phase test. Open measurements use fewer instructions for allocations, zeroed allocations and growth. See [performance](docs/performance.md)
- When a guard closes, it checks for an existing panic only if the budget failed or accounting was incomplete. It still refuses to open while the thread unwinds
- The macro borrows attributes and builds fewer `syn` features, reducing the cost of clean release builds
- The macro skips token formatting until it finds a possible duplicate contract
- `try_push` and `try_extend` do less work for each value. Filling one long list with `try_push` takes 25% less time, and many lists that grow in turn 15% less, or 9% less with `push`
- The same change makes some cache keys 1% to 2% slower, 4 to 9 ns per key. A loop that fills one list with `push` can be 30% slower when its code lands on an unlucky address. [Performance](https://github.com/praveenperera/bloodlust/blob/master/docs/performance.md#what-changed-after-031) has all numbers

## 0.3.1

Generic functions, and limits on copies and steps. This is the first published 0.3 version. The tag `v0.3.0` exists, but its release stopped before publication because of an error in a release test.

- Contracts on generic functions and methods use the bounds on the function and its `impl`. The checker lists caller operations and checks callbacks passed to them. With `T` as a type parameter, some library functions such as `collect`, `to_vec` and `extend_from_slice` [still give an unknown](docs/rules-and-limits.md#library-code-chosen-by-element-type)
- The checker [bounds heap requests and logical copies](docs/counts.md) on normal returns and on all paths, including unwinding. It lists buffer moves separately. Positive heap limits remain run-time checks
- `budget(copies = n)` and `no_copy` require a static bound. The `steps` clause checks that every cycle spends from a caller’s budget or a loan
- The report uses schema 3 and rules version 7. Install the matching checker
- The `steps` feature, on by default, adds `Steps` to limit work, lend part of a budget and return `StepsExhausted` when a charge does not fit

## 0.2.1

Maps and sets that grow.

- The checker follows `HashMap` and `HashSet` growth, including hashing and element cleanup. Growth can allocate. A failed `try_reserve` returns an error
- Creating a table with `RandomState` needs `fs` because Linux can read the seed from `/dev/urandom`. A supplied table needs no new seed
- The rules have version 6. Install the matching command and driver together

## 0.2.0

Lists and boxes without the heap.

- `Scratch` lends a fixed buffer to the standard `Vec` and `Box`. Nothing in it can outlive it or survive a `reset`, which the compiler checks. [Scratch memory](https://github.com/praveenperera/bloodlust/blob/master/docs/scratch-memory.md) shows when to use it instead of a borrowed slice or an arena
- `try_push`, `try_extend`, `try_collect` and `try_box` return an error when the buffer is full. The error holds everything that did not fit. `try_extend_from_slice` adds a whole slice or nothing
- `scope` and `scope_with_limit` lend a part of the buffer to a part of the work. `used`, `remaining` and `peak` show how much is in use
- `cargo bloodlust check` follows the actual allocator of a `Vec` or `Box`. Fixed storage passes `no_alloc`. An allocator that can continue on the heap, reads the clock or calls foreign code is reported with the path to that line. Version 0.1.0 reported every vector that can grow
- The result says separately whether a contract can end the program when its storage runs out
- Each finding and storage note counts the places to change, including different calls at the same position. The text lists up to eight places and the JSON report gives a shortest path for up to 16. Both say how many they leave out
- `no_alloc(static)` gives the same heap check as `no_alloc` in `cargo bloodlust check`, with no run-time guard, counting allocator, or thread setup. It needs only the `contract` feature
- `TcpStream::connect_timeout` needs `clock` as well as `net`. Home directory lookups need `fs` as well as `env`
- The checker follows initializers of `Once`, `OnceLock`, `LazyLock` and `thread_local!` values. It follows the closure in `catch_unwind` and reports a possible allocation for the caught panic
- The checker follows `HashMap` and `HashSet` lookups, including the key's hashing and equality checks. Growing a table still gives an unknown result
- The checker accepts reviewed x86 arithmetic and assembly that promises `pure` with `nomem` or `readonly`. Assembly outputs can still change the target of a function pointer
- Cargo features `contract`, `budget`, `linear` and `scratch` select parts of the library. All are on by default. A contract with `no_alloc` or `budget(...)` needs both `contract` and `budget`
- The checker uses the private compiler interfaces of Rust 1.101.0 on x86-64 Linux. The library and macros require Rust 1.100 or later
- The GitHub release includes a prebuilt checker for a minimal Rust installation. Verify its build attestation before extracting it
- `cargo bloodlust enable` adds checks to `cargo check` for a reviewed target. Use `cargo bloodlust disable` to remove them
- `check` and `inventory` now accept `--workspace` and repeated `-p`, `--lib` and `--bin` options. They share one build. The summary counts targets without contracts separately. A check can pass with reviewed empty targets only if it judges at least one contract
- Workspace checks include every binary Cargo builds by default, including binaries that require a dependency feature. The result names binaries skipped because their required features are disabled
- A workspace can include both the reviewed `bloodlust` library and a package that uses its allocation guards. The checker verifies the library in the same build
- An invalid contract in a workspace expectation file now reports the package, target and policy error
- An edit to a crate that the runtime does not use no longer forces all contract crates to rebuild
- A local build script no longer forces a new build of all crates.io dependencies. The checker still runs the script on each check
- When compilation fails, the JSON result lists the first five compiler errors with source locations and the number of errors left out
- The rules have version 5. Install the command again, because it refuses the reports of an older version

## 0.1.2

Repeated checks are much faster. `cargo bloodlust` now keeps dependency builds in a [private cache](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md#dependency-cache) and compiles only what changed. It still analyzes the selected target on every run.

- The first check of a target still compiles everything, and so does a check with another working directory, profile or feature set
- When a path, Git or vendored dependency changes, that dependency, `bloodlust` and every crate that uses one of them are compiled again
- When the project has its own procedural macros, their users, `bloodlust` and every crate that uses it are compiled on every run
- When a build script does not come from a crates.io download, nothing is kept and the command names the package. This includes every project that vendors all its dependencies
- The cache is in `~/.cache/bloodlust` and has no size limit. `BLOODLUST_CACHE_DIR` selects another directory. If the default directory cannot be used, the command prints a warning and works without it

The command now runs `cargo check` instead of `cargo build`, so it no longer reports errors from code generation or linking of the selected target. Run `cargo build` separately to find them.

Fixed a check of the wrong profile. When a project set `build.profile = "release"` or `CARGO_BUILD_PROFILE=release`, a check without `--release` analyzed the release build but reported the dev profile, so code that exists only in dev builds could pass unseen. The command now ignores both settings. Versions 0.1.0 and 0.1.1 are affected.

`cargo bloodlust --version` prints the version of the checker and its pinned toolchain.

The repository has a [skill for coding agents](https://github.com/praveenperera/bloodlust/blob/master/README.md#skill-for-coding-agents). It teaches them to design with Bloodlust, choose and repair contracts, and read the checker’s results.

## 0.1.1

Fixed a checker bug that stopped valid crates from compiling. Projects that used `thiserror` could get an error about `extern crate std as core`. Calls to a crate’s own exported macros through `crate::` could cause an error or a future compatibility warning. The checker also accepts crates that register their own tools or enable the same nightly features.

Update the library and the checker together. If the selected package depends directly on a different version of `bloodlust`, `inventory` and `check` now stop before the build and show how to match the versions.

## 0.1.0

First release.

- `#[contract(effects(...))]` declares which services a function may use: files, network, standard streams, clock, environment and processes
- `no_alloc` and `budget(allocations = ..., bytes = ...)` limit the heap requests of a call. A call that exceeds its limit panics after its body
- `check` measures one call and returns the value together with the numbers instead of a panic
- `Counting` wraps the allocator of your program, and `prepare_thread` prepares each thread that enters a budget
- `linear::run` lends out a resource that has to be finished or aborted before the scope can return. This is checked by the type system
- `cargo bloodlust check` follows every call of a contract and reports undeclared services and allocations with their call paths. `cargo bloodlust inventory` lists the contracts of a target

The library works on stable Rust. The command is a separate install, runs on `x86_64-unknown-linux-gnu` and needs `nightly-2026-11-10`. [Rules and limits](https://github.com/praveenperera/bloodlust/blob/master/docs/rules-and-limits.md) describes what a pass covers and what it does not.
