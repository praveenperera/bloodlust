# `cargo bloodlust` reference

`cargo bloodlust` builds the selected Cargo targets with a pinned compiler, follows everything its contracts can reach, and compares the result with a reviewed file.

A pass covers what the compiler can follow statically. A positive allocation budget is only measured when the code runs, and the command says so next to each such contract.

A check stops after Rust type checking and contract analysis. The checker also evaluates the required constants in concrete function bodies that it follows. Cargo builds procedural macros and build scripts, but skips machine code and linking for the selected program. Run `cargo build` as well to catch linker errors and errors that only appear during code generation, such as a failing constant assertion when a generic function outside the analysis is instantiated.

## Requirements

| Part | Where the command looks, in this order |
|---|---|
| Pinned `rustc` | `BLOODLUST_PIN_RUSTC`, then `BLOODLUST_PIN_HOME`, then `RUSTUP_HOME` or `~/.rustup`, then `PATH` |
| Pinned `cargo` | `BLOODLUST_PIN_CARGO`, otherwise the one in the sysroot of the pinned `rustc` |
| `bloodlust-driver` | `BLOODLUST_DRIVER`, then next to `cargo-bloodlust`, then `PATH` |

The exact compiler is recorded in [`toolchain-pin.json`](../checker/toolchain-pin.json) and built into the command. Before Cargo starts, `rustc -Vv` must report the same commit and host. The command never installs a toolchain and never lets rustup install one.

Install the compiler and the command with rustup and Cargo. Your default toolchain stays as it is.

```sh
rustup toolchain install nightly-2026-11-10 --profile minimal --component rustc-dev,llvm-tools
cargo +nightly-2026-11-10 install bloodlust-checker --all-features --locked
```

This puts `cargo-bloodlust` and `bloodlust-driver` into Cargo's `bin` directory. Without `--all-features`, the driver is missing.

To keep the pin apart from your own toolchains, install it into a separate rustup home. Set `BLOODLUST_PIN_HOME` whenever you run the command.

```sh
export BLOODLUST_PIN_HOME="$HOME/.local/share/bloodlust/rustup"
RUSTUP_HOME="$BLOODLUST_PIN_HOME" rustup toolchain install nightly-2026-11-10 \
  --profile minimal --component rustc-dev,llvm-tools
RUSTUP_HOME="$BLOODLUST_PIN_HOME" cargo +nightly-2026-11-10 install bloodlust-checker --all-features --locked
```

To build from a clone of the repository, replace `bloodlust-checker` with `--path checker`.

To see which checker is installed and which compiler it needs, use `--version` or `-V`. This works without the pinned toolchain.

```sh
cargo bloodlust --version
```

## `check`

Compares the contracts of the selected targets with an expectation file and judges them.

```sh
cargo bloodlust check --manifest-path fixtures/Cargo.toml -p frame-demo \
  --bin frame-demo --release --expect fixtures/frame-demo/expect.json \
  --json target/frame-demo-report.json
```

`cargo-bloodlust check` without the extra `bloodlust` works the same way.

| Option | Meaning |
|---|---|
| `--manifest-path <path>` | `Cargo.toml` of the package or workspace. Required |
| `-p`, `--package <name>` | Workspace member to check. Repeat for more packages or use `--workspace` |
| `--workspace` | Check all workspace members. Cannot be combined with `-p` |
| `--lib`, `--bin <name>` | Include libraries or named binaries. These options can be combined and repeated |
| `--release` | Use the release profile instead of the dev profile. Cargo's `build.profile` and `CARGO_BUILD_PROFILE` are ignored |
| `--features <list>` | Features separated by commas or single spaces |
| `--no-default-features` | Leave out the default features |
| `--all-features` | Enable every feature. Cannot be combined with the two options above |
| `--expect <path>` | Reviewed expectation file. Required, never written |
| `--json <path>` | Result file, replaced in one step. Missing directories are created. Required |
| `--timeout <seconds>` | Limit for the whole run, 1800 by default |

`--option=value` is accepted for the long options. Repeated package and target names count once. Other repeated options, unknown options, empty values and conflicting arguments are errors.

Selections share one profile and feature choice. Run the command again with another expectation file for another feature set.

## Several targets

Use `--workspace` for all members or repeat `-p` for specific packages. With either selection, omit the target options for Cargo’s default libraries and binaries. Cargo skips binaries that need disabled features. Use `--lib` to include libraries and repeat `--bin <name>` for named binaries across the selected packages. A single `-p` still requires at least one target option.

For example, list the contracts of two binaries. Review the file before the first check.

```sh
cargo bloodlust inventory --manifest-path fixtures/Cargo.toml \
  -p frame-demo -p frame-renderer --bin frame-demo --bin frame-renderer \
  --out reviewed.json
cargo bloodlust check --manifest-path fixtures/Cargo.toml \
  -p frame-demo -p frame-renderer --bin frame-demo --bin frame-renderer \
  --expect reviewed.json --json result.json
```

For a default selection, the checker asks Cargo which binaries it built. This includes gates such as `required-features = ["helper/x"]` on a dependency. If required features are disabled, `inventory` names the skipped binary and leaves it out of the expectation file. `check` also names it in the result under `skipped`, with the reason `required-features-disabled`. An expectation for a skipped binary is an error. A binary named with `--bin` must build.

A workspace selection, several distinct packages or several distinct target options use one expectation file with a `targets` array. Each selected target must occur exactly once. The order does not matter. A missing, extra or duplicate target stops the check.

For a target with contracts, review its [single expectation](#expectation-file). A target without contracts has `package`, `target`, `features` and an empty `roots` array. Keep that entry. If you remove the last contract, you may keep `"schema": 1` with the empty list. If someone later adds a contract, the check reports an inventory mismatch.

If `bloodlust` itself is a workspace member, the checker also verifies its allocation guards for the other members. A local change to the library can prevent that verification.

For libraries the checker cannot inspect, such as procedural macros and libraries that only produce a `cdylib`, the checker follows normal dependencies for the selected features. If neither `bloodlust` nor `bloodlust-macros` is a direct or transitive dependency, the library gets an empty `roots` array. Otherwise `inventory` writes `"roots": null` and `check` reports a tool failure. Add `rlib` to the crate types where possible, or select packages with `-p`.

The checker builds the selection together, then writes `schema` and a `targets` array. Each element has `package`, `target` and `outcome`. The outcome is a [single result](#result-file) or `{"result":"no-contracts"}`. The last line counts judged targets, targets without contracts, targets with errors, and contracts that passed or failed.

A reviewed target without contracts does not count as a pass or change the status. For example, a workspace with one passing contract and two reviewed empty libraries exits 0. If no contract was judged, the command exits 2. Status 2 takes precedence over 1, and 1 over 0. If the shared build fails, every target gets a tool failure. Errors before the checker can match the selection and expectation file produce a single tool failure.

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
| 0 | At least one contract was judged and all expected contracts passed. Also a successful `inventory`, `--help` or `--version` |
| 1 | Every expected contract was judged and at least one failed |
| 2 | A tool failed, the inventory differs or no contract was judged |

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

`--json` is also written when the check fails to run, as long as the option itself could be read. For a single target the file has one of three forms.

| `result` | Other fields | Status |
|---|---|---|
| `complete` | `schema`, `report` | 0 or 1, by `report.verdict` |
| `inventory-mismatch` | `schema`, `mismatches`, `report` | 2 |
| `tool-failure` | `schema`, `message`, optional `diagnostics` | 2 |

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

When rustc reports errors, `diagnostics.errors` lists the first five in Cargo order. Each entry has `package_id`, `message`, `code` and `location`. The location gives `file`, `line` and `column` starting at one. A missing code or location is `null`. The number of other errors is `diagnostics.remaining`. The terminal still shows the full diagnostics.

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

If the default directory cannot be determined or created, for example in a CI job without `HOME`, the command prints a warning and uses a temporary build. It does the same for any location that is read-only or denies access. Any other problem with `BLOODLUST_CACHE_DIR`, such as a file in its path, is an error with status 2.

Each selection keeps one build. Changing the working directory, package, target, features or profile can add another. For example, the renderer fixture uses about 37 MiB in the dev profile. There is no automatic size limit. To remove all stored builds when no check is running, use this command.

```sh
rm -rf -- "${BLOODLUST_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/bloodlust}"
```

### What is checked again

| Change since the last run | What the next run compiles besides the selected target |
|---|---|
| None, or only in the selected target | Nothing |
| A source file or manifest of a path, Git or vendored dependency was edited, moved or deleted | That dependency and the crates that use it |
| None, but the project has its own procedural macros | Direct and indirect users of those macros |
| None, but a build script comes from [editable sources](#editable-build-scripts) | Editable dependencies and `bloodlust` |
| Compiler, checker, build settings or workspace metadata | Everything |

The driver verifies `bloodlust` again when it or one of its dependencies changes. For the reviewed `bloodlust-macros` sources, the checker tracks the manifests read during expansion.

Before reuse, the checker verifies the compiler, Cargo, both checker binaries, build settings, workspace metadata and the contents of the build directory. It keeps input records for earlier profile settings too.

A normal compiler error can leave dependencies ready for the next check. An interrupted run, a checker error or a foreign file forces a fresh build. Internal symbolic links are checked along with their targets. A link outside the build directory prevents reuse.

Changing terminal, editor or CI sessions does not by itself discard dependencies. Cargo tracks profile settings, compiler flags and variables read through `env!`, `option_env!` or `cargo::rerun-if-env-changed`.

### Editable build scripts

Only crates.io releases in the active Cargo home’s `registry/src` directory are treated as immutable. Path and Git dependencies, private registries and vendored copies are editable.

A build script can change files in other crates. The checker names each group of editable scripts and runs them again. It clears their output directories, rebuilds editable dependencies and verifies the runtime again. Other crates.io releases can still be reused.

```text
note: `proc-macro2` and 1 other package run build scripts from editable sources, so editable dependencies are checked again each time
```

When all dependencies are vendored, a build script can cause a full rebuild. For example, `proc-macro2` and `quote` have build scripts.

### Limits of the cache

Keep the cache private to trusted builds. Cargo and the checker assume that registry sources and installed tools stay intact, that registry build scripts and procedural macros declare their inputs, and that build scripts keep generated files in `OUT_DIR`. Changes to undeclared inputs can leave stale code. Do not edit source files during a build.

A script that rewrites another crate can run after Cargo has read that crate. Even with an empty cache, the first check can then pass and the next one can find a violation. Generate the file before the check starts, or generate it in the consuming crate’s `OUT_DIR`.

## Environment and Cargo configuration

| Setting | Behavior |
|---|---|
| `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` and their `CARGO_BUILD_` forms | Status 2 when set and not empty |
| `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`, `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` | Status 2 when set and not empty |
| `rustc-wrapper`, `rustc-workspace-wrapper`, `target-dir` and `build-dir` in a Cargo configuration file | Replaced for this run |
| `rustflags` in a Cargo configuration file | Kept, because flags such as `--cfg` change which code is compiled |
| Profile settings, linker and registries | Kept |
| `NO_COLOR`, `CARGO_TERM_COLOR` and `term.color` | Decide on colors like in Cargo. Otherwise, compiler messages are colored on a terminal only |

Do not put `-Z` MIR options into a configuration file. The command does not detect them there.

## Troubleshooting

| Message | What to do |
|---|---|
| `the pinned toolchain ... was not found` | Install it as shown in [Requirements](#requirements) and set `BLOODLUST_PIN_HOME` |
| `is not the pinned compiler` | The `rustc` that was found has another commit or host. Point `BLOODLUST_PIN_HOME` at the right one |
| `` `bloodlust-driver` was not found `` | Install again with `--all-features`, or set `BLOODLUST_DRIVER` |
| `bloodlust-driver failed with exit status: 127` | The driver cannot load its compiler library. Build it with the pinned toolchain |
| `wrapper conflict` or `flag conflict` | Unset the variable for this command, for example `env -u RUSTC_WRAPPER cargo bloodlust ...` |
| `cannot resolve the workspace` | Read the Cargo error above it. Often `Cargo.lock` is missing or outdated, or a feature does not exist |
| `the expectation file is for another build` | Select the package, target and features that the file names, or use the file for this build |
| `the build failed` | Fix the compiler error above it. The pinned compiler can reject code that your own accepts |
| ``need the `budget` feature of `bloodlust` `` | Add `budget` for a run-time guard. If you want zero heap requests checked only by `cargo bloodlust check`, use `no_alloc(static)` |
| `wrote no report` | The driver did not recognize the target. Check that both binaries come from the same installation |
| `rules version ... does not match` | Build both binaries from the same revision |
| `did not finish within` | Raise `--timeout`. Cargo and its compilers were stopped |
| `cannot prepare the dependency cache` | Set `BLOODLUST_CACHE_DIR` to a directory that you can write to, or unset it. Another check of the same target can also hold the cache for longer than `--timeout` |
| `editable dependencies are checked again each time` | See [Editable build scripts](#editable-build-scripts) |
| `BL301` for a contract that still exists | Check that no `cfg`, feature or profile excludes it from this build |

## Limits

- Only `x86_64-unknown-linux-gnu` is supported, and `--target` is refused
- `--lib` needs the crate type `lib` or `rlib`. Procedural macros cannot be checked
- Only selected targets are checked. Contracts in other dependencies are not listed
- With `BLOODLUST_PIN_CARGO` you choose Cargo yourself, and its version is not verified
