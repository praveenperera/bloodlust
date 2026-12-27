# Checking

`cargo bloodlust` is optional. The library works without it on stable Rust, but nothing else checks `effects(...)`.

## Install the matching checker

It runs on `x86_64-unknown-linux-gnu` only, and needs one pinned nightly compiler. Your project and your default toolchain stay as they are. Ask before you install a toolchain on someone's machine.

The checker must have the version of `bloodlust` in `Cargo.lock`. `cargo install --list` shows the version that is installed, as `bloodlust-checker`.

```sh
rustup toolchain install nightly-2026-11-10 --profile minimal --component rustc-dev,llvm-tools
cargo +nightly-2026-11-10 install bloodlust-checker --version 0.1.1 --all-features --locked
```

On another platform, run the checker in Linux CI. Until then, call every `effects(...)` declared and unchecked.

## Inventory, review, check

This is the whole `src/main.rs` of a package called `demo`.

```rust
use std::{alloc::System, time::Instant};

use bloodlust::{Counting, contract, prepare_thread};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

/// Dims a frame to black within one second
#[contract(effects(), no_alloc)]
fn fade(started: Instant, now: Instant, pixels: &mut [u8]) {
    let level = brightness(started, now);
    for pixel in pixels {
        *pixel = level.min(*pixel);
    }
}

fn brightness(started: Instant, now: Instant) -> u8 {
    let elapsed = now.duration_since(started).as_millis();
    u8::MAX.saturating_sub(u8::try_from(elapsed / 4).unwrap_or(u8::MAX))
}

fn main() {
    prepare_thread().expect("Counting is the global allocator");

    let now = Instant::now();
    let mut pixels = [9, 255];
    fade(now, now, &mut pixels);
    assert_eq!(pixels, [9, 255]);
}
```

List its contracts once.

```sh
cargo bloodlust inventory --manifest-path Cargo.toml -p demo --bin demo --release --out expect.json
```

```json
{
  "schema": 1,
  "package": "demo",
  "target": {"kind": "bin", "name": "demo"},
  "features": [],
  "roots": [
    {"path": "crate::fade", "effects": [], "allocation": {"kind": "none"}}
  ]
}
```

The file says what the source declares, including contracts that fail. Read each line, ask whether the function should be allowed exactly that, and commit the file. From then on, edit it by hand together with the contract. `--out` never replaces a file. Don't delete and regenerate it to make a check pass, because that approves whatever the code says now.

The result goes to standard error, after Cargo's progress, and to the JSON file.

```sh
cargo bloodlust check --manifest-path Cargo.toml -p demo --bin demo --release --expect expect.json --json target/bloodlust.json
```

```text
bloodlust: package `demo`, bin `demo`, release profile, features []
pass crate::fade
assumes: panic-machinery, meter-instrumentation
result: pass, all 1 contracts hold
```

**Established:** in this build, no path from `fade` reaches a service or a heap request, given the listed assumptions and the checker's rules for the standard library. **Not established:** another target, profile, feature set, or compiler, correct results, freedom from panics, or a positive budget. The output marks a positive budget as checked only when the code runs.

Use `--lib` for a library. Add `--features`, `--no-default-features`, or `--all-features` for other builds, and keep one expectation file for each. Contracts in dependencies aren't listed, so check each package that declares some.

## Read a finding

Let the helper read the clock itself.

```diff
--- a/src/main.rs
+++ b/src/main.rs
@@ -17,3 +17,3 @@
 fn brightness(started: Instant, now: Instant) -> u8 {
-    let elapsed = now.duration_since(started).as_millis();
+    let elapsed = now.max(Instant::now()).duration_since(started).as_millis();
     u8::MAX.saturating_sub(u8::try_from(elapsed / 4).unwrap_or(u8::MAX))
```

Stable Rust still builds and runs the program. The check exits with 1.

```text
bloodlust: package `demo`, bin `demo`, release profile, features []
FAIL crate::fade
  BL101: can use the undeclared service `clock`, in 1 place
    crate::fade
      calls demo::brightness at src/main.rs:11:17
      calls std::time::Instant::now at src/main.rs:18:27
      reaches std::time::Instant::now in generated code [clock::instant-now]
    help: move the call to the caller and pass its result in, or declare `clock` and update the expectation file
assumes: panic-machinery, meter-instrumentation
result: fail, 1 of 1 contracts do not hold
```

Read from top to bottom: the contract, one line for each call, and the operation last. The last line that points into your own code is the place to change. Then see [Repair a failure](contracts.md#repair-a-failure-without-weakening-the-contract).

`BL101` is an undeclared service, and `BL102` a possible allocation under a limit of zero. Both mean that a path exists in the code. They don't mean that a run takes it.

## Unknown and unsupported

A call through `dyn` can't be followed.

```diff
--- a/src/main.rs
+++ b/src/main.rs
@@ -10,3 +10,4 @@
 fn fade(started: Instant, now: Instant, pixels: &mut [u8]) {
-    let level = brightness(started, now);
+    let curve: &dyn Fn(Instant, Instant) -> u8 = &brightness;
+    let level = curve(started, now);
     for pixel in pixels {
```

```text
bloodlust: package `demo`, bin `demo`, release profile, features []
FAIL crate::fade
  BL201: services and allocation unknown because of `dynamic-dispatch`, in 1 place
    crate::fade
      reaches dynamic call of <dyn core::ops::function::Fn(std::time::Instant, std::time::Instant) -> u8 as core::ops::function::Fn<(std::time::Instant, std::time::Instant)>>::call - virtual#5 at src/main.rs:12:17
    help: replace the operation with a direct call that can be followed, or move it out of the contract
assumes: panic-machinery, meter-instrumentation
result: fail, 1 of 1 contracts do not hold
```

`BL201` (unknown) and `BL202` (unsupported) prove neither a pass nor a violation. They still fail the contract, and the last line counts them with the violations, so read the codes before you call something a violation. Replace the operation, or move it into the caller. If neither works, take the contract off that function, put it on the part that can be followed, and report the gap.

## A changed contract

Someone declares the clock instead of fixing the helper. The check exits with 2 and judges nothing.

```diff
--- a/src/main.rs
+++ b/src/main.rs
@@ -8,3 +8,3 @@
 /// Dims a frame to black within one second
-#[contract(effects(), no_alloc)]
+#[contract(effects(clock), no_alloc)]
 fn fade(started: Instant, now: Instant, pixels: &mut [u8]) {
```

```text
bloodlust: package `demo`, bin `demo`, release profile, features []
BL303: crate::fade has another contract than the reviewed one
  reviewed: effects(), no_alloc
  found:    effects(clock), no_alloc
help: restore the contracts, or review the change and update the expectation file. `cargo bloodlust inventory` prints the current contracts
result: not judged, the contracts differ from the expectation file
```

`BL301` means that a reviewed contract is gone from this build, and `BL302` that a new one hasn't been reviewed.

## Exit status and setup errors

| Status | Meaning |
|---|---|
| 0 | Every reviewed contract was judged and holds |
| 1 | Every reviewed contract was judged, and at least one failed or is unknown |
| 2 | Nothing was judged: a build error, a setup error, or contracts that differ from the file |

- Read the error output for a failed build. The result file only says that Cargo failed
- When the library and the checker have different versions, the error says how to match them. Prefer to install the checker again
- For `wrapper conflict` or `flag conflict`, unset the variable for this command, as in `env -u RUSTC_WRAPPER cargo bloodlust ...`
- The build uses `--locked`, so `Cargo.lock` has to exist and be current
- Every run builds all dependencies again. Raise `--timeout` above its 1800 seconds for a large workspace

## CI

Install the checker with the two commands above on an `x86_64` Linux runner, and run one `check` for each target and feature set with contracts. Fail the job on every status except 0. Never run `inventory` in CI to create the file that `check` reads.

After the first setup, add one forbidden call on purpose, see the check fail, and remove it.

The [command reference](https://github.com/praveenperera/bloodlust/blob/v0.1.1/docs/cli.md) has every option, and [Rules and limits](https://github.com/praveenperera/bloodlust/blob/v0.1.1/docs/rules-and-limits.md) lists the operations that the checker knows.
