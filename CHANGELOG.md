# Changelog

All three crates, `bloodlust`, `bloodlust-macros` and `bloodlust-checker`, share one version.

## 0.2.0

Lists and boxes without the heap.

- `Scratch` lends a fixed buffer to the standard `Vec` and `Box`. Nothing in it can outlive it or survive a `reset`, which the compiler checks. [Scratch memory](https://github.com/praveenperera/bloodlust/blob/master/docs/scratch-memory.md) shows when to use it instead of a borrowed slice or an arena
- `try_push`, `try_extend`, `try_collect` and `try_box` return an error when the buffer is full. The error holds everything that did not fit
- `scope` and `scope_with_limit` lend a part of the buffer to a part of the work. `used`, `remaining` and `peak` show how much is in use
- `cargo bloodlust check` follows the actual allocator of a `Vec` or `Box`. Fixed storage passes `no_alloc`. An allocator that can continue on the heap, reads the clock or calls foreign code is reported with the path to that line. Version 0.1.0 reported every vector that can grow
- The result says separately whether a contract can end the program when its storage runs out
- Each finding and storage note counts the places to change, including different calls at the same position. The text lists up to eight places and the JSON report gives a shortest path for up to 16. Both say how many they leave out
- `no_alloc(static)` gives the same heap check as `no_alloc` in `cargo bloodlust check`, with no run-time guard, counting allocator, or thread setup. It needs only the `contract` feature
- `TcpStream::connect_timeout` needs `clock` as well as `net`. Home directory lookups need `fs` as well as `env`
- The checker follows initializers of `Once`, `OnceLock`, `LazyLock` and `thread_local!` values. It follows the closure in `catch_unwind` and reports a possible allocation for the caught panic
- The checker accepts reviewed x86 arithmetic and assembly that promises `pure` with `nomem` or `readonly`. Assembly outputs can still change the target of a function pointer
- Cargo features `contract`, `budget`, `linear` and `scratch` select parts of the library. All are on by default. A contract with `no_alloc` or `budget(...)` needs both `contract` and `budget`
- The checker uses the private compiler interfaces of Rust 1.101.0 on x86-64 Linux. The library and macros require Rust 1.100 or later
- `cargo bloodlust enable` adds checks to `cargo check` for a reviewed target. Use `cargo bloodlust disable` to remove them
- The rules have version 5. Install the command again, because it refuses the reports of an older version

## 0.1.1

The checker now uses `cargo check` and keeps dependencies in a [private cache](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md#dependency-cache). If the cache is read-only or access is denied, the command warns once and uses a temporary build. It analyzes the selected target on every run. Run `cargo build` separately to check code generation and linking.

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
