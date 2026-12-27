# Reviewing a stable compiler release

The checker uses private interfaces of one exact stable compiler per driver. Its rules describe the standard library of that compiler. Review both together. The [binary release guide](driver-releases.md) describes packaging and support for multiple releases.

The library and macros require Rust 1.100 or later. Run `just check-install` once and `just check` to compile both with all features on Rust 1.100.1. The checker requires Rust 1.101.0.

## When to upgrade

- A project that you check needs a newer language or library feature
- The pinned distribution is no longer available
- The checker needs a compiler fix

## What belongs to the pin

| File | Content |
|---|---|
| [`checker/toolchain-pin.json`](../checker/toolchain-pin.json) | Channel, commit, host and components. The command and the recipes read it |
| `checker/src/driver.rs`, `checker/src/driver/` | The only code that uses compiler interfaces |
| `checker/src/driver/rules.rs` | Definition paths in the standard library, and the reviewed intrinsics |
| `checker/tests/command_protocol.rs`, tests in `checker/src/command/toolchain.rs` and `checker/src/driver/tests.rs`, `checker/tests/golden/` | Fixed copies of the channel or commit |
| [`cli.md`](cli.md), [`rules-and-limits.md`](rules-and-limits.md), [`README.md`](../README.md), [`checker/README.md`](../checker/README.md), [`fixtures/README.md`](../fixtures/README.md) | Install commands and the rule tables |

Miri has a pin of its own at the top of the `justfile`. It checks the library and can move separately.

## Steps

1. **Choose a stable release** that has every component for `x86_64-unknown-linux-gnu`. Confirm that the release manifest lists `rustc-dev` for the host.

   ```sh
   curl -s https://static.rust-lang.org/dist/channel-rust-1.101.0.toml \
     | grep -A3 '^\[pkg.rustc-dev.target.x86_64-unknown-linux-gnu\]'
   ```

2. **Edit the pin.** Add a registry entry or replace the primary development release. Set `channel`, and set `commit` to the full `commit-hash` that `rustc -vV` of this release prints.

3. **Install it into a new private home.** Your own toolchains stay as they are, and you can return to the old pin at any time.

   ```sh
   export BLOODLUST_PIN_HOME="$PWD/_scratch/rustup-pin-next"
   just driver-toolchains
   ```

   This fails when the commit differs from the pin.

4. **Repair the driver.**

   ```sh
   just clippy
   ```

   The driver matches every statement, value, call and shim kind by name. A kind that is new in the compiler is a build error. Decide whether it can run code. If it can and the checker cannot follow it, report it as unknown. Never add a catch-all arm.

5. **Bind the rules again.** This test lists every rule that names nothing in the new library.

   ```sh
   RUSTUP_HOME="$BLOODLUST_PIN_HOME" RUSTC_BOOTSTRAP=bloodlust_driver cargo +1.101.0 test --manifest-path checker/Cargo.toml \
     --all-features --locked every_rule_names_a_definition
   ```

   Review the compiler strict version hashes of `core`, `alloc` and `std` in `checker/src/driver/standard.rs`. The driver compares them to the loaded libraries before building the graph. For a new compiler, read `tcx.crate_hash(krate)` in a test compilation of an empty library. The hash identifies the reviewed crate in rustc metadata. It does not authenticate the distribution.

   Compare complete records with the [release comparison tool](driver-releases.md#compare-releases).

   ```sh
   just driver-consumer
   ```

   Use the new channel in the driver test. Find where the definition moved, and read its body before you change the path. A matching name does not mean that the behavior is the same.

   - Read each function whose rule is not followed into its body, because nothing else checks that rule
   - Check that every function of `core` and `alloc` that returns `!` still ends in a panic, an abort or undefined behavior. One rule covers all of them
   - Check that the compiler options in `checker/src/driver.rs` still exist and mean the same

6. **Raise the rules version** in `checker/src/report.rs` when a rule was added, removed or changed. Update the tables in [Rules and limits](rules-and-limits.md#rules). `just stable` compares the names.

7. **Run the controls again.**

   ```sh
   just checker
   ```

   This repeats every example that must pass and every one that must fail, in both profiles, and compares the codes and call paths. It also requires that no positive example has an unknown operation.

8. **Update the fixed copies and commands** in the table above, then run everything.

   ```sh
   just accept
   ```

   The measurements in [Performance](performance.md) belong to one compiler. Repeat them with `just measure` on a quiet machine.

## When a control changes its result

| Result | What to do |
|---|---|
| An example that must pass is now unknown | Find the operation in the call path. Follow its new body, or review it and add an exact rule |
| An example that must fail now passes | Stop. The checker lost an operation. Find where the call went before anything else |
| Another call path to the same operation | Accept it only when the new path is a real shortest path |

Do not remove a contract, declare another service or drop an unknown to get a passing result.

## Afterwards

Install the command and the driver again from the same revision. The old driver refuses the new compiler.
