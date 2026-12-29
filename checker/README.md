# bloodlust-checker

The `cargo bloodlust` command. It checks that functions with a [Bloodlust](https://github.com/praveenperera/bloodlust) contract reach no undeclared service, such as the clock, files or the network, and no undeclared allocation.

Use [`cargo bloodlust facts -p PACKAGE --lib`](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md#facts) before adding contracts. Add `--suggest` for checked proposals or `--json old.json` for a baseline. Use `--against old.json` to compare changes and add `--require keep.json` to fail CI on lost selected facts.

Add `--json result.json` to `cargo bloodlust check` to save the result. Each finding points to the calls to change in your crate. The text shows up to eight places and the JSON report gives a path through every place. Both give the exact total. An unknown result fails the check and is counted separately from a violation.

It runs on `x86_64-unknown-linux-gnu` and uses private compiler interfaces. A prebuilt driver matched to Rust 1.101.0 runs with the minimal stable installation. To build from source, use the following commands.

```sh
rustup toolchain install 1.101.0 --profile minimal --component rustc-dev,llvm-tools
RUSTC_BOOTSTRAP=bloodlust_driver cargo +1.101.0 install bloodlust-checker --all-features --locked
```

`--all-features` builds the compiler driver, and the command does not work without it. Use the same version of the checker and the library.

The command uses `cargo check`. A [private cache](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md#dependency-cache) holds dependency builds and compiler query results for selected targets. Bloodlust analyzes each selected target every time. Use `--workspace` or repeat `-p`, `--lib` and `--bin` to check several targets in one build. Run `cargo build` separately for code generation and linking.

That build judges no contract about the finished program. For stack limits and `no_panic`, run [`cargo bloodlust build`](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md#build). The result holds for the file that it writes, and `cargo bloodlust verify` checks later that the file is still the same.

With a reviewed `expect.json`, run `cargo bloodlust enable` to show violations and unknowns as compiler errors during `cargo check`. Run `cargo bloodlust disable` to remove the project setting.

Automatic checks use Linux `/proc` to read the initial environment of the parent Cargo process. If access is restricted, use `cargo bloodlust check`. Put shared environment settings in the workspace root configuration so both builds see them. `cargo fix` skips automatic checks, and the next `cargo check` can then pass without a check. Prevent that with `cargo fix --config 'build.rustc-workspace-wrapper=""'`, or run `cargo bloodlust check` afterwards.

Build scripts can set `LD_LIBRARY_PATH` for the crate. Bloodlust locates its compiler libraries separately. Leave [compiler settings and package identity](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md#environment-and-cargo-configuration) to Cargo and Bloodlust.

- [Introduction](https://github.com/praveenperera/bloodlust#readme)
- [Command reference](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md)
- [Rules and limits](https://github.com/praveenperera/bloodlust/blob/master/docs/rules-and-limits.md)

The library part of this crate exists for the command and its tests. Its API can change in any version.

Licensed under Apache-2.0.
