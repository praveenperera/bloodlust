# Architecture

Bloodlust has three separate Cargo workspaces.

| Workspace | Toolchain | Contents |
|---|---|---|
| `/` | Current stable | `bloodlust` runtime and the `bloodlust-macros` attribute |
| `checker/` | Exact nightly in [`toolchain-pin.json`](../checker/toolchain-pin.json) | `cargo-bloodlust` command and `bloodlust-driver` compiler driver |
| `fixtures/` | Current stable, and the pin during a check | Independent consumers with their own lockfile |

The root workspace excludes the other two. Its dependency graph never contains a compiler crate or a checker dependency. All packages are unpublished and declare no license.

The sections below are contracts between the parts. Changing one means changing every part it names in the same commit, and raising the schema version when old data would be misread.

## Status of the baseline

This baseline fixes interfaces. It is not a working tool. These placeholders fail visibly, so none of them can look like a pass.

| Placeholder | Behavior |
|---|---|
| `prepare_thread` | Always returns `SetupError::ProbeFailed` |
| `check` | Always returns `SetupError::Unprepared` without running the body |
| `__private::enter_budget` | Always panics with the setup diagnostic |
| `Counting` | Forwards every request and counts nothing |
| `graph::analyze` | Always panics |
| `cargo-bloodlust`, `bloodlust-driver` | Always exit with status 2 |
| `just downstream`, `just miri`, `just measure` | Always fail |

**One exception.** `#[contract]` emits its function unchanged. It does not validate arguments, inject a guard or emit a marker. Do not read a successful build as an accepted contract. The `frame-demo` fixture compiles but stops at `prepare_thread` when run.

The scoped protocol in `bloodlust::linear` is complete code that still needs its rejection tests. Parsing and validation of the records below are complete.

## Runtime API

`bloodlust` exports exactly these names. [`tests/public_api.rs`](../tests/public_api.rs) holds the signatures in place.

- `contract`
- `Counting`, `Excess`, `IncompleteReason`, `Limits`, `Run`, `SetupError`, `Usage`, `check`, `prepare_thread`
- `linear::{Abort, Closed, Open, Outcome, Resource, run}`
- `__private::{BudgetGuard, enter_budget}`, hidden and reserved for the macro

`Limits` cannot be empty. `Limits::NONE` means zero requests and zero bytes, not an absent limit. `SetupError` and `IncompleteReason` can gain variants. `Run` and `Excess` cannot.

### Guard and expansion

A contract with a budget expands to this shape. A contract without one gets no guard.

```rust,ignore
fn draw(/* unchanged */) -> Output {
    let guard = ::bloodlust::__private::enter_budget(
        ::bloodlust::Limits::NONE,
        ::core::concat!(::core::module_path!(), "::", "draw"),
    );
    let result: Output = { /* original statements and tail */ };
    result
}
```

| Clause | `Limits` |
|---|---|
| `no_alloc` | `Limits::NONE` |
| `budget(allocations = n)` | `Limits::requests(n)` |
| `budget(bytes = b)` | `Limits::bytes(b)` |
| `budget(allocations = n, bytes = b)` | `Limits::both(n, b)` |

- `guard` and `result` use mixed-site hygiene. The guard has a real name, because `_` would drop it at once.
- The body must be bound to `result`. If the original statements simply follow the guard, a temporary in the tail expression of an edition 2021 function drops after the guard closes. With the binding it drops inside the window in both 2021 and 2024.
- Leave the type off `result` when the return type contains `impl Trait`, which is not allowed on a binding.
- `return` and `?` leave through the guard, so they are measured. Argument evaluation, parameters dropped after the guard and later drops of the returned value are not.
- `enter_budget` refuses to start while the thread is unwinding. A panicking thread in the guard's `Drop` therefore means that the panic began inside the window.
- On a normal exit, `Drop` first closes the window and restores thread state. Only then may it panic. On unwind it restores state and nothing else.
- `BudgetGuard` is neither `Send` nor `Sync`. Forgetting one must stay memory safe, and makes an enclosing scope report `IncompleteReason::CorruptNesting`.
- Resolve the crate name with `proc-macro-crate`. When it answers `Itself`, use `::bloodlust`, because integration tests and examples get that answer too.

Diagnostics start with one of these texts.

```text
bloodlust: contract setup failed in `<path>`: <SetupError>
bloodlust: contract budget exceeded in `<path>`: <detail>
bloodlust: contract accounting incomplete in `<path>`: <IncompleteReason>
```

The driver recognizes the instrumentation by the identity of the selected runtime package and these definition paths. They must stay in `src/meter.rs` itself, not in a submodule.

- `bloodlust::meter::enter_budget`
- `bloodlust::meter::BudgetGuard` and its `Drop` implementation

## Marker attribute, schema 1

The macro emits a marker only when `BLOODLUST_EMIT_MARKERS` is exactly `1` in its process environment. Cargo does not rebuild when that variable changes, so analysis always uses a fresh target and build directory. An ordinary build never contains a marker.

One marker is added to the function. The instrumented body stays the same in both builds.

```text
marker  = "#[bloodlust_check::v1(schema = 1, " effects ", " alloc ")]"
effects = "effects(" [ service { ", " service } ] ")"
service = "fs" | "net" | "stdio" | "clock" | "env" | "process"
alloc   = 'alloc = "unlimited"'
        | 'alloc = "none"'
        | 'alloc = "limited"' [ ", allocations = " u64 ] [ ", bytes = " u64 ]
u64     = unsuffixed decimal integer literal
```

```rust,ignore
#[bloodlust_check::v1(schema = 1, effects(clock), alloc = "unlimited")]
#[bloodlust_check::v1(schema = 1, effects(), alloc = "none")]
#[bloodlust_check::v1(schema = 1, effects(fs, env), alloc = "limited", allocations = 4, bytes = 4096)]
```

The macro writes fields in this order and services in the order of the `service` rule. The driver accepts any order and rejects everything else that differs.

| Rejected | By |
|---|---|
| A second marker on one item, a repeated, missing or unknown field, a suffixed or out-of-range number | Driver, while reading the attribute into `MarkerRecord` |
| Another schema, an unknown or repeated service, an unknown `alloc` kind | `Contract::try_from(MarkerRecord)` |
| `unlimited` or `none` with a number, `limited` without one | `Contract::try_from(MarkerRecord)` |

A rejected marker is a protocol failure with exit status 2, never an absent contract. `budget(allocations = 0, bytes = 0)` stays `limited`. It enforces the same as `no_alloc`, but counts as a different declaration.

The driver registers the `bloodlust_check` tool for units that emit markers. Only markers in the selected target become roots. Markers in dependencies do not, and a marked function is analyzed like any other.

## Checker

### Module boundary

| Path | May name compiler types |
|---|---|
| `checker/src/lib.rs`, `policy.rs`, `graph.rs`, `report.rs`, `command.rs`, `command/` | No |
| `checker/src/bin/cargo-bloodlust.rs` | No |
| `checker/src/bin/bloodlust-driver.rs`, `driver.rs`, `driver/` | Yes |

The driver binary needs the `rustc-driver` feature. Without it the library, the command and their tests build on stable. The pinned build passes `--all-features`.

`bloodlust-driver.rs` loads `driver.rs` through `#[path]`. Rust then looks for child modules next to `driver.rs`, not in `driver/`. Declare them with an explicit path.

```rust,ignore
#[path = "driver/mir.rs"]
mod mir;
```

`command` is an ordinary library module, so `mod cargo;` in `command.rs` finds `command/cargo.rs`.

There is no `rust-toolchain.toml`, because rustup would install that toolchain into the user's own home. Local checks use a private `RUSTUP_HOME`, by default `_scratch/rustup-pin`. Set `BLOODLUST_PIN_HOME` to use another.

### Policy types

| Type | Rule |
|---|---|
| `ServiceSet` | Iterates and serializes as `fs`, `net`, `stdio`, `clock`, `env`, `process`. Input can use any order without repeats |
| `AllocationPolicy` | `Unlimited`, `None` or `Limited(AllocationLimits)`. `AllocationLimits::new` rejects a pair without a limit |
| `AllocationCheckMode` | Derived from the policy. `static-zero-and-runtime` for `None` or any zero limit, `runtime-only` for positive limits, `none` for `Unlimited` |

### Graph input

The driver builds a graph with `GraphBuilder` and calls `graph::analyze`. The analysis returns one `RootReport` per root, in the same order.

1. The driver owns the map from resolved compiler instance to `NodeId`. Call `intern` before walking a body so that recursion finds the node. Labels are for people and can repeat.
2. Describe each node exactly once.
   - `Analyzed` when every reachable operation was visited
   - `Reviewed` when a rule is complete for services **and** allocation
   - `Opaque` when neither holds, with whatever is known and what is missing
3. A rule that covers one dimension is an `Observation` on an `Analyzed` or `Opaque` node. It is never a `Reviewed` leaf.
4. A resolved call is an `Edge`. An unresolved one is an observation of `Fact::Unknown`. When a call is effectful and opaque, record both facts.
5. Stop at 50,000 instances or 250,000 edges, and describe each unexpanded node as `Opaque` with `expansion-cap`.
6. Mark an unsupported root by describing its entry node as `Opaque` with `unsupported-root`.
7. Leave a site empty when the compiler has no position. Never invent one.

`GraphBuilder::finish` rejects undescribed nodes, foreign handles and repeated root paths.

### Diagnostics

| Code | Meaning | Exit status |
|---|---|---|
| `BL101` | The root can use a service it does not declare | 1 |
| `BL102` | The root has a zero limit and can allocate | 1 |
| `BL201` | A relevant call or fact is unresolved | 1 |
| `BL202` | A relevant form is unsupported | 1 |
| `BL301` | An expected root was not found | 2 |
| `BL302` | A root was found that is not in the expectation file | 2 |
| `BL303` | A root has another policy than the reviewed one | 2 |

| Unknown reasons | Code |
|---|---|
| `function-pointer`, `dynamic-dispatch`, `raw-ffi`, `opaque-dependency`, `unresolved-generic`, `unmodeled-intrinsic`, `inlined-call-loss`, `expansion-cap`, `missing-drop-glue` | `BL201` |
| `inline-assembly`, `unsupported-shim`, `coroutine`, `task-spawn`, `tls-init`, `unsupported-operation`, `unsupported-root` | `BL202` |

An unknown has a dimension of `effects`, `allocation` or `both`. One that can affect services always fails the root. One that affects only allocation fails it only under a zero limit. Either way it is listed in `inferred.unknowns`.

### Expectation file, schema 1

[`fixtures/frame-demo/expect.json`](../fixtures/frame-demo/expect.json) is the reference. The file names one package, one target, the exact feature set and at least one root. Paths start with `crate::`. Unknown fields, repeated roots, repeated features and repeated services are errors.

`allocation` is `{"kind": "unlimited"}`, `{"kind": "none"}` or `{"kind": "limited"}` with `allocations`, `bytes` or both.

### Command and driver handshake

The command runs the pinned Cargo once per check, with these variables.

| Variable | Value |
|---|---|
| `CARGO_TARGET_DIR`, `CARGO_BUILD_BUILD_DIR` | Fresh directories for this run |
| `CARGO_INCREMENTAL` | `0` |
| `RUSTC_WRAPPER` | Path of `bloodlust-driver` |
| `BLOODLUST_EMIT_MARKERS` | `1` |
| `BLOODLUST_DRIVER_REQUEST` | Path of the request file |

Both directories must be set. A user's Cargo configuration can name a shared `build-dir` or another `rustc-wrapper`, and environment variables take precedence over both.

The request file is a `DriverRequest`.

```json
{
  "schema": 1,
  "run_id": "5f0c2a9e",
  "report_path": "/run/directory/report.json",
  "package": "frame-demo",
  "target": {"kind": "bin", "name": "frame-demo"},
  "host": "x86_64-unknown-linux-gnu",
  "profile": "release"
}
```

It leaves out features and the compiler commit on purpose. The driver reports what it observed, and the command compares that with the expectation file and the pin.

Cargo passes `--target <host>` explicitly, so units without `--target` are host units and are forwarded unchanged. The driver analyzes the one unit that satisfies all of these.

- It has `--target` equal to `host`
- `CARGO_PRIMARY_PACKAGE` is set and `CARGO_PKG_NAME` equals `package`
- The crate name equals the target name with dashes replaced by underscores
- The crate type matches the target kind

The driver creates `report_path` only after analysis, and fails when it already exists. A second matching unit is therefore an error instead of a silent replacement.

### Driver report, schema 1

[`checker/tests/golden/driver-report-v1.json`](../checker/tests/golden/driver-report-v1.json) is the reference.

| Field | Content |
|---|---|
| `schema`, `rules_version` | Versions that must equal those of the command |
| `run_id`, `package`, `target`, `host`, `profile` | Copied from the request |
| `compiler_commit`, `features` | Observed by the driver |
| `roots[]` | `path`, `declared`, `check_mode`, `inferred`, `rule_hits`, `findings`, `verdict` |
| `roots[].findings[]` | `code`, `violation`, exact number of `sources`, and one to three shortest `witnesses` |
| `assumptions` | Boundaries the result depends on |
| `stats` | `instances`, `edges`, `roots`, `failed_roots` |
| `verdict` | `pass` when every root passes, otherwise `fail` |

A report is rejected when it contradicts itself. Findings must match exactly what the declared and inferred facts imply. Codes, check modes, verdicts and root counts are derived, then compared with the stored values.

A report without roots parses and has the verdict `pass`. Only the comparison with the expectation file, which always has a root, turns it into a failure. Never use a driver report as the result of a check.

### Result file and exit status

`--json` writes a `CheckReport`, and the exit status follows from it.

| `result` | Other fields | Exit status |
|---|---|---|
| `complete` | `schema`, `report` | 0 or 1 by the verdict of `report` |
| `inventory-mismatch` | `schema`, `mismatches` (at least one, each with a `code`), `report` | 2 |
| `tool-failure` | `schema`, `message` | 2 |

A different package, target, feature set, profile, host, run ID or compiler is a `tool-failure`, not an inventory mismatch.

## File ownership

| Part | Files |
|---|---|
| Compiler driver | `checker/src/bin/`, `checker/src/driver.rs`, `checker/src/driver/` |
| Meter | `src/meter.rs`, `src/meter/`, meter tests |
| Contract macro | `bloodlust-macros/src/`, `tests/ui/contract/` |
| Scoped resources | `src/linear.rs`, `tests/linear*`, `tests/ui/linear/` |
| Analysis | `checker/src/{lib,policy,graph,report}.rs`, `checker/tests/golden/` |
| Command | `checker/src/command.rs`, `checker/src/command/`, command tests |
| Shared, one owner at a time | Every `Cargo.toml` and `Cargo.lock`, `src/lib.rs`, `tests/public_api.rs`, `justfile`, this page |

## Reuse and provenance

These are source inspections. The projects were not run. Nothing below is vendored or copied, and the linked revisions are the evidence for each decision.

| Project and source | Finding and decision |
|---|---|
| [Blood](https://github.com/anomalyco/blood/blob/67d5fc5544d606ba549f95094c9b3bbce744d7a6/LICENSE) and [Bloodshot](https://github.com/anomalyco/bloodshot/blob/d3585dc2473cb2bb86b89c405bec1aa82001fc01/LICENSE), MIT | Use the behavior and examples above as requirements. Build original Rust fixtures. No runtime or FFI dependency. |
| Candor, [manifest](https://github.com/tombaldwin/candor-rust/blob/1df5d579dd6a324631b39c7147cdda6e198357c2/Cargo.toml#L1-L30), MIT OR Apache-2.0 | The [stable collector](https://github.com/tombaldwin/candor-rust/blob/1df5d579dd6a324631b39c7147cdda6e198357c2/crates/candor-scan/src/collector.rs#L184-L240) reasons about source and dispatch. The [Dylint pass](https://github.com/tombaldwin/candor-rust/blob/1df5d579dd6a324631b39c7147cdda6e198357c2/src/lib.rs#L129-L219) and [shared propagation](https://github.com/tombaldwin/candor-rust/blob/1df5d579dd6a324631b39c7147cdda6e198357c2/crates/candor-classify/src/propagate.rs) distinguish effect and uncertainty facts. Use its classification cases for comparison. Its broad path taxonomy, report format and source inference are a poor fit for a small instance graph with destructor edges. Do not treat an unrecognized path as harmless. |
| Stillpath, [Apache-2.0](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/LICENSE), [pin](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/rust-toolchain.toml) | Closest design. Its [driver](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/main.rs#L68-L128) encodes dependency MIR, its [walker](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/mir_walk.rs#L900-L978) resolves instances and drops, and its [search](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/analysis.rs#L609-L770) tracks witnesses and unknowns. Reuse the approach and pin. The [unpublished binary](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/Cargo.toml) has [alloc, panic and block rules](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/builtin.rs#L8-L41). Adding I/O, clocks and our evidence contract would require changing its internals. Build one focused driver. Do not fork an entire compiler tool or run two analyzers. |
| [Sovereign SDK lint](https://github.com/Sovereign-Labs/sdk-lints/blob/a15729d955b11dda1e088789da1f6bf9e34143a3/src/lib.rs#L48-L105) | Looks for optimized MIR drops and nested marked fields outside cleanup blocks. A forgotten value need not have a drop. [Manifest](https://github.com/Sovereign-Labs/sdk-lints/blob/a15729d955b11dda1e088789da1f6bf9e34143a3/Cargo.toml) has an SSH test dependency. Its public endpoint returned 404. No license declaration in the manifest or license file in the [tree](https://github.com/Sovereign-Labs/sdk-lints/tree/a15729d955b11dda1e088789da1f6bf9e34143a3). No permission to reuse code confirmed. Do not copy it. |
| [Humpty Dumpty source](https://github.com/Manishearth/humpty_dumpty/blob/4dbef10a38424eb85c79843a3666ee096c043078/src/lib.rs#L1-L58), [MPL-2.0 manifest](https://github.com/Manishearth/humpty_dumpty/blob/4dbef10a38424eb85c79843a3666ee096c043078/Cargo.toml) | Historical compiler plugin with a block visitor and removed plugin features. No port. |
| [linear_type 0.8.0](https://docs.rs/crate/linear_type/0.8.0/source/src/lib.rs#343) and [drop_bomb 0.1.6](https://docs.rs/crate/drop_bomb/0.1.6/source/src/lib.rs#110), both MIT OR Apache-2.0 in the published manifests | An armed drop can panic. Both account for an already panicking thread. Forgetting a value skips the destructor. A debug bomb can disappear in release. Neither forces a specific terminal choice. Skip both. |
| [generativity 1.2.1](https://docs.rs/crate/generativity/1.2.1/source/src/lib.rs), MIT OR Apache-2.0 | Its invariant lifetime representation explains how to separate scopes. A higher-ranked closure provides the fresh lifetime here. Use standard `PhantomData` directly. No unsafe lifetime construction or dependency needed. |
| [allocation-counter 0.8.1](https://docs.rs/crate/allocation-counter/0.8.1/source/src/allocator.rs) and [measure](https://docs.rs/crate/allocation-counter/0.8.1/source/src/lib.rs#156), MIT/Apache-2.0 | Installs a global System wrapper and uses a fixed thread-local stack. The pop follows the user closure. Our user chooses the allocator and must recover after unwind. |
| [assert_no_alloc 1.1.2](https://docs.rs/crate/assert_no_alloc/1.1.2/source/src/lib.rs), BSD-1-Clause, and [stats_alloc 0.1.10](https://docs.rs/crate/stats_alloc/0.1.10/source/src/lib.rs), MIT | The former has a System wrapper and release-disable option. The latter wraps an allocator with shared atomic counts. Neither provides our thread-local nested limits and release behavior. Implement only the accounting adapter, delegate storage to the chosen allocator. |
| [Cackle 0.2.0](https://docs.rs/crate/cackle/0.2.0/source/src/checker.rs), MIT OR Apache-2.0 | Its symbol graph and package API permissions can complement an application policy. They do not express a per-frame contract. Keep it independent. |

The published archives were checked for the versioned Rust packages. The `linear_type` archive declares its license in Cargo metadata but contains no license text. Before importing any code, check the exact grant and keep the required notices.
