# Checking

`cargo bloodlust` is optional. The library works without it on stable Rust, but nothing else checks `effects(...)`.

## Install the matching checker

It runs on `x86_64-unknown-linux-gnu` with stable Rust 1.101.0 through its private compiler interfaces. Select that release for your project. Keep the unstable feature setting local to the driver build. Ask before you install a toolchain on someone's machine.

The checker must have the version of `bloodlust` in `Cargo.lock`, so put that version after `--version` below. `cargo bloodlust --version` prints the installed version and the compiler that it needs.

```sh
rustup toolchain install 1.101.0 --profile minimal --component rustc-dev,llvm-tools
RUSTC_BOOTSTRAP=bloodlust_driver cargo +1.101.0 install bloodlust-checker --version 0.6.0 --all-features --locked
```

The [release archive](https://github.com/praveenperera/bloodlust/blob/v0.6.0/docs/cli.md#install-the-release-archive) needs neither the extra components nor the build. It works with a minimal Rust 1.101.0. Verify its attestation and checksum as shown there before you extract it.

On another platform, run the checker in Linux CI. Until then, call every `effects(...)` declared and unchecked.

Keep the package's `LD_LIBRARY_PATH`. The driver finds the compiler libraries itself. A build script can set `CARGO_PKG_VERSION` unless the package is named `bloodlust`. If a check names a conflicting setting, look for `cargo:rustc-env` in the build script or `[env]` in Cargo configuration and remove the override. Leave `BLOODLUST_DRIVER_LIB` and package identity settings out of both.

Automatic checks compare the selected crate's environment and the variables rustc records across dependencies. Put shared values in the workspace root configuration or export them before starting Cargo. Use `cargo bloodlust check` if the selected crate or a dependency reads a value that its build script changes on each build, such as a time stamp. If Cargo kept an old build script record, repeat the same check once. If automatic mode cannot verify the parent Cargo process through `/proc`, use `cargo bloodlust check`. `cargo fix` skips automatic checks, and the next `cargo check` can then pass without a check. Use `cargo fix --config 'build.rustc-workspace-wrapper=""'` instead, or run `cargo bloodlust check` afterwards.

## Find work before writing contracts

Since 0.5.0, run `cargo bloodlust facts -p PACKAGE --lib --json facts.json` from the workspace, or replace `--lib` with `--bin NAME`. Read the services, allocation requests and logical copies for each function. Add `--function crate::module` or `--function crate::module::name` to see the operations, closures and instances. Repeat it for more paths. Follow the named callees to the operations. The JSON always covers the whole target. Check the gaps, unknowns and work left to generic callers before drawing conclusions. A successful command means that it produced a report. Use `check` for a verdict.

Before proposing a contract, add `--suggest` and narrow the output with `--function`. A suggestion describes the current build. The owner decides what to promise. Review omitted clauses and caller work. Never paste a defect or assume an unknown is safe. A positive allocation budget needs a run-time guard, a counting allocator and thread setup. The suggestion installs none of them. After editing, review the inventory and run `check`.

Use `--against facts.json` to see changes and all affected functions. Check new assumptions. Use a separate output file. A different build needs a new judgment.

To keep known facts in CI, add `--require keep.json`. For example, use `{"schema":1,"keep":[{"function":"crate::draw","facts":["services","allocation","waiting","variation","allocation-bound","copies"]}]}`. Choose only the facts the owner needs. Status 1 means a selected fact was lost. Check the cause and possible renames before changing either file. Status 2 means the comparison failed.

## Inventory, review, check

This is the whole `src/main.rs` of a package called `demo`.

```rust
use std::time::{Duration, Instant};

use bloodlust::contract;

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
    let started = Instant::now();
    let mut pixels = [9, 255];
    fade(started, started + Duration::from_millis(500), &mut pixels);
    assert_eq!(pixels, [9, 130]);
}
```

List its contracts once.

```sh
cargo bloodlust inventory --manifest-path Cargo.toml -p demo --bin demo --release --out expect.json
```

```json
{
  "schema": 2,
  "package": "demo",
  "target": {"kind": "bin", "name": "demo"},
  "features": [],
  "roots": [
    {"path": "crate::fade", "effects": [], "allocation": {"kind": "none-static-only"}, "clauses": []}
  ]
}
```

The path of a contract includes its modules, as in `crate::video::fade`.

The file says what the source declares, including contracts that fail. Read each line, ask whether the function should be allowed exactly that, and commit the file. After a change to a contract, run `cargo bloodlust review` with the selection options and `--expect expect.json`. It shows each difference and leaves the file alone. Add `--accept` only after someone has read that difference, because it approves whatever the code says now. Never use it to make a check pass. `inventory --out` never replaces a file. `no_alloc` has the kind `none-static-only`, and `no_alloc(runtime)` has `none`. A limit on requests has `limited-static-only`, or `limited` with `runtime`. `check` compares the values and ignores the layout, so don't compare the file with the output of `inventory` as text.

The result goes to standard error, after Cargo's progress, and to the JSON file if you give `--json`. Since 0.3.1 the checker also prints the six count lines shown below. Earlier versions omit them.

The text shows up to eight places per finding and counts the rest. Use `--json result.json` to get every place, with your package and workspace first.

```sh
cargo bloodlust check --manifest-path Cargo.toml -p demo --bin demo --release --expect expect.json --json target/bloodlust.json
```

```text
bloodlust: package `demo`, bin `demo`, release profile, features []
pass crate::fade
  allocation requests on return: at most 0
  logical copies on return: at most 0
  relocations on return: at most 0
  allocation requests including unwind and unfinished calls: at most 0
  logical copies on all paths (independent of machine traffic): at most 0
  relocations on all paths: at most 0
assumes: panic-machinery
scope: contracts only. Run `cargo build` to check code generation and linking.
result: pass, 1 contract holds
```

In this build, no path from `fade` reaches a service or a heap request under the listed assumptions. This says nothing about other builds, correct output or freedom from panics.

Since 0.3.1 the first three counts cover normal returns. The next three include unwinding and unfinished calls. A logical copy duplicates a buffer and leaves the source usable. A relocation moves its contents. Neither count measures machine instructions. Since 0.6.0, `budget(allocations = n)` needs a bound within the limit on every path. With `runtime`, a higher or missing bound passes and the running program checks the limit. Only the running program checks byte limits.

Run `cargo build` as well. The command runs `cargo check`, so a pass doesn't mean that the program links. It also misses errors that only appear during code generation, such as a failed constant assertion in a generic function that no contract reaches.

Use `--lib` for a library. Add `--features`, `--no-default-features`, or `--all-features` for other builds, and keep one expectation file for each. Contracts in dependencies aren't listed, so check each package that declares some.

Use `--workspace` in place of `-p demo --bin demo` for all default libraries and binaries. Keep every entry in the shared expectation file, including targets with no contracts. The result counts them separately and lists binaries that need disabled features. A pass requires at least one judged contract.

For one reviewed target, run `cargo bloodlust enable --expect expect.json` at the workspace root. During `cargo check`, a finding or an unknown is a compiler error. This runs an extra analysis build. Run `cargo bloodlust disable` to remove it. Keep the explicit check in CI.

## Read a finding

Let the helper read the clock itself.

```diff
--- a/src/main.rs
+++ b/src/main.rs
@@ -14,3 +14,3 @@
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
    calls std::time::Instant::now at src/main.rs:15:27
    help: move the call to the caller and pass its result in, or declare `clock` and update the expectation file
  allocation requests on return: at most 0
  logical copies on return: at most 0
  relocations on return: at most 0
  allocation requests including unwind and unfinished calls: at most 0
  logical copies on all paths (independent of machine traffic): at most 0
  relocations on all paths: at most 0
assumes: panic-machinery
scope: contracts only. Run `cargo build` to check code generation and linking.
result: fail, 1 of 1 contract violated, 0 could not be decided
```

The finding names the call to change in your code. The JSON file also gives the path to that call. Then see [Repair a failure](contracts.md#repair-a-failure-without-weakening-the-contract).

`BL101` is an undeclared service, and `BL102` a possible allocation under a limit of zero. Both mean that a path exists in the code. They don't mean that a run takes it.

`BL107` means that a `no_block` contract reaches an operation that may wait. The path can go through a destructor or a dependency. `waiting unknown` means that nobody reviewed the operation for waits, which is no pass.

`BL108` means that a `deterministic` contract reaches a listed source of variation, such as an address, hash order, an atomic or float arithmetic. `variation unknown` means that nobody reviewed the operation, which is no pass.

An allocation failure can reach the caller as an I/O error, even for `read_to_end` on a byte slice. A raw field pointer in your code can reach another field. The checker can report this as `BL202` even when you only read the first field. If text conversion or formatting gives `BL201` with `opaque-dependency`, check which library function has no visible body.

Since 0.4.0, `BL103` means that a normal path of the crate can lose a value with a `linear::Duty`. The line `whole crate, must finish` is separate from the contracts and covers every function, also unused ones. The finding names the drop, where the value came from, and the way through a library or helper. The check knows types and not values, so an empty `Option` or `Vec` that is dropped counts too. [Change the code](design.md#resources-that-travel) so that the last owner ends the value. Never use `mem::forget` or fulfil the duty early to silence it. `NOT JUDGED` means that nothing in the crate can hold such a value.

The check follows generic constants with the types known at the call, even when the caller ignores the result. In a dependency, it follows generic constants and constants whose type names a value that must be finished. In each initializer it follows, every conversion to a function pointer counts, even in a branch that the compiler does not select. Only standard library constants can narrow the choice to the stored functions. It misses an initializer used only in a pattern. An initializer can borrow a value briefly. If a pointer keeps the value alive after initialization, return the owned value instead.

Use a move to transfer ownership. A raw read, `ptr::replace`, `transmute_copy` or `copy_nonoverlapping` of the value gives `BL202`. An unreviewed unsafe standard library call or intrinsic gives `BL202` if a type argument can store the value. For `transmute`, the check covers the owner itself, but can miss a change to storage such as `MaybeUninit<Upload>`. Use `swap_with_slice` instead of `ptr::swap_nonoverlapping`. Raw access can also copy or overwrite an owner inside `MaybeUninit` or `ManuallyDrop`. A raw write to any field of a union can overwrite the owner. A separate pointer to one field can hide the other fields. The checker uses the type at the access and trusts references made from cast pointers.

The manifest can ask for the same check of threads and buffered writers, with `must-finish = ["std::thread::JoinHandle", "std::io::BufWriter"]` under `[package.metadata.bloodlust]`. Only these two names are valid. Use `as_pthread_t` to borrow a thread ID and keep the handle for `join`. The check refuses `into_pthread_t`.

Since 0.3.1, `BL104` means the checker could not fit all logical copies inside the declared limit. Look for buffer clones in helpers and derived implementations. Since 0.4.0, `BL104`, `BL105` and `BL106` list the places in your code, including calls into dependencies. The number of places is not the number of copies, because a loop or a helper can run one place several times. `BL105` shows loops and recursive calls that can skip a successful charge. Check every path back to the loop and handle exhaustion. Read `bounds.steps.coverage.cycles` for the paths. `BL106` means the code creates a new step budget. Pass in the caller's budget or a loan from it.

A bound for one call cannot show whether you can reuse a buffer across calls. Use a heap profile to find repeated allocations. Put a contract on the inner loop.

Since 0.4.0, `findings` in the JSON result has every reason for a failure. Before 0.4.0, `BL104` to `BL106` are in `bound_findings`. Since 0.6.0, `BL111` means that the checker's upper bound on heap requests is above the limit of `budget(allocations = n)`, or that a loop or recursion can repeat one. The bound can count requests that never happen together, so real calls may stay within the limit. It lists the places in your code. Remove a request, or reserve once before the loop. `BL201` for the same limit means that the checker can't follow a call. `checks` has one outcome for each request of the contract. `not-run` marks a guard from `runtime`, which only the running program checks. With `no_alloc(runtime)` or a limit of zero, a second outcome has the evidence `source`, and that one can fail. Read `verdict` to decide whether a contract passed.

A `requires` or `ensures` check always has evidence `run-time` and outcome `not-run`. Review changes to the expression like other contract changes. With `effects: null` the verdict is `run-time-only`. A target with only those contracts exits 2, unless the crate-wide check found a value that must be finished. A mixed target judges only the contracts with source checks.

## Unknown and unsupported

The checker follows a call through `dyn` when it can trace the reference to one concrete type in the same function, or to a direct argument from its caller. It can't trace a reference that comes from a list, a field, another function, or two places.

```diff
--- a/src/main.rs
+++ b/src/main.rs
@@ -7,3 +7,5 @@
 fn fade(started: Instant, now: Instant, pixels: &mut [u8]) {
-    let level = brightness(started, now);
+    let curve: &dyn Fn(Instant, Instant) -> u8 =
+        if pixels.is_empty() { &|_, _| 0 } else { &brightness };
+    let level = curve(started, now);
     for pixel in pixels {
```

```text
bloodlust: package `demo`, bin `demo`, release profile, features []
UNKNOWN crate::fade
  BL201: services and allocation unknown because of `dynamic-dispatch`, in 1 place
    dynamic call of <dyn core::ops::function::Fn(std::time::Instant, std::time::Instant) -> u8 as core::ops::function::Fn<(std::time::Instant, std::time::Instant)>>::call - virtual#5 at src/main.rs:10:17
    help: replace the operation with a direct call that can be followed, or move it out of the contract
  allocation requests on return: unknown (dynamic-dispatch)
    demo::fade at src/main.rs:10:17
  logical copies on return: unknown (dynamic-dispatch)
    demo::fade at src/main.rs:10:17
  relocations on return: unknown (dynamic-dispatch)
    demo::fade at src/main.rs:10:17
  allocation requests including unwind and unfinished calls: unknown (dynamic-dispatch)
    demo::fade at src/main.rs:10:17
  logical copies on all paths (independent of machine traffic): unknown (dynamic-dispatch)
    demo::fade at src/main.rs:10:17
  relocations on all paths: unknown (dynamic-dispatch)
    demo::fade at src/main.rs:10:17
assumes: panic-machinery
scope: contracts only. Run `cargo build` to check code generation and linking.
result: fail, 0 of 1 contract violated, 1 could not be decided
```

`BL201` (unknown) and `BL202` (unsupported) prove neither a pass nor a violation. They still fail the check. The last line counts undecided contracts separately from violations. Replace the operation, or move it into the caller. If neither works, take the contract off that function, put it on the part that can be followed, and report the gap.

## A changed contract

Someone declares the clock instead of fixing the helper. The check exits with 2 and judges nothing.

```diff
--- a/src/main.rs
+++ b/src/main.rs
@@ -5,3 +5,3 @@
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
help: restore the contracts, or review the change and update the expectation file. `cargo bloodlust review` shows the difference and updates the file
result: not judged, the contracts differ from the expectation file
```

`BL301` means that a reviewed contract is gone from this build, and `BL302` that a new one hasn't been reviewed. `BL304` means that the build follows other types than `must_finish` in the file lists, for example because the last duty was removed. One `bloodlust::linear::Duty` entry covers all versions. A re-export of the same definition does not add a second finding. Check the `subject` of each finding. For an unreviewed version, check which dependency brings it in.

## Stack limits

Since 0.4.0, a contract can limit the stack of one call. `check` lists `budget(stack = n)` as `not-run` and says `pass (source only)`.

```rust
use bloodlust::contract;

/// Mixes the words of one packet
#[contract(effects(), budget(stack = 256))]
fn checksum(words: &[u32]) -> u32 {
    words
        .iter()
        .fold(0_u32, |sum, word| sum.rotate_left(5) ^ word)
}

fn main() {
    assert_eq!(checksum(&[1, 2]), 34);
}
```

Build the program that you ship with `cargo bloodlust build`. It takes one package, one binary and the same expectation file as `check`.

```sh
cargo bloodlust inventory --manifest-path Cargo.toml -p demo --bin demo --release --out stack.json
cargo bloodlust build --manifest-path Cargo.toml -p demo --bin demo --release --expect stack.json --json target/stack.json
```

It judges the stack limits and `no_panic` of the binary and of the workspace libraries in it, and reports values that must be finished like `check` does. It judges nothing else, so keep running `check`. The expectation file has to list every workspace library with contracts or such values that Cargo builds for the binary, even one the program never uses. It prints the path of the program below `target/bloodlust/` and its SHA-256. The result covers only that file, not the output of `cargo build`. `cargo bloodlust verify --artifact <program> --report target/stack.json` repeats the judgment later.

`BL109` means that the bound is larger than the limit, not that a run was seen to need so much. The bytes in front of each function show where it comes from. `BL201` means that there is no bound, and `help` says what to change where that is known. Both exit with 1. Don't raise a limit to hide an unknown, because it stays unknown.

## No panic

Since 0.4.0, `no_panic` excludes every path to a panic in one executable. `check` lists it as `not-run`. Judge it with the same `cargo bloodlust build` as a [stack limit](#stack-limits).

Use `no_panic(if_valid)` with `requires(...)` in the same contract when the caller must supply valid arguments. Report a `conditional` result with the caller's obligation and the example input. Check each call against that obligation. Status 0 includes this result. The input guard stays active. A panic in `ensures`, the body or a callee still counts. The answer is unknown without a valid example, for methods with `self`, for more than eight parameters or unsupported parameter types, when the program defines a non-sysroot Rust function with a fixed symbol name (`no_mangle` or `export_name`), or when the function might call itself or run an unreviewed operation. In the last two cases it is a finding if the machine code has another path to a panic.

```rust
use bloodlust::contract;

/// Reads the length in front of a message, and nothing when it is too short
#[contract(effects(), no_alloc, no_panic)]
fn message(bytes: &[u8]) -> Option<&[u8]> {
    let (size, rest) = bytes.split_first_chunk::<2>()?;
    rest.get(..usize::from(u16::from_be_bytes(*size)))
}

fn main() {
    assert_eq!(message(&[0, 2, 7, 8, 9]), Some(&[7, 8][..]));
    assert_eq!(message(&[0, 2, 7]), None);
}
```

`BL110` lists up to 16 places that can panic with the known source lines and the calls to them. Change the code there, for example to `get`, a checked operation or a condition that the compiler understands. `BL201` means that some code could not be followed, such as a lock or a call from `write!` through an unresolved trait object or function pointer. `format!` gives `BL110` because it can panic on a formatting error. Don't call either result a false alarm without a reason from the source. Only a `--release` build is worth judging, because other builds keep checks that never fail. Next to `no_alloc(runtime)`, the finding is the run-time guard, so leave out `runtime`.

A pass covers only panics. It says nothing about aborts, endless loops, signals or the stack.

## Exit status and setup errors

| Status | Meaning |
|---|---|
| 0 | Every reviewed contract was judged and holds |
| 1 | Every reviewed contract was judged, and at least one failed or is unknown |
| 2 | A build or setup error, an inventory mismatch or no judged contracts |

- Read the error output for a failed build. The result file includes up to five compiler errors
- When the library and the checker have different versions, the error says how to match them. Prefer to install the checker again
- For `wrapper conflict` or `flag conflict`, unset the variable for this command, as in `env -u RUSTC_WRAPPER cargo bloodlust ...`
- The build uses `--locked`, so `Cargo.lock` has to exist and be current
- Raise `--timeout` above its 1800 seconds when the first check of a large workspace needs longer

## Repeated checks

The first check compiles all dependencies. Later ones reuse them and only analyze the selected target, which happens on every run. Each working directory, package, target, profile, and feature set has its own build, so run the command from the same directory every time.

| In your project | Compiled again, besides the selected target |
|---|---|
| A path, Git, or vendored dependency changed | That dependency and its users |
| It has its own procedural macros | On every run: their direct and indirect users |
| A build script comes from anywhere but a crates.io download | On every run: editable dependencies and `bloodlust`. The command names the package |
| The compiler, checker, build settings, or workspace metadata changed | Everything |

With all dependencies vendored, a build script can cause a full rebuild.

- The builds are in `bloodlust` under `$XDG_CACHE_HOME` or `~/.cache`. `BLOODLUST_CACHE_DIR` selects another directory, which has to be outside the project
- They have no size limit. Delete that directory when no check is running to get the space back
- They hold executable code. Never share them with a build that you don't trust
- When the default directory can't be used, the command prints a warning, compiles everything, and still judges the contracts
- Don't edit source files while a check runs

## CI

Install the checker as above on an `x86_64` Linux runner, and run one `check` for each target and feature set with contracts, next to your normal `cargo build` and tests. Fail the job on every status except 0. Never run `inventory` or `review --accept` in CI to create the file that `check` reads.

After the first setup, add one forbidden call on purpose, see the check fail, and remove it.

The [command reference](https://github.com/praveenperera/bloodlust/blob/v0.6.0/docs/cli.md) has every option, and [Rules and limits](https://github.com/praveenperera/bloodlust/blob/v0.6.0/docs/rules-and-limits.md) lists the operations that the checker knows.
