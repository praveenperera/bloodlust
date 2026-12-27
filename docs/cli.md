# `cargo bloodlust` reference

`cargo bloodlust` checks one Cargo target with a reviewed stable compiler, follows everything its contracts can reach, and compares the result with a reviewed file.

A pass covers what the compiler can follow statically. A positive allocation budget is only measured when the code runs, and the command says so next to each such contract.

A check stops after Rust type checking and contract analysis. The checker also evaluates the required constants in concrete function bodies that it follows. Cargo builds procedural macros and build scripts, but skips machine code and linking for the selected program. Run `cargo build` as well to catch linker errors and errors that only appear during code generation, such as a failing constant assertion when a generic function outside the analysis is instantiated.

## Requirements

The library and macros require Rust 1.100 or later. The checker uses the private compiler interfaces of **Rust 1.101.0 on x86-64 Linux**. A prebuilt driver matched to your stable release needs only `rustc`, `cargo`, and `rust-std`. It loads the compiler and LLVM libraries that rustc already uses. Without `rust-src`, positions inside the standard library use `/rustc/<commit>/library/…` instead of paths to local source files.

Keep the checker and the library on the same version. For a [binary distribution](driver-releases.md), verify the archive against the trusted release checksum, unpack it into an empty directory and add its `bin` directory to `PATH`. Keep the command and the drivers together. The release, host and full commit from the project compiler select the driver. The command checks the driver against a checksum built into the command.

To build the pair from this repository, install the compiler's development files and LLVM linker support first.

```sh
rustup toolchain install 1.101.0 --profile minimal --component rustc-dev,llvm-tools
RUSTC_BOOTSTRAP=bloodlust_driver cargo +1.101.0 install --path checker --all-features --locked
```

The build command opens private interfaces only for the driver crate. Do not export `RUSTC_BOOTSTRAP` or set it in the project. Neither the library nor a project under analysis needs it.

## Automatic checks

For one reviewed library or binary, run these commands from the directory with the project or workspace manifest and an up-to-date lockfile.

```sh
cargo bloodlust enable --expect expect.json
cargo check
cargo bloodlust disable
```

`enable` uses `expect.json` by default. Create and review the file with [inventory](#inventory) first. The package and target inside the file select the unit. Use the same features for `cargo check`. In a workspace, select that package with `-p` if it is outside the default members. Commands that do not compile that target do not check it. Use explicit `cargo bloodlust check` in CI to require a specific target even if it is removed or renamed.

Cargo can enable extra dependency features when it builds several workspace members together. The automatic check compares the dependency features of both builds, including transitive dependencies. If they differ or Cargo does not provide the records, the check stops. Select the package alone or run `cargo bloodlust check` for the exact package and features you want to review.

Even in one package, `cargo check --all-targets` can add features through dev-dependencies. Try `cargo check` without that option. In rust-analyzer, set [`rust-analyzer.check.allTargets`](https://rust-analyzer.github.io/book/configuration.html#check.allTargets) to `false` for checks on save. Its default is `null`, which inherits `rust-analyzer.cargo.allTargets`. That setting defaults to `true`.

The automatic check also compares compiler arguments, environment variables that rustc records for the selected crate, and Cargo's settings for dependencies, build scripts and procedural macros. Put shared settings in the workspace root configuration or environment. A member's own configuration or a command-line `--config` can affect only the outer build. If the inputs differ, the check stops and names the first difference. Build scripts can use any file name. Compiler probes in build scripts go to rustc unchanged. Use the explicit check for a crate that reads `env!("OUT_DIR")`. The two builds have different output directories.

The command adds `build.rustc-workspace-wrapper` to the local `.cargo/config.toml` (or legacy `.cargo/config`), creates a local link to the installed command and saves the selection in `.cargo/bloodlust.json`. These files refer to this checkout and installation. Keep the changes local. `disable` removes the setting, selection and link, preserving other settings. If you restored or deleted the configuration, run `disable` to remove the remaining files. It leaves a replacement wrapper unchanged. Disable before moving a project or installation. Cargo reads project configuration from the current directory and its parents. Start Cargo and your editor there. An environment or command-line override that bypasses the wrapper also bypasses these checks.

The mode starts off. It cannot share a compiler wrapper with sccache. Remove that setting before enabling or use the explicit check. Linked builds and tests go to the ordinary compiler without contract checks. Cargo includes the wrapper path in workspace artifact names, so toggling it can rebuild workspace crates once. When `cargo check` requests the selected target's test harness, Bloodlust checks that compilation too. Use the compiler host and standard Cargo profiles.

A violation or an unknown is an **error**. Rustc reports a separate error at each of the first eight places to change, with the exact total and the number omitted. For a generated call it uses the last known local caller when available. Generated code may have no source position. A change to the inventory, a missing driver or an unsupported compiler also fails the check. The editor can read the same diagnostics with `cargo check --message-format=json`. A passing check gives no runtime measurement of positive budgets.

If the analysis alone detects a compiler error, such as a failed constant assertion in a generic function, the editor receives the compiler's code, message and source position.

### Cost

Each selected check runs one extra metadata check in the [dependency cache](#dependency-cache). The first run builds dependencies there. Later runs check their inputs and always analyze the selected crate. Cargo then checks the crates that depend on it again, even when no source changed. An ordinary Cargo build may already have cached dependencies without their MIR. Reusing those artifacts cannot give the same evidence.

On one library with one arithmetic contract, Rust 1.101.0, two Cargo jobs and a release checker on a shared Ryzen 9 9950X, the first enabled check took 6.70 seconds with a warm ordinary Cargo build and an empty analysis cache. Six alternating pairs per case gave these warm wall times.

| Input | Plain median | Enabled median | Enabled range |
|---|---:|---:|---:|
| Unchanged | 0.01 s | 0.41 s | 0.35–0.49 s |
| One literal edited | 0.04 s | 0.46 s | 0.36–0.61 s |

In a second run, two small workspace libraries each called the checked library. The first enabled check took 3.47 seconds. Cargo checked all three libraries on each enabled run. In six alternating pairs, the unchanged median rose from 10 ms to 360 ms. After editing one literal in the base library, the median rose from 45 ms to 345 ms.

Both measurements include Cargo startup. The timer resolution was 10 ms. The host load varied between runs. The number and size of dependent crates, build scripts and the size of the reachable graph can change both costs.

## `check`

Compares the contracts of one target with an expectation file and judges them.

```sh
cargo bloodlust check --manifest-path fixtures/Cargo.toml -p frame-demo \
  --bin frame-demo --release --expect fixtures/frame-demo/expect.json \
  --json target/frame-demo-report.json
```

`cargo-bloodlust check` without the extra `bloodlust` works the same way.

| Option | Meaning |
|---|---|
| `--manifest-path <path>` | `Cargo.toml` of the package or workspace. Required |
| `-p`, `--package <name>` | Workspace member to check. Required |
| `--lib` or `--bin <name>` | Target to check. Exactly one is required |
| `--release` | Use the release profile instead of the dev profile |
| `--features <list>` | Features separated by commas or single spaces |
| `--no-default-features` | Leave out the default features |
| `--all-features` | Enable every feature. Cannot be combined with the two options above |
| `--expect <path>` | Reviewed expectation file. Required, never written |
| `--json <path>` | Result file, replaced in one step. Missing directories are created. Required |
| `--timeout <seconds>` | Limit for the whole run, 1800 by default |

`--option=value` is accepted for the long options. Unknown, repeated, empty and conflicting arguments are errors.

Check one package, target, profile and feature set per run. Run the command again with another expectation file for another feature set.
The explicit command always requests the dev profile unless you pass `--release`. This takes precedence over `build.profile` and `CARGO_BUILD_PROFILE`.

## `inventory`

Prints an expectation file for the contracts in the source.

```sh
cargo bloodlust inventory --manifest-path fixtures/Cargo.toml -p frame-demo \
  --bin frame-demo --release --out expect-new.json
```

It takes the same selection options and `--timeout`. `--out <path>` creates a file and fails when the file already exists. Without it, the text goes to standard output.

The list shows what the source declares, not what was approved, and a contract that fails `check` is still listed. Review the list before you commit it.

## Exit status

| Status | Meaning |
|---|---|
| 0 | Every expected contract was judged and passed. Also a successful `inventory` or `--help` |
| 1 | Every expected contract was judged and at least one failed |
| 2 | Nothing was judged, or the contracts differ from the expectation file |

A compiler error is always status 2. In CI, treat 1 and 2 as failures, and test for the exact status when you expect a finding.

## Expectation file

```json
{
  "schema": 1,
  "package": "frame-demo",
  "target": {"kind": "bin", "name": "frame-demo"},
  "features": [],
  "roots": [
    {"path": "crate::draw", "effects": [], "allocation": {"kind": "none"}},
    {"path": "crate::host_time", "effects": ["clock"], "allocation": {"kind": "unlimited"}},
    {"path": "crate::copy_frame", "effects": [], "allocation": {"kind": "limited", "allocations": 4, "bytes": 4096}}
  ]
}
```

- `target.kind` is `lib` or `bin`, and `target.name` is the Cargo target name
- `features` lists exactly the features that are enabled in the package, including `default`
- `roots` lists every function with a contract, at least one
- `effects` holds any of `fs`, `net`, `stdio`, `clock`, `env` and `process`

`no_alloc(static)` has `"allocation": {"kind": "none-static-only"}`. Only the checker enforces it. The result shows `"check_mode": "static-zero-only"` and the summary says there is no run-time guard. Plain `no_alloc` has kind `none` and mode `static-zero-and-runtime`. Switching between them gives `BL303` until you review the change and update the expectation file.

Unknown fields, repeated roots, repeated features and repeated services are errors.

## Result file

`--json` is also written when the check fails to run, as long as the option itself could be read. The file has one of three forms.

| `result` | Other fields | Status |
|---|---|---|
| `complete` | `schema`, `report` | 0 or 1, by `report.verdict` |
| `inventory-mismatch` | `schema`, `mismatches`, `report` | 2 |
| `tool-failure` | `schema`, `message` | 2 |

```json
{
  "result": "inventory-mismatch",
  "schema": 2,
  "mismatches": [{"code": "BL301", "path": "crate::draw"}],
  "report": {}
}
```

`report` is shortened here. Its fields are described in [Driver report](architecture.md#driver-report-schema-2). `BL303` also has `expected` and `found`, the two policies.

Judge a run by its exit status and `result`. The verdict inside an `inventory-mismatch` says nothing about the reviewed contracts. `message` is text for people and can change.

A result from an earlier run is removed before a new check starts, so an interrupted run leaves no old result behind.

## Codes

| Code | Meaning | Status |
|---|---|---|
| `BL101` | The function can use a service that it does not declare | 1 |
| `BL102` | The function declares a limit of zero and can allocate | 1 |
| `BL201` | A call or fact could not be resolved | 1 |
| `BL202` | The code uses a form that the checker does not support | 1 |
| `BL301` | An expected contract was not found | 2 |
| `BL302` | A contract is not in the expectation file | 2 |
| `BL303` | A contract differs from the reviewed one | 2 |

`BL201` and `BL202` mean unknown, not proven wrong.

## Reading a call path

In this example, `Instant::now().elapsed()` reads the clock twice. Both calls start at the same position.

```text
FAIL crate::draw
  BL101: can use the undeclared service `clock`, in 2 places
    calls std::time::Instant::now at frame-demo/src/main.rs:20:17
    calls std::time::Instant::elapsed at frame-demo/src/main.rs:20:17
    help: move the call to the caller and pass its result in, or declare `clock` and update the expectation file
```

The last line of the full result counts contracts, even if one contract has several findings.

```text
result: fail, 1 of 3 contracts violated, 0 could not be decided
```

Each place is a call in the checked crate or an operation in one of its functions. For example, if a library calls your closure and that closure reads the clock, the checker points to the clock read. Two calls on different lines count twice. A helper reached by two paths still needs only one edit.

Different calls can share one position. A `for` loop can call both `into_iter` and `next`. At a closing brace, drops of different types count separately. Two drops of the same type there count once. When the same drop occurs on both a normal path and an equally short cleanup path, the checker shows the normal one.

When a helper crate does the work, the next line names the operation. If the place or the operation has no source position, `last known call` gives the nearest call with a position on the way to it. Here `scene` calls `palette`, which reads the clock.

```text
    calls scene::paint at frame-renderer/src/main.rs:35:5
      reaches std::time::Instant::now (last known call at palette/src/lib.rs:26:23)
```

An unknown names the operation the checker could not follow, even inside the standard library. For example, if `palette` calls a function pointer instead, the checker can point to the call itself.

```text
UNKNOWN crate::draw
  BL201: services and allocation unknown because of `function-pointer`, in 1 place
    calls scene::paint at frame-renderer/src/main.rs:35:5
      cannot follow call through fn(u8) -> u8 at palette/src/lib.rs:7:5
```

There is no extra line when the call already names the operation or for a storage exhaustion note. For a known service or allocation the checker also skips the extra line if the entire path from the call stays in the standard library. If `Vec::extend_from_slice` calls a dependency's `Clone` implementation that reads the clock, the line shows that implementation and the clock read.

The command shows up to eight places per finding or note. The [JSON report](architecture.md#driver-report-schema-2) stores up to 16. Both give the exact total and say how many places they omit. For each stored place, follow `steps` from the contract to `operation`. The zero-based index `place` selects the step to change, or the operation itself when the index equals the length of `steps`. The report includes concrete types, rule names, destructors and calls during unwinding.

`UNKNOWN` means all findings for that contract are unresolved or unsupported. `FAIL` means there is a violation, even if another call is unknown. Both give exit status 1. The final count for each contract goes in one group only.

A `note` below a contract is no problem and does not change the status. `aborts when an allocator has no storage left` is described in [When storage runs out](rules-and-limits.md#when-storage-runs-out).

## What a run does

1. Refuses conflicting environment variables, then verifies the compiler and starts the driver once.
2. Runs `cargo metadata --locked` for the host to find the package and target. If the target depends directly on `bloodlust`, its version must match the checker.
3. Runs `cargo check --locked` for the host with private target and build directories.
4. Accepts the driver report only when the build succeeded, Cargo compiled the target in this run, and the run ID, package, target, features, profile, host, compiler and rule version all match.
5. Compares the contracts with the expectation file, writes the result and removes the temporary reports.

The request and reports for one run stay under `TMPDIR`. If interrupted, the command can leave a `bloodlust-*` directory there. It never reads that directory in another run.

## Dependency cache

The first run checks dependencies and builds host tools. Later runs can reuse them, including when you edit the selected target. The command analyzes that target on every run. A second check of the same selection waits for the first. Both have their own report and timeout.

The default directory is `$XDG_CACHE_HOME/bloodlust`, or `$HOME/.cache/bloodlust` when `XDG_CACHE_HOME` is unset. Set `BLOODLUST_CACHE_DIR` to choose a dedicated directory. Keep it outside your project and private to your account. It holds executable code. Only use it with projects you trust.

Each selection keeps one build. Changing the working directory, package, target, features or profile can add another. For example, the renderer fixture uses about 37 MiB in the dev profile. There is no automatic size limit. To remove all stored builds when no check is running, use this command.

```sh
rm -rf -- "${BLOODLUST_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/bloodlust}"
```

Before reuse, the checker verifies the compiler, Cargo, both checker binaries, build settings, workspace metadata and the contents of the build directory. It keeps input records for earlier profile settings too. When an editable source or manifest changes, Cargo rebuilds that dependency and the crates that use it. The checker also discards the reviewed runtime and its record so the driver can verify the new build.

A normal compiler error can leave dependencies ready for the next check. An interrupted run, a checker error or a foreign file forces a fresh build. Internal symbolic links are checked along with their targets. A link outside the build directory prevents reuse. If the cache is read-only or access is denied, the checker warns once and uses a temporary build.

Changing terminal, editor or CI sessions does not by itself discard dependencies. Cargo tracks profile settings, compiler flags and variables read through `env!`, `option_env!` or `cargo::rerun-if-env-changed`.

Only crates.io releases in the active Cargo home’s `registry/src` directory are treated as immutable. Vendored copies are editable. After an editable build script runs, the next check starts fresh because the script can change files in other crates. The checker rebuilds direct and indirect users of editable procedural macros on every run. For the reviewed `bloodlust-macros` sources it tracks the manifests read during expansion instead.

Keep the cache private to trusted builds. Cargo and the checker assume that registry sources and installed tools stay intact, that registry build scripts and procedural macros declare their inputs, and that build scripts keep generated files in `OUT_DIR`. Changes to undeclared inputs can leave stale code. Do not edit source files during a build.

## Environment and Cargo configuration

| Setting | Behavior |
|---|---|
| `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` and their `CARGO_BUILD_` forms | Status 2 when set and not empty |
| `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`, `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` | Kept and compared in automatic mode. Explicit checks and inventory return status 2 when set and not empty |
| `rustc-wrapper`, `rustc-workspace-wrapper`, `target-dir` and `build-dir` in a Cargo configuration file | Replaced for this run |
| `rustflags` in a Cargo configuration file | Kept, because flags such as `--cfg` change which code is compiled |
| Profile settings, linker and registries | Kept |

Leave `BLOODLUST_PIN_HOME` unset for normal project selection. An explicit `BLOODLUST_PIN_RUSTC` selects a compiler, optionally with `BLOODLUST_PIN_CARGO`. For an isolated toolchain, `BLOODLUST_PIN_HOME` selects the first installed compiler in registry order. The [release guide](driver-releases.md) explains the order and driver verification. An alternate `--sysroot` is an error. Use the standard library installed with the compiler.

## Troubleshooting

| Message | What to do |
|---|---|
| `the pinned toolchain ... was not found` | Install it as shown in [Requirements](#requirements) and select it with rustup |
| `unsupported Rust` | Select an official supported compiler or install a release of the checker for your project compiler |
| `missing bloodlust-driver` | Install again with `--all-features`, or set `BLOODLUST_DRIVER` |
| `bloodlust-driver failed with exit status: 127` | The driver cannot load its compiler library. Build it with the pinned toolchain |
| `wrapper conflict` or `flag conflict` | Unset the variable for this command, for example `env -u RUSTC_WRAPPER cargo bloodlust ...` |
| `cannot resolve the workspace` | Read the Cargo error above it. Often `Cargo.lock` is missing or outdated, or a feature does not exist |
| `the expectation file is for another build` | Select the package, target and features that the file names, or use the file for this build |
| `the build failed` | Fix the compiler error above it. Check that the project uses a supported target and feature set |
| ``need the `budget` feature of `bloodlust` `` | Add `budget` for a run-time guard. If you want zero heap requests checked only by `cargo bloodlust check`, use `no_alloc(static)` |
| `wrote no report` | The driver did not recognize the target. Check that both binaries come from the same installation |
| `rules version ... does not match` | Build both binaries from the same revision |
| `did not finish within` | Raise `--timeout`. Cargo and its compilers were stopped |
| `BL301` for a contract that still exists | Check that no `cfg`, feature or profile excludes it from this build |

## Limits

- Only `x86_64-unknown-linux-gnu` is supported, and `--target` is refused
- `--lib` needs the crate type `lib` or `rlib`. Procedural macros cannot be checked
- Only the selected target is checked. Contracts in its dependencies are not listed
- With `BLOODLUST_PIN_CARGO` you choose Cargo yourself, and its version is not verified
