# bloodlust-checker

The `cargo bloodlust` command. It checks that functions with a [Bloodlust](https://github.com/praveenperera/bloodlust) contract reach no undeclared service, such as the clock, files or the network, and no undeclared allocation.

Each finding points to the calls to change in your crate. The text shows up to eight places and the JSON report gives up to 16 with a shortest path through each one. Both give the exact total. An unknown result fails the check and is counted separately from a violation.

It runs on `x86_64-unknown-linux-gnu` and needs one exact nightly compiler. Your default toolchain stays as it is.

```sh
rustup toolchain install nightly-2026-11-10 --profile minimal --component rustc-dev,llvm-tools
cargo +nightly-2026-11-10 install bloodlust-checker --all-features --locked
```

`--all-features` builds the compiler driver, and the command does not work without it. Use the same version of the checker and the library.

- [Introduction](https://github.com/praveenperera/bloodlust#readme)
- [Command reference](https://github.com/praveenperera/bloodlust/blob/master/docs/cli.md)
- [Rules and limits](https://github.com/praveenperera/bloodlust/blob/master/docs/rules-and-limits.md)

The library part of this crate exists for the command and its tests. Its API can change in any version.

Licensed under Apache-2.0.
