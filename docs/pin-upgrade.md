# Upgrading the pinned compiler

The checker uses private interfaces of one exact nightly compiler. Its rules describe the standard library of that compiler. Move both together, in one commit, and state the reason in its message.

The library and the macro are not affected. They build on stable Rust.

## When to upgrade

- A project that you check needs a newer language or library feature
- The pinned distribution is no longer available
- The checker needs a compiler fix

## What belongs to the pin

| File | Content |
|---|---|
| [`checker/toolchain-pin.json`](../checker/toolchain-pin.json) | Channel, commit, host and components. The command and the recipes read it |
| `checker/src/driver.rs`, `checker/src/driver/` | The only code that uses compiler interfaces |
| `checker/src/driver/rules.rs` | How the checker matches definitions, types and layouts |
| `checker/src/driver/rules/` | Standard library paths, service rules and reviewed intrinsics |
| `checker/tests/command_protocol.rs`, tests in `checker/src/command/toolchain.rs` and `checker/src/driver/tests.rs`, `checker/tests/golden/` | Fixed copies of the channel or commit |
| [`cli.md`](cli.md), [`rules-and-limits.md`](rules-and-limits.md), [`README.md`](../README.md), [`checker/README.md`](../checker/README.md), [`fixtures/README.md`](../fixtures/README.md) | Install commands and the rule tables |

Miri has a pin of its own at the top of the `justfile`. It checks the library and can move separately.

## Steps

1. **Choose a nightly** that has every component for `x86_64-unknown-linux-gnu`. The component `rustc-dev` is missing on some days.

   ```sh
   curl -s https://static.rust-lang.org/dist/2026-11-10/channel-rust-nightly.toml \
     | grep -A3 '^\[pkg.rustc-dev.target.x86_64-unknown-linux-gnu\]'
   ```

2. **Edit the pin.** Set `channel`, and set `commit` to the full `commit-hash` that `rustc -vV` of this nightly prints.

3. **Install it into a new private home.** Your own toolchains stay as they are, and you can return to the old pin at any time.

   ```sh
   export BLOODLUST_PIN_HOME="$PWD/_scratch/rustup-pin-next"
   just pin-install
   ```

   This fails when the commit differs from the pin.

4. **Repair the driver.**

   ```sh
   just clippy
   ```

   The driver matches every statement, value, call and shim kind by name. A kind that is new in the compiler is a build error. Decide whether it can run code. If it can and the checker cannot follow it, report it as unknown. Never add a catch-all arm.

5. **Bind the rules again.** Check that the rules still name real definitions and that the public API has no new gaps.

   ```sh
   RUSTUP_HOME="$BLOODLUST_PIN_HOME" cargo +nightly-2026-11-10 test --manifest-path checker/Cargo.toml \
     --all-features --locked --bin bloodlust-driver -- every_rule_names_a_definition public_service_api
   ```

   Use the new channel in this command. Find where the definition moved, and read its body before you change the path. A matching name does not mean that the behavior is the same.

   - Read each function whose rule is not followed into its body, because nothing else checks that rule
   - Check changes to the public functions, trait methods and generic samples in `checker/src/driver/tests/public_api.rs` before updating the count. Give a reason for each accepted gap
   - Check that every function of `core` and `alloc` that returns `!` still ends in a panic, an abort or undefined behavior. One rule covers all of them
   - Check that the compiler flags in `checker/src/driver/wrapper.rs` still exist and mean the same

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
