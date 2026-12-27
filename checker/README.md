# bloodlust-checker

The `cargo bloodlust` command. It checks that functions with a [Bloodlust](https://github.com/praveenperera/bloodlust) contract reach no undeclared service, such as the clock, files or the network, and no undeclared allocation.

It runs on `x86_64-unknown-linux-gnu` and uses private compiler interfaces. A prebuilt driver matched to Rust 1.101.0 or 1.100.1 runs with the minimal stable installation. To build from source, use the following commands.

```sh
rustup toolchain install 1.101.0 --profile minimal --component rustc-dev,llvm-tools
RUSTC_BOOTSTRAP=bloodlust_driver cargo +1.101.0 install bloodlust-checker --all-features --locked
```

`--all-features` builds the compiler driver, and the command does not work without it. Use the same version of the checker and the library.

The command uses `cargo check`. It reuses dependency builds in a [private cache](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md#dependency-cache) and analyzes the selected target every time. Run `cargo build` separately for code generation and linking.

With a reviewed `expect.json`, run `cargo bloodlust enable` to show violations and unknowns as compiler errors during `cargo check`. Run `cargo bloodlust disable` to remove the project setting.

- [Introduction](https://github.com/praveenperera/bloodlust#readme)
- [Command reference](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md)
- [Rules and limits](https://github.com/praveenperera/bloodlust/blob/master/docs/rules-and-limits.md)

The library part of this crate exists for the command and its tests. Its API can change in any version.

Licensed under Apache-2.0.
