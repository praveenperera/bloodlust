# Changelog

All three crates, `bloodlust`, `bloodlust-macros` and `bloodlust-checker`, share one version.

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
