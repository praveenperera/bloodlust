# `cargo bloodlust` reference

`cargo bloodlust` builds one Cargo target with a pinned compiler, follows everything its contracts can reach, and compares the result with a reviewed file.

A pass covers what the compiler can follow statically. A positive allocation budget is only measured when the code runs, and the command says so next to each such contract.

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
2. Runs `cargo metadata --locked` to find the package and target.
3. Runs `cargo build --locked` for the host in a private directory under `TMPDIR`, with new target and build directories.
4. Accepts the driver report only when the build succeeded, Cargo compiled the target in this run, and the run ID, package, target, features, profile, host, compiler and rule version all match.
5. Compares the contracts with the expectation file, writes the result and removes the private directory.

Nothing is reused between runs, so each check is a full build. The private directory needs the space of one. If the command itself is killed or interrupted, it cannot remove that directory. Look for `bloodlust-*` under `TMPDIR`.

## Environment and Cargo configuration

| Setting | Behavior |
|---|---|
| `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` and their `CARGO_BUILD_` forms | Status 2 when set and not empty |
| `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`, `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` | Status 2 when set and not empty |
| `rustc-wrapper`, `rustc-workspace-wrapper`, `target-dir` and `build-dir` in a Cargo configuration file | Replaced for this run |
| `rustflags` in a Cargo configuration file | Kept, because flags such as `--cfg` change which code is compiled |
| Profile settings, linker and registries | Kept |

Do not put `-Z` MIR options into a configuration file. The command does not detect them there.

## Troubleshooting

| Message | What to do |
|---|---|
| `the pinned toolchain ... was not found` | Install it as shown in [Requirements](#requirements) and set `BLOODLUST_PIN_HOME` |
| `is not the pinned compiler` | The `rustc` that was found has another commit or host. Point `BLOODLUST_PIN_HOME` at the right one |
| `bloodlust-driver was not found` | Install again with `--all-features`, or set `BLOODLUST_DRIVER` |
| `bloodlust-driver failed with exit status: 127` | The driver cannot load its compiler library. Build it with the pinned toolchain |
| `wrapper conflict` or `flag conflict` | Unset the variable for this command, for example `env -u RUSTC_WRAPPER cargo bloodlust ...` |
| `cannot resolve the workspace` | Read the Cargo error above it. Often `Cargo.lock` is missing or outdated, or a feature does not exist |
| `the expectation file is for another build` | Select the package, target and features that the file names, or use the file for this build |
| `the build failed` | Fix the compiler error above it. The pinned compiler can reject code that your own accepts |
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
