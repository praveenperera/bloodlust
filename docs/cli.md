# `cargo bloodlust` reference

`cargo bloodlust` checks the selected Cargo targets with a reviewed stable compiler, follows everything its contracts can reach, and compares the result with a reviewed file.

A pass covers what the compiler can follow statically. The checker reports request bounds even for positive budgets. The runtime checks the actual request and byte totals on return.

A check stops after Rust type checking and contract analysis. The checker also evaluates the required constants in concrete function bodies that it follows. Cargo builds procedural macros and build scripts, but skips machine code and linking for the selected program. Run `cargo build` as well to catch linker errors and errors that only appear during code generation, such as a failing constant assertion when a generic function outside the analysis is instantiated.

## Requirements

The library and macros require Rust 1.100 or later. The checker uses the private compiler interfaces of **Rust 1.101.0 on x86-64 Linux**. A prebuilt driver matched to your stable release needs only `rustc`, `cargo`, and `rust-std`. It loads the compiler and LLVM libraries that rustc already uses. Without `rust-src`, positions inside the standard library use `/rustc/<commit>/library/…` instead of paths to local source files.

Keep the checker and the library on the same version. Select Rust 1.101.0 for the project. A different compiler release requires its own reviewed driver.

### Install the release archive

Use the version from `Cargo.lock` in place of the example version. With a current GitHub CLI, run these commands in a new directory. Stop if either verification fails. The [archive](driver-releases.md) needs no `rustc-dev`, `RUSTC_BOOTSTRAP` or local checker build.

```sh
set -e
version=0.6.0
repo=praveenperera/bloodlust
archive="bloodlust-$version-x86_64-unknown-linux-gnu.tar.gz"
gh release download "v$version" --repo "$repo" -p "$archive" -p "$archive.sha256"
gh attestation verify "$archive" --repo "$repo" --source-ref "refs/tags/v$version" \
    --signer-workflow "$repo/.github/workflows/release.yml"
sha256sum -c "$archive.sha256"
tar -xzf "$archive"
export PATH="$PWD/bin:$PATH"
cargo bloodlust --version
```

Keep the command and drivers together. The release, host and full commit from the project compiler select the driver. The command checks the driver against a checksum built into the command.

### Build from crates.io

Install the compiler's development files and LLVM linker support first. Use the same version as the library.

```sh
rustup toolchain install 1.101.0 --profile minimal --component rustc-dev,llvm-tools
RUSTC_BOOTSTRAP=bloodlust_driver cargo +1.101.0 install bloodlust-checker --version 0.6.0 --all-features --locked
```

For a checkout, replace `bloodlust-checker --version 0.6.0` with `--path checker`. The build command opens private interfaces only for the driver crate. Do not export `RUSTC_BOOTSTRAP` or set it in the project. Neither the library nor a project under analysis needs it.

## Automatic checks

For one reviewed library or binary, run these commands from the directory with the project or workspace manifest and an up-to-date lockfile.

```sh
cargo bloodlust enable --expect expect.json
cargo check
cargo bloodlust disable
```

`enable` uses `expect.json` by default. Create and review the file with [inventory](#inventory) first. The package and target inside the file select the unit. Use the same features for `cargo check`. In a workspace, select that package with `-p` if it is outside the default members. Commands that do not compile that target do not check it. Use explicit `cargo bloodlust check` in CI to require a specific target even if it is removed or renamed.

Cargo can enable extra dependency features when it builds several workspace members together. The automatic check compares the dependency features of both builds, including transitive dependencies. If they differ or Cargo does not provide the records, the check stops. Select the package alone or run `cargo bloodlust check` for the exact package and features you want to review.

Automatic checks need direct access to the parent Cargo process through Linux `/proc`. This keeps a build script's settings local to its own crate. If the wrapper cannot read the parent environment or verify that Cargo started it directly, use `cargo bloodlust check`.

Even in one package, `cargo check --all-targets` can add features through dev-dependencies. Try `cargo check` without that option. In rust-analyzer, set [`rust-analyzer.check.allTargets`](https://rust-analyzer.github.io/book/configuration.html#check.allTargets) to `false` for checks on save. Its default is `null`, which inherits `rust-analyzer.cargo.allTargets`. That setting defaults to `true`.

The automatic check compares compiler arguments, the [selected crate's environment](architecture.md#command-and-driver-handshake) and the environment inputs rustc records for dependencies, build scripts and procedural macros. Put shared settings in the workspace root configuration or environment. A member's own configuration or a command-line `--config` can affect only the outer build. If the inputs differ, the check stops and names the first difference. Build scripts can use any file name. Compiler probes in build scripts go to rustc unchanged. Use `cargo bloodlust check` for a crate that reads `env!("OUT_DIR")`. The two builds have different output directories. Use the same command if the selected crate or a dependency reads a value that its build script changes on each build, such as a time stamp. See the [limits of automatic environment checks](architecture.md#limits-of-automatic-environment-checks).

If a build script removes its last `rerun-if-changed` or `rerun-if-env-changed` directive, Cargo can keep its old record for one build, so run the same command again if the checker reports different script records.

Libraries built by build scripts work with automatic checks. For example, `libmimalloc-sys` adds its output directory to the native library search path. Bloodlust matches each `-L native=` directory inside a build script's output by the script that produced it and the path below `OUT_DIR`. The package, subdirectory, number and order of search paths must match. External native paths and paths for `all`, `crate`, `framework` or an unspecified kind must match exactly. A difference stops the check.

The command adds `build.rustc-workspace-wrapper` to the local `.cargo/config.toml` (or legacy `.cargo/config`), creates a local link to the installed command and saves the selection in `.cargo/bloodlust.json`. These files refer to this checkout and installation. Keep the changes local. `disable` removes the setting, selection and link, preserving other settings. If you restored or deleted the configuration, run `disable` to remove the remaining files. It leaves a replacement wrapper unchanged. Disable before moving a project or installation. Cargo reads project configuration from the current directory and its parents. Start Cargo and your editor there. An environment or command-line override that bypasses the wrapper also bypasses these checks.

The mode starts off. If `disable` cannot find `.cargo/bloodlust.json`, it reports that checks are not enabled here and exits with status 2.

Before enabling, remove any `rustc-wrapper` or `rustc-workspace-wrapper` setting, including sccache in `~/.cargo/config.toml`, or use the explicit check. Linked builds and tests go to the ordinary compiler without contract checks. Cargo includes the wrapper path in workspace artifact names, so toggling it can rebuild workspace crates once. When `cargo check` requests the selected target's test harness, Bloodlust checks that compilation too. It compares it with the same expectation file, so contracts or followed types that only the harness has give `BL302` or `BL304`. Use the compiler host and standard Cargo profiles.

A violation or an unknown is an **error**. Rustc reports a separate error at each of the first eight places to change, with the exact total and the number omitted. For a generated call it uses the last known local caller when available. Generated code may have no source position. A change to the inventory, a missing driver or an unsupported compiler also fails the check. The editor can read the same diagnostics with `cargo check --message-format=json`. A passing check gives no runtime measurement of positive budgets.

If the analysis alone detects a compiler error, such as a failed constant assertion in a generic function, the editor receives the compiler's code, message and source position.

### After `cargo fix`

`cargo fix` skips automatic checks. If it changes no file, the next `cargo check` can reuse its build and pass without a check. To prevent that, turn the wrapper off for this one command.

```sh
cargo fix --config 'build.rustc-workspace-wrapper=""'
cargo check
```

Cargo then keeps the two builds apart, and `cargo check` checks the contracts. If you already ran `cargo fix` without the option, `cargo bloodlust check` still gives the right result. To make `cargo check` right again, run `cargo bloodlust disable` and then the same `cargo bloodlust enable` command as before.

### Cost

Each selected check runs one extra metadata check in the [dependency cache](#dependency-cache). The first run builds dependencies there. Later runs check their inputs and always analyze the selected crate. Cargo then checks the crates that depend on it again, even when no source changed. An ordinary Cargo build may already have cached dependencies without their MIR. Reusing those artifacts cannot give the same evidence.

On one library with one arithmetic contract, Rust 1.101.0, two Cargo jobs and a release checker on a shared Ryzen 9 9950X, the first enabled check took 6.70 seconds with a warm ordinary Cargo build and an empty analysis cache. Six alternating pairs per case gave these warm wall times.

| Input | Plain median | Enabled median | Enabled range |
|---|---:|---:|---:|
| Unchanged | 0.01 s | 0.41 s | 0.35–0.49 s |
| One literal edited | 0.04 s | 0.46 s | 0.36–0.61 s |

In a second run, two small workspace libraries each called the checked library. The first enabled check took 3.47 seconds. Cargo checked all three libraries on each enabled run. In six alternating pairs, the unchanged median rose from 10 ms to 360 ms. After editing one literal in the base library, the median rose from 45 ms to 345 ms.

Those wall times predate [compiler query reuse and the new CPU measurements](performance.md#automatic-checks-after-031). Both measurements include Cargo startup. The timer resolution was 10 ms. The host load varied between runs. The number and size of dependent crates, build scripts and the size of the reachable graph can change both costs.

To see which checker is installed and which compiler it needs, use `--version` or `-V`. This works without the pinned toolchain.

```sh
cargo bloodlust --version
```

## `facts`

Use `facts` to find where a function uses a service, requests heap storage or copies a buffer. The command needs no contract or expectation file.

```sh
cargo bloodlust facts --manifest-path fixtures/Cargo.toml -p clock-control --lib --json facts.json
```

Select one package with `-p` or `--package` and one target with `--lib` or `--bin <name>`. The manifest defaults to `Cargo.toml` in the current directory. Use the same `--features`, `--no-default-features`, `--all-features`, `--release` and `--timeout` options as for [check](#check).

The first line identifies the build. The summary gives one line per function as written. It lists services and upper bounds on allocation requests and logical copies. The marks `wait`, `variation` and `unknown` flag possible waits, sources of variation and missing facts. The mark `caller` means the generic function leaves some work to its caller.

Use `--function` with a function path or a module prefix for details, including closures and concrete instances. Repeat the option to select more paths. Each path must match a function or gap in the target or the baseline. This lets you see a removed function in a comparison. A module prefix matches whole segments, so `crate::clock` does not select `crate::clockwise`.

```sh
cargo bloodlust facts --manifest-path fixtures/Cargo.toml -p clock-control --lib \
  --function crate::dispatch --function crate::limits::once
```

Read the entry's own operations first. For each remaining fact, the text gives the first function in report order that supplies it. Follow that name to find the next call. `through` lists intermediate functions. It can include local functions when a call has more precise inputs, the context changes the result or the function has no entry. For example, if `top` calls `middle` and only `leaf` calls `to_vec`, the entry for `top` can show the following lines.

```text
  services: none   allocations: at most 1   copies: at most 1
  allocation, copy from crate::middle
```

The totals cover the whole target even with a filter. They count entries with facts and [gaps](rules-and-limits.md#facts-without-contracts). A function as written, a closure and a concrete instance each count separately. A gap names a body for which the checker cannot give facts. An unknown marks missing information within an entry.

Plain `facts` returns status 0 even with gaps or unknowns. It gives no contract verdict. Add `--json <path>` to save the [complete report](architecture.md#facts-report-schema-1) regardless of the text filter. A failed build gives status 2 and leaves no report. An invalid option or filter can produce a tool failure file.

### Choose a contract

```sh
cargo bloodlust facts --manifest-path fixtures/Cargo.toml -p clock-control --lib \
  --function crate::with_host_clock --suggest
```

`--suggest` shows what the code does now. You decide what it should promise. The command never edits source or copies the project. It checks one proposal per matching function definition with enough facts, skipping existing contracts and code that a macro wrote, such as a derived `Clone`. Omit `--function` to cover the whole target. Each suggestion starts with the function's position. Read the attribute, omitted clauses and reasons, then the clauses that depend on the caller. The last line lists the [assumptions](rules-and-limits.md#trust-assumptions) behind all of them. Unknown services prevent a proposal because every source contract needs `effects(...)`. A failed proposal appears as a suggestion defect with the reason. Other proposals still get checked. There is no retry with weaker clauses.

Confirmation uses the same source checks as `check` on the same compiler input as the facts. It includes the generic caller boundary and the [all-prefix counts](counts.md) for proposed limits. It does not test macro expansion or run the code. Every suggested clause is enforced by the checker alone, so pasting it leaves your program as it is.

Enable the `contract` feature. Use the dependency name from your manifest in place of `bloodlust` if it differs. After adding the attribute, review the inventory and run [check](#check) again. Macro expansion, build settings and [analysis limits](rules-and-limits.md#facts-without-contracts) can affect the result. Suggestions alone never fail a build. The JSON contains the facts for the next comparison.

### Compare saved facts

Compare the whole target with `--against facts.json`. Each change lists the operation or call and the affected functions. Removed operations use the old positions. Calls and changes without a distinct operation use the function position. The report has no call counts or control flow, so the cause of a bound change can be approximate. Differences are advice (status 0). A different package, target, compiler, host, feature set, profile or rules version means “judge again” (status 2). Save the new facts with a different `--json` path, even for a different build. Links to the input are refused.

### Keep selected facts in CI

Save a baseline, select the facts that matter and commit both files. For example, keep the same services and allocation limit for `fixed` in the clock fixture.

```sh
cargo bloodlust facts --manifest-path fixtures/Cargo.toml -p clock-control --lib --json old.json
cat > keep.json <<'EOF'
{"schema":1,"keep":[{"function":"crate::fixed","facts":["services","allocation-bound"]}]}
EOF

# Run this in CI
cargo bloodlust facts --manifest-path fixtures/Cargo.toml -p clock-control --lib \
  --against old.json --require keep.json --json current.json
```

Select each definition once by its full path. Use `services`, `allocation`, `waiting` and `variation` for static facts. These exclude work left to a generic caller. Additional exclusions weaken the guarantee. Use `allocation-bound` and `copies` for the two counts, which include caller work. A selection must be nonempty and every selected fact must be known in the baseline.

Status 0 means all selected facts still hold. New assumptions are shown even then. A new service, capability or unknown in a selected dimension, a higher selected bound, a gap or a missing definition gives status 1. Review possible renames yourself. Other changes remain advice. The text filter never limits the comparison. The command saves the complete new facts even on status 1. Use a different output file from both inputs. A bad file or missing `--against` gives status 2 before the build starts.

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
| `--json <path>` | Optional. Save the result in one step, creating missing directories. Without it, the text and exit status stay the same |
| `--timeout <seconds>` | Limit for the whole run, 1800 by default |

`--option=value` is accepted for the long options. Repeated package and target names count once. Other repeated options, unknown options, empty values and conflicting arguments are errors.

Selections share one profile and feature choice. Run the command again with another expectation file for another feature set.
The explicit command requests the dev profile unless you pass `--release`. This takes precedence over `build.profile` and `CARGO_BUILD_PROFILE`.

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

For a target with contracts, review its [single expectation](#expectation-file). A target without contracts has `package`, `target`, `features` and an empty `roots` array. Keep that entry. If you remove the last contract, you may keep `"schema": 2` with the empty list. If someone later adds a contract, the check reports an inventory mismatch.

If `bloodlust` itself is a workspace member, the checker also verifies its allocation guards for the other members. A local change to the library can prevent that verification.

For libraries the checker cannot inspect, such as procedural macros and libraries that only produce a `cdylib`, the checker follows normal dependencies for the selected features. If neither `bloodlust` nor `bloodlust-macros` is a direct or transitive dependency, the library gets an empty `roots` array. Otherwise `inventory` writes `"roots": null` and `check` reports a tool failure. Add `rlib` to the crate types where possible, or select packages with `-p`.

The checker builds the selection together, then writes `schema` and a `targets` array. Each element has `package`, `target` and `outcome`. The outcome is a [single result](#result-file) or `{"result":"no-contracts"}`. The last line counts judged targets, targets without contracts, targets with errors, and contracts that passed or failed.

A reviewed target without contracts does not count as a pass or change the status. For example, a workspace with one passing contract and two reviewed empty libraries exits 0. If nothing was judged in any target, the command exits 2. Status 2 takes precedence over 1, and 1 over 0. If the shared build fails, every target gets a tool failure. Errors before the checker can match the selection and expectation file produce a single tool failure.

## `inventory`

Prints an expectation file for the contracts in the source.

```sh
cargo bloodlust inventory --manifest-path fixtures/Cargo.toml -p frame-demo \
  --bin frame-demo --release --out expect-new.json
```

It takes the same selection options and `--timeout`. `--out <path>` creates a file and fails when the file already exists. Without it, the text goes to standard output.

The list shows what the source declares, not what was approved, and a contract that fails `check` is still listed. Review the list before you commit it. To update an existing file, use [`review`](#review).

Generic definitions appear once, with their parameters. A method path includes its implementation number and target, so identically named methods have separate entries. Reordering implementations can change those numbers. See the [clock inventory](../fixtures/clock-control/expect.json).

## `review`

Shows how the contracts in the source differ from the reviewed file, and rewrites the file when you accept the difference.

```sh
cargo bloodlust review --manifest-path Cargo.toml -p demo --bin demo \
  --expect expect.json
```

```text
package `demo`, bin `demo`
  ~ crate::fade
      reviewed: effects(), no_alloc
      found:    effects(clock), no_alloc
  + crate::load: effects(fs)
  2 contracts unchanged
```

`+` marks a new contract, `-` one that is gone and `~` one that changed. A different feature set is a difference too. The command takes the same selection options as `check`, and works with files for one target or for several.

Without `--accept` the file stays as it is, and the command exits with 2 when there is a difference. With `--accept` it prints the difference and writes the current contracts in one step. It judges nothing, so run `check` afterwards. The file must exist, be readable and belong to the selected target. Use `inventory` to create the first one.

Accepting approves whatever the source declares now, including a weaker contract. Read the difference first, and never pass `--accept` in CI.

An expectation file of version 0.3 has schema 1, which `check` rejects. `review --accept` brings it up to date and shows any change of a contract next to it.

## `build`

Builds one executable and judges every [stack limit](rules-and-limits.md#stack-limits) and every [`no_panic`](rules-and-limits.md#no-panic) in exactly that file.

```sh
cargo bloodlust build --manifest-path fixtures/Cargo.toml -p packet-agent \
  --bin packet-agent --release --expect fixtures/packet-agent/expect.json \
  --json target/packet-agent-report.json
```

```text
bloodlust: package `packet-agent`, bin `packet-agent`, release profile, features []
pass crate::decode
  stack: at most 80 of 256 bytes
        80 packet_agent::decode
         0 packet_codec::checksum
bloodlust: package `packet-codec`, lib `packet_codec`, release profile, features []
pass crate::checksum
  stack: at most 0 of 64 bytes
         0 packet_codec::checksum
scope: stack limits and `no_panic` in this file only. Run `cargo bloodlust check` for all other clauses.
result: pass, all 2 stack limits hold in this file
file: /work/fixtures/target/bloodlust/release/packet-agent
sha256: aa7b78fe3a3272b3bd0566681d7df8c1a1df7154687f3142e9b5e91eed24da5c
```

**Ship the file that it names.** An ordinary `cargo build` makes another file, and the result says nothing about that one. The numbers in front of the functions are the bytes of each one on the way to the deepest point. They add up to the bound.

The command takes the options of `check` with these differences.

| Option | Meaning |
|---|---|
| `-p <name>`, `--bin <name>` | Exactly one executable. `--lib` and `--workspace` do not exist here |
| `--release`, `--profile <name>` | Profile of the build, which can be one of your own. The default is `dev` |

**What it covers.** The contracts of the executable and of each library of the same workspace that is linked into it. A library needs the crate type `rlib`. Contracts in dependencies from other workspaces are not listed, as in `check`.

**What the expectation file needs.** One file has to list the executable and every library of the workspace that Cargo builds for it and that has contracts or values that must be finished, for example from `inventory -p packet-agent -p packet-codec --lib --bin packet-agent`. This includes a dependency that no source file of the program mentions. Cargo still builds it, but nothing of it ends up in the program, so its contracts are compared and named as not judged. A contract that differs from the file, or that the file does not list, ends the command with status 2 and leaves no program behind. The features of the executable have to match the file. Those of a library do not, because Cargo picks them for each build, but its contracts do.

The file can list targets of other executables too. If one with a stack limit or `no_panic` is not a part of this program, the output names it as not judged.

**Values that must be finished.** The [crate-wide check](obligations.md#find-lost-values-before-the-program-runs) runs for the same crates, and a lost value is a `BL103` here too. It judges the sources before the program is built, with the settings of `check`, so each `build` also needs one `cargo check`. Both steps have to read the same source files, or the command ends with status 2. The hash of the build in the program covers this result, so `verify` refuses a report that somebody edited.

**What it leaves out.** All other clauses. The analysis of `check` needs its own compiler settings, which would change the shipped code. Run both commands.

**Where the files go.** The program is written to `bloodlust/<profile>/<name>` in the target directory of the project, with `debug` for the dev profile. If `--json`, `--expect` or `--manifest-path` names that file, the command refuses to run. With `--json` on an older program there, the reason replaces the program. Everything else stays in the [private cache](#dependency-cache), so your next `cargo build` compiles nothing again. An older program at this place is removed before the build starts. A new one appears after every complete judgment, also when a limit does not hold, so you can inspect it. Separate debug files of `split-debuginfo` are not copied.

A limit that does not hold is a **`FAIL`** with `BL109`. It means that the bound is larger than the limit. No call has to reach the bound, so this is no proven overrun. An `UNKNOWN` with `BL201` means that there is no bound, for the reason and at the end of the call path that it shows. Both give status 1. Without optimization, most functions have no bound. Use `--release`.

A function with `no_panic` that can reach a panic is a **`FAIL`** with `BL110`. The output lists up to 16 places with the known source lines and the calls that lead there. No call has to take that path. An `UNKNOWN` with `BL201` means the checker could not establish the guarantee. Both give status 1.

For [`no_panic(if_valid)`](rules-and-limits.md#no-panic), the best result is **`conditional`**. The output gives the condition that the caller must meet and one valid input. A file with at least one such result and no failure or unknown has verdict `conditional` and exit status 0. A missing example or possible recursion gives `UNKNOWN` and status 1. The check of the inputs still runs in the shipped file.

## `verify`

Judges a program again with nothing but the report of `build`, for example before a release job uploads it.

```sh
cargo bloodlust verify --artifact packet-agent --report packet-agent-report.json
```

It needs no sources and no compiler. The status is that of `build` when the file gives the same results, and 2 when the file is another one, the report was edited or another version of the checker wrote it. The report is not signed. Someone who can replace both files can make a pair that fits, so take the report from a place that you trust.

## Exit status

| Status | Meaning |
|---|---|
| 0 | Something was judged and all of it passed: the source checks of all expected contracts, and the crate-wide check for values that must be finished. One of the two is enough. For `build` and `verify`, all stack limits hold, panic checks are `pass` or `conditional`, and no value that must be finished can be lost. Also a successful `facts`, `inventory`, `--help` or `--version`, and a `review` without a difference or with `--accept` |
| 1 | At least one contract failed, a value can be lost or `facts --require` found a lost selected fact |
| 2 | A tool failed, the inventory differs or nothing was judged. That is a crate that holds no value to finish and has no contract, or only conditions that the running program checks. For `build`, also an executable without any stack limit or `no_panic`. Also a `review` that shows a difference |

A compiler error is always status 2. In CI, treat 1 and 2 as failures, and test for the exact status when you expect a finding.

## Expectation file

```json
{
  "schema": 2,
  "package": "frame-demo",
  "target": {"kind": "bin", "name": "frame-demo"},
  "features": [],
  "roots": [
    {"path": "crate::draw", "effects": [], "allocation": {"kind": "none"}, "clauses": []},
    {"path": "crate::host_time", "effects": ["clock"], "allocation": {"kind": "unlimited"}, "clauses": []},
    {"path": "crate::copy_frame", "effects": [], "allocation": {"kind": "limited-static-only", "allocations": 1}, "clauses": [{"kind": "copies", "limit": 1}]}
  ]
}
```

- `target.kind` is `lib` or `bin`, and `target.name` is the Cargo target name
- `features` lists exactly the features that are enabled in the package, including `default`
- `path` starts with `crate::`. A function inside `fn clock` has a path such as `crate::{fn clock}::now`. The same name inside module `clock` gives `crate::clock::now`. Review older paths for nested items with `inventory`
- `roots` lists every function with a contract. It can be empty only with `must_finish`
- `must_finish` lists the types that the [crate-wide check](obligations.md#find-lost-values-before-the-program-runs) follows, such as `["bloodlust::linear::Duty"]`. A crate without such a check leaves the field out, and an empty list is an error
- `effects` holds any of `fs`, `net`, `stdio`, `clock`, `env` and `process`. Use `null` for conditions alone and `[]` to exclude services
- `clauses` lists every other clause of the contract. `no_copy` is `{"kind": "copies", "limit": 0}`, `budget(copies = 3)` is `{"kind": "copies", "limit": 3}`, `steps` is `{"kind": "steps"}`, `no_block` is `{"kind": "no-block"}` and `budget(stack = 256)` is `{"kind": "stack", "limit": 256}`
- A condition has a kind and its normalized expression, for example `{"kind":"requires","text":"n > 0"}` or `{"kind":"ensures","text":"| r | r == n"}`. An edit or removal gives `BL303`. Review the text that `inventory` writes

The kind of `allocation` says who enforces a limit on heap requests.

| Contract | `allocation` | Enforced by |
|---|---|---|
| `no_alloc` | `{"kind": "none-static-only"}` | The checker |
| `budget(allocations = 3)` | `{"kind": "limited-static-only", "allocations": 3}` | The checker |
| `no_alloc(runtime)` | `{"kind": "none"}` | The checker and a guard in the program |
| `budget(allocations = 3, bytes = 64, runtime)` | `{"kind": "limited", "allocations": 3, "bytes": 64}` | A guard in the program. The checker also enforces a limit of zero |

Adding or removing `runtime` gives `BL303` until you review the change and update the expectation file. Before 0.6, `no_alloc` and `budget(...)` always had a guard, so [an older file shows each contract that lost it](../CHANGELOG.md#060).

Unknown fields, unknown or repeated clauses, repeated roots, repeated features and repeated services are errors. `clauses` is required, even when it is empty, so a file from an older version cannot read as a contract without clauses.

## Result file

`--json` is also written when the check fails to run, as long as the option itself could be read. For a single target the file has one of three forms.

| `result` | Other fields | Status |
|---|---|---|
| `complete` | `schema`, `report` | 0 or 1 for a source verdict, 2 for `run-time-only` |
| `inventory-mismatch` | `schema`, `mismatches`, `report` | 2 |
| `tool-failure` | `schema`, `message`, optional `diagnostics` | 2 |

```json
{
  "result": "inventory-mismatch",
  "schema": 5,
  "mismatches": [{"code": "BL301", "path": "crate::draw"}],
  "report": {}
}
```

`report` is shortened here. Its fields are described in [Driver report](architecture.md#driver-report-schema-5). `BL303` also has `expected` and `found`, the two policies.

For a generic definition, `scope.through_caller` lists the calls and drops that depend on the caller. The static service and zero-allocation checks exclude the implementations the caller selects. They still check callbacks, implementations and destructors supplied to those calls by the function. A `runtime` limit includes all work inside the measured body. A concrete caller checks the selected implementations.

The `bounds` field covers the whole call. A caller-selected operation can give `unknown (handed-over)` for counts and step coverage even when the service check passes. The report gives the site of that operation. See [generic calls](counts.md#generic-calls).

Each contract has a `verdict` and one entry in `checks` for every request it makes, so nothing it asks for goes unmentioned:

```json
{
  "path": "crate::decode",
  "checks": [
    {"clause": "services", "evidence": "source", "outcome": "pass"},
    {"clause": "allocation", "evidence": "run-time", "outcome": "not-run"},
    {"clause": "copies", "evidence": "source", "outcome": "finding"},
    {"clause": "steps", "evidence": "source", "outcome": "unknown"}
  ],
  "verdict": "fail"
}
```

| Clause | Requested by |
|---|---|
| `services` | `effects(...)` |
| `allocation` | `no_alloc`, `budget(allocations = n)`, and both with `runtime` or a byte limit |
| `copies` | `no_copy`, `budget(copies = n)` |
| `steps` | `steps` |
| `no-block` | `no_block` |
| `deterministic` | `deterministic` |
| `requires`, `ensures` | [Input and result checks](rules-and-limits.md#conditions) |
| `stack` | `budget(stack = n)` |
| `no-panic` | `no_panic` |
| `no-panic-if-valid` | `no_panic(if_valid)` with a separate `requires` clause |

`inferred.unknowns` lists everything the checker could not follow, also when the contract does not ask about it and passes. Each entry has a `reason` and a `dimension`, which is `effects`, `allocation`, `waiting`, `variation` or `all`. A contract without `no_block` can therefore pass and still list an entry with the dimension `waiting`, for example for an `asm!` block. The same holds for `variation` and a contract without `deterministic`. If a script requires an empty list, let it read `dimension` too, or use `verdict`.

`evidence` says where a result comes from, and one kind never stands in for the other. `source` is the analysis of the source for this configuration, which covers every input. `run-time` is the guard inside the program. It covers the calls that run, so in this command its outcome is always `not-run`. `executable` is the machine code of one finished program. Only [`build`](#build) reads it, so here it is `not-run` too, and the summary says `pass (source only)`.

| Outcome | Meaning |
|---|---|
| `pass` | The request holds |
| `conditional` | It holds if the operations in `scope.through_caller` keep it as well |
| `finding` | Something breaks the request |
| `unknown` | The checker could not follow something the request depends on |
| `unsupported` | The code uses a form the checker does not support |
| `not-run` | Nothing in this run could judge it |

For a contract that requests source checks, the verdict is `pass` only when every `source` outcome is `pass` or `conditional`. Stack limits, `no_panic`, `runtime` limits and conditions remain `not-run`. The label `pass (source only)` excludes these checks. A contract without `effects(...)` has verdict `run-time-only`. It makes no source claims and contributes to neither the pass nor the failure count. A target with only these contracts also has verdict `run-time-only`, unless the [crate-wide check](obligations.md#find-lost-values-before-the-program-runs) found a value to follow. A check that judged nothing exits 2.

`findings` has all reasons for a failure. A finding about services, allocation, waiting, variation, a request limit (`BL111`), a copy limit (`BL104`), an unmetered cycle (`BL105`) or a new budget (`BL106`) names every place to change in the checked crate. `sources` is their number, and `witnesses` has a call path for each one. The number left out, `omitted`, is always zero. If two of your calls reach the same copy in a library, both are places.

The limit counts how often a copy can run, and `sources` counts where. A copy in a loop is one place, and the loop is in `bounds.prefixes.copies.cycle`. The violation `copy-limit` lists every place with a copy, including those that would fit in the limit alone. `request-limit` does the same for heap requests, with its loop in `bounds.prefixes.allocations.cycle`.

For `unmetered-cycle`, `sources` counts local loop heads, recursive calls and calls into a dependency that can skip a charge. A call at the head of a loop can share its position with the loop, and both count. The finding repeats the `sources`, `omitted` and `witnesses` in `bounds.steps.coverage.places`. Each witness ends at the function and position of a loop head or recursive call. `bounds.steps.coverage.cycles` keeps one closed path per region. Nested loops can share a region. If coverage is unknown, `cycles` still lists the known paths. The finding then reports the gap.

Findings about gaps in counts or step coverage have `paths` that repeat positions from `bounds`. These are examples without a count. Check again after a fix.

| `violation.kind` | Code | `paths` |
|---|---|---|
| `unknown-requests`, with `reason` | `BL201`, `BL202` | The place that hides heap requests |
| `unknown-copies`, with `reason` | `BL201`, `BL202` | The place that hides copies |
| `unknown-steps`, with `reason` | `BL201`, `BL202` | The place that hides loops |

This prints the failed contracts of a single target with their codes:

```sh
jq -r '.report.roots[] | select(.verdict == "fail")
  | .path + " " + ([.findings[].code] | unique | join(" "))' result.json
```

Judge a run by its exit status and `result`. The verdict inside an `inventory-mismatch` says nothing about the reviewed contracts. `message` is text for people and can change.

When rustc reports errors, `diagnostics.errors` lists the first five in Cargo order. Each entry has `package_id`, `message`, `code` and `location`. The location gives `file`, `line` and `column` starting at one. A missing code or location is `null`. The number of other errors is `diagnostics.remaining`. The terminal still shows the full diagnostics.

A result from an earlier run is removed before a new check starts, so an interrupted run leaves no old result behind.

### Result file of `build`

| `result` | Other fields | Status |
|---|---|---|
| `complete` | `schema`, `report`, `not_built` | 0 or 1, by `report.verdict` |
| `inventory-mismatch` | `schema`, `targets` with `package`, `target` and `mismatches` | 2 |
| `tool-failure` | `schema`, `message`, optional `diagnostics` | 2 |

`report` has the `path` and `sha256` of the program, the version of the checker, the `profile` and the `verdict`. Each entry of `targets` has one crate: `build` with its features, compiler, options, sources and contracts, `in_executable`, `stacks` with a result for each limit, and `panics` with one for each `no_panic`. The bound is only here and never in the expectation file, because it changes with the compiler and the code. Each stack result gives the entry that determined the bound or gap in `via`, either `direct` or `function-pointer`.

```json
{
  "path": "crate::decode",
  "limit": 256,
  "outcome": "pass",
  "code": null,
  "via": "direct",
  "bound": {
    "kind": "within",
    "bytes": 80,
    "path": [
      {"function": "packet_agent::decode", "bytes": 80},
      {"function": "packet_codec::checksum", "bytes": 0}
    ]
  }
}
```

`outcome` is `pass`, `exceeded` or `unknown`. Without a bound, `bound` has the kind `unknown` with `reason`, `address` and the names in `path`.

An entry of `panics` has the `path`, an `outcome` of `pass`, `conditional`, `finding` or `unknown`, the `code` and an `answer`. A conditional answer gives the condition and a witness. Its `caller` field says what each caller must do.

```json
{
  "path": "crate::reading",
  "outcome": "conditional",
  "code": null,
  "answer": {
    "kind": "conditional",
    "requires": "n + 1 > 1",
    "witness": "(n = 1)",
    "caller": "satisfy-requires"
  }
}
```

A finding gives the sites that can panic.

```json
{
  "path": "crate::indexed",
  "outcome": "finding",
  "code": "BL110",
  "answer": {
    "kind": "possible",
    "sites": [
      {
        "address": 84027,
        "path": ["packet_panics::indexed", "core::panicking::panic_bounds_check", "core::panicking::panic_fmt"],
        "sources": [{"file": "packet-agent/src/bin/packet-panics.rs", "line": 31, "column": 5}]
      }
    ],
    "total": 1,
    "gap": null
  }
}
```

`total` counts all places, also those that `sites` leaves out. Each instruction and its target count once. The list gives a shortest path to each place and the known source lines. `gap` names code that could not be followed. A gap in a callee takes precedence over one it causes in the caller. The kind is `absent` for a pass, and `unknown` with the fields of a missing bound when nothing but such code was found.

`not_built` lists reviewed targets with a stack limit or `no_panic` that Cargo did not build for this program.

## Codes

| Code | Meaning | Status |
|---|---|---|
| `BL101` | The function can use a service that it does not declare | 1 |
| `BL102` | The function declares a limit of zero and can allocate | 1 |
| `BL103` | A value that [must be finished](obligations.md#find-lost-values-before-the-program-runs) can be dropped or given away on a normal path. This belongs to the whole crate and not to a contract | 1 |
| `BL104` | The function can make more logical copies than its limit, or repeat a copy without a bound | 1 |
| `BL105` | A loop or recursion can skip every successful charge of a `steps` contract | 1 |
| `BL106` | A `steps` contract creates its own step budget | 1 |
| `BL107` | A `no_block` contract can [wait](rules-and-limits.md#waiting) for a lock, another thread, a timer or I/O | 1 |
| `BL108` | A `deterministic` contract can reach a listed [source of variation](rules-and-limits.md#sources-of-variation) | 1 |
| `BL109` | The bound in the executable is larger than the [stack limit](rules-and-limits.md#stack-limits) | 1 |
| `BL110` | A call of a function with [`no_panic`](rules-and-limits.md#no-panic) can start a panic in the executable | 1 |
| `BL111` | The function can make more heap requests than its `budget(allocations = n)`, or repeat one without a bound | 1 |
| `BL201` | A call or fact could not be resolved | 1 |
| `BL202` | The code uses a form that the checker does not support | 1 |
| `BL301` | An expected contract was not found | 2 |
| `BL302` | A contract is not in the expectation file | 2 |
| `BL303` | A contract differs from the reviewed one | 2 |
| `BL304` | The crate-wide check follows other types than the reviewed ones, or none | 2 |

`BL201` and `BL202` mean unknown, not proven wrong.

## Reading a call path

In this example, `Instant::now().elapsed()` reads the clock twice. Both calls start at the same position.

```text
FAIL crate::draw
  BL101: can use the undeclared service `clock`, in 2 places
    calls std::time::Instant::now at frame-demo/src/main.rs:16:17
    calls std::time::Instant::elapsed at frame-demo/src/main.rs:16:17
    help: move the call to the caller and pass its result in, or declare `clock` and update the expectation file
```

The last line of the full result counts contracts, even if one contract has several findings.

```text
result: fail, 1 of 3 contracts violated, 0 could not be decided
```

Each place is a call in the checked crate or an operation in one of its functions. For example, if a library calls your closure and that closure reads the clock, the checker points to the clock read. Two calls on different lines count twice. A helper reached by two paths still needs only one edit.

Different calls can share one position. A `for` loop can call both `into_iter` and `next`. At a closing brace, drops of different types count separately. Two drops of the same type there count once. For the same finding at the same place, the checker prefers a path without cleanup or paths through functions marked `#[cold]`, even if the direct path is longer. A reviewed operation can itself be cold. If all paths use cleanup or cold calls, it shows a shortest one. An ordinary error branch without either marker can still appear. This preference does not apply to an unmetered cycle (`BL105`), which shows a shortest path.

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

The command shows up to eight places per finding or note. When more remain, the text says how many. Use `--json result.json` for a [path through every place](architecture.md#driver-report-schema-5). Files in the checked package come first, then other workspace packages, then other files. Within each group the order is file, line and column. A place without a position comes last. For each stored place, follow `steps` from the contract to `operation`. The zero-based index `place` selects the step to change, or the operation itself when the index equals the length of `steps`. The report includes concrete types, rule names, destructors and calls during unwinding.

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

`check` and the source check in `build` can share a cache. When `build` selects a workspace library that `check` used only as a dependency, Bloodlust rebuilds that library to get its own report.

The first run checks dependencies and builds host tools. Later runs can reuse them, including when you edit the selected target. For that target, rustc can reuse results of compiler queries. Bloodlust checks every contract again and writes a new report. A second check of the same selection waits for the first. Both have their own report and timeout.

The default directory is `$XDG_CACHE_HOME/bloodlust`, or `$HOME/.cache/bloodlust` when `XDG_CACHE_HOME` is unset. Set `BLOODLUST_CACHE_DIR` to choose a dedicated directory. Keep it outside your project and private to your account. It holds executable code. Only use it with projects you trust.

If the default directory cannot be determined or created, for example in a CI job without `HOME`, the command prints a warning and uses a temporary build. It does the same for any location that is read-only or denies access. Any other problem with `BLOODLUST_CACHE_DIR`, such as a file in its path, is an error with status 2.

Each selection keeps one build. Changing the working directory, package, target, features or profile can add another. In [measurements of repeated checks](performance.md#repeated-checks-after-031), the dev cache used 46 MiB for the renderer and 277 MiB for a large library. There is no automatic size limit. To remove all stored builds when no check is running, use this command.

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

Build scripts can set `LD_LIBRARY_PATH` with `cargo:rustc-env`. The crate sees the same value with `env!` and `option_env!` as in a normal Cargo build. Without that directive the caller's path applies. You do not need to add the compiler libraries to it. Packages other than `bloodlust` can also set `CARGO_PKG_VERSION`, for example to include a Git revision.

Leave the [private driver settings and package identity](architecture.md#command-and-driver-handshake) to Cargo and Bloodlust. If a build script's `rustc-env` directive or Cargo's `[env]` table changes a request, a marker or `BLOODLUST_DRIVER_LIB`, the launcher stops and names the variable.

For package identity, the checker names conflicting build script directives. Cargo ignores `[env]` entries for identity variables it already sets. Other entries can reach units where Cargo leaves the name unset. For example, setting `CARGO_BIN_NAME` for a library can cause a missing report, and setting `CARGO_PRIMARY_PACKAGE` can mark dependencies as primary without a warning.

| Setting | Behavior |
|---|---|
| `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` and their `CARGO_BUILD_` forms | Status 2 when set and not empty |
| `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`, `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` | Kept and compared in automatic mode, and used by `build`, which judges the code that they give. Explicit checks and inventory return status 2 when set and not empty |
| `rustc-wrapper`, `rustc-workspace-wrapper`, `target-dir` and `build-dir` in a Cargo configuration file | Replaced for this run |
| `rustflags` in a Cargo configuration file | Kept, because flags such as `--cfg` change which code is compiled |
| Profile settings, linker and registries | Kept |
| `NO_COLOR`, `CARGO_TERM_COLOR` and `term.color` | Decide on colors like in Cargo. Otherwise, compiler messages are colored on a terminal only |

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
| ``a `runtime` limit needs the `budget` feature of `bloodlust` `` | Add the feature. If `cargo bloodlust check` is enough, remove `runtime` |
| `a byte limit needs a run-time guard` | Write `budget(bytes = n, runtime)`, or limit `allocations` instead |
| `wrote no report` | The driver did not recognize the target. Check that both binaries come from the same installation |
| `rules version ... does not match` | Build both binaries from the same revision |
| `did not finish within` | Raise `--timeout`. Cargo and its compilers were stopped |
| `cannot prepare the dependency cache` | Set `BLOODLUST_CACHE_DIR` to a directory that you can write to, or unset it. Another check of the same target can also hold the cache for longer than `--timeout` |
| `editable dependencies are checked again each time` | See [Editable build scripts](#editable-build-scripts) |
| `cannot judge a contract about the executable with` | The option adds code that does not ship, or leaves code generation to the linker. Remove it for `build` |
| `names the file of the judged program` | Give `--json`, `--expect` or `--manifest-path` another path than the program that `build` writes |
| ``no function in ... has a stack limit or `no_panic` `` | Add `budget(stack = n)` or `no_panic` to a function of this program, or use `cargo build` |
| `the executable changed after the build` | The report belongs to another file. Take both from the same run of `build` |
| `BL301` for a contract that still exists | Check that no `cfg`, feature or profile excludes it from this build |

## Limits

- Only `x86_64-unknown-linux-gnu` is supported, and `--target` is refused
- `--lib` needs the crate type `lib` or `rlib`. Procedural macros cannot be checked
- Only selected targets are checked. Contracts in other dependencies are not listed
- `build` judges executables, not shared libraries, tests, examples or benchmarks
- With `BLOODLUST_PIN_CARGO` you choose Cargo yourself, and its version is not verified
