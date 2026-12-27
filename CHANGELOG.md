# Changelog

All three crates, `bloodlust`, `bloodlust-macros` and `bloodlust-checker`, share one version.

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
