# Architecture

Bloodlust is a stable library with an attribute macro, and a separate command that checks contracts with a pinned compiler. They live in separate Cargo workspaces.

| Workspace | Toolchain | Contents |
|---|---|---|
| `/` | Current stable | `bloodlust` runtime and the `bloodlust-macros` attribute |
| `checker/` | Exact nightly in [`toolchain-pin.json`](../checker/toolchain-pin.json) | `cargo-bloodlust` command and `bloodlust-driver` compiler driver |
| `fixtures/` | Current stable, and the pin during a check | Independent consumers with their own lockfile |
| `measure/` | Current stable | Overhead measurements behind [Performance](performance.md) |

The root workspace excludes the others. What a user of the library builds never contains a compiler crate or a checker dependency, and `just stable` fails when that changes. The packages of `/` and `checker/` are published under Apache-2.0. The packages of `fixtures/` and `measure/` cannot be published, and `just stable` enforces that split.

The formats below are contracts between the parts. A change to one has to reach every part that it names in the same commit. Raise its schema version when old data would be misread.

## From source to verdict

1. `#[contract]` checks its own syntax. It asks the library for a budget guard when there is a budget, and a marker when the checker asks for one.
2. `cargo bloodlust check` verifies the pinned compiler and builds the selected target with the driver as compiler wrapper.
3. The driver passes MIR flags to every target crate. In the selected crate it finds the markers and builds a graph of everything that they can reach.
4. The analysis moves services, allocation and unknowns from callees to callers, and compares each contract with the result.
5. The command matches the report with this run and with the reviewed expectation file, then sets the exit status.

An ordinary stable build stops after the first step. The body that the checker analyzes has the same instrumentation as the one that runs.

## Runtime API

`bloodlust` exports exactly these names. [`tests/public_api.rs`](../tests/public_api.rs) holds the signatures in place.

- `contract`
- `Counting`, `Excess`, `IncompleteReason`, `Limits`, `Run`, `SetupError`, `Usage`, `check`, `prepare_thread`
- `CollectResult`, `Rejected`, `Scratch`, `ScratchFull`, `ScratchVecExt`
- `linear::{Abort, Closed, Open, Outcome, Resource, run}`
- `__private::{BudgetGuard, enter_budget, guard}`, hidden and reserved for the macro

`Limits` cannot be empty. `Limits::NONE` means zero requests and zero bytes, not an absent limit. `SetupError` and `IncompleteReason` can gain variants. `Run` and `Excess` cannot.

### Features

| Feature | Modules and names |
|---|---|
| `contract` | `contract`, and the dependency on `bloodlust-macros` |
| `budget` | `meter` with everything it exports, and the guard of a contract |
| `linear` | `linear` |
| `scratch` | `scratch` with everything it exports |

A new capability gets its own feature, which is on by default. `just features` fails when the default is not everything.

A limit must never be accepted without its guard, whatever features the crates of a build turn on. Therefore only the library decides. `bloodlust-macros` has no features and always writes a call of `__private::guard!`. With `budget`, that macro opens the window. Without it, it is a compile error at the clause that names the missing feature. The library that answers is the one that the program calls, also when Cargo builds it a second time with other features for a build script. A new clause that needs a feature follows the same pattern.

[`tests/features.rs`](../tests/features.rs) builds each case. During a check, a missing feature is the same compile error, so the command ends with status 2 and judges nothing.

### Guard and expansion

A contract with a budget expands to this shape. A contract without one gets the first statement and no guard.

```rust,ignore
fn draw(/* unchanged */) -> Output {
    #[cfg(any())]
    const _: &str = "bloodlust contract";
    let __bloodlust_guard = ::bloodlust::__private::guard!(
        NONE,
        ::core::concat!(::core::module_path!(), "::", "draw")
    );
    let __bloodlust_result: Output = { /* original statements and tail */ };
    #[allow(unreachable_code)]
    __bloodlust_result
}
```

`guard!` calls `enter_budget` with the constructor of `Limits` that it was given.

| Clause | `Limits` |
|---|---|
| `no_alloc` | `Limits::NONE` |
| `budget(allocations = n)` | `Limits::requests(n)` |
| `budget(bytes = b)` | `Limits::bytes(b)` |
| `budget(allocations = n, bytes = b)` | `Limits::both(n, b)` |

- The first statement tells a second contract that the function already has one. Attributes are expanded one after the other, and a macro cannot resolve the name under which another one was imported. The compiler removes the statement before it resolves names, runs lints or generates code, and it declares no name.
- Both names use mixed-site hygiene, so the body cannot see them. The guard has a real name, because `_` would drop it at once.
- Inner attributes of the body, such as `#![allow(...)]`, move in front of these statements. The rest of the body is passed on without being parsed.
- The body must be bound to a local. If the original statements simply follow the guard, a temporary in the tail expression of an edition 2021 function drops after the guard closes. With the binding it drops inside the window in both 2021 and 2024.
- The binding has no type when the return type contains `impl Trait`, which is not allowed there, or a type macro, which can expand to it.
- A body that never returns makes the generated tail unreachable. `#[allow(unreachable_code)]` covers that tail only, so the compiler does not blame the user for it. The body keeps its own warnings.
- `return` and `?` leave through the guard, so they are measured. Argument evaluation, parameters dropped after the guard and later drops of the returned value are not.
- `enter_budget` refuses to start while the thread is unwinding. A panicking thread in the guard's `Drop` therefore means that the panic began inside the window.
- On a normal exit, `Drop` first closes the window and restores thread state. Only then may it panic. On unwind it restores state and nothing else.
- `BudgetGuard` is neither `Send` nor `Sync`. Forgetting one must stay memory safe, and makes an enclosing scope report `IncompleteReason::CorruptNesting`.
- `proc-macro-crate` finds the name that the user gave to the crate. When it answers `Itself`, the macro uses `::bloodlust`, because integration tests and examples get that answer too.

Diagnostics start with one of these texts.

```text
bloodlust: contract setup failed in `<path>`: <SetupError>
bloodlust: contract budget exceeded in `<path>`: <detail>
bloodlust: contract accounting incomplete in `<path>`: <IncompleteReason>
```

The driver recognizes the instrumentation by the identity of the selected runtime package and these definition paths. They must stay in `src/meter.rs` itself, not in a submodule.

- `bloodlust::meter::enter_budget`
- `bloodlust::meter::BudgetGuard` and its `Drop` implementation

### Meter

`Counting<A>` wraps any `GlobalAlloc`. It records one request, then forwards the call once with unchanged arguments. Recording never allocates, locks, formats or unwinds, and memory safety never depends on it.

The state of a thread is a constant thread local without a destructor.

```text
Unprepared -> Probing -> Ready -> Measuring -> Ready
     ^           |
     +-- failed -+
```

- `prepare_thread` sends one request of an unusual size through the global allocator. The thread is ready only when this copy of the crate saw exactly that request, exactly once. A missing wrapper, a second wrapper and another copy of the crate all fail.
- The outermost scope starts at zero. An inner scope takes a snapshot, so a request is stored once and counts for every enclosing scope.
- An overflow, a lost thread local or a scope that closes out of order replaces the totals with a reason. The reason stays until the outermost scope closes, and nothing can compare it with a limit.
- `check` returns the value of the body in every case. The guard of a contract panics instead.

What a budget covers is listed in [Rules and limits](rules-and-limits.md#what-a-budget-measures).

### Scoped resources

`linear::run` creates one `Open` handle and passes it to a closure that has to return a `Closed` receipt.

- The closure must accept any lifetime `'id`. Both handles are invariant in it, so a receipt never fits another scope, not even one of the same resource type.
- `finish` and `abort` consume the handle and are the only source of a receipt. They run the adapter first and build the receipt from its result.
- Neither handle can be copied, constructed, sent to another thread or taken out of its scope.
- An abort stores its cause next to the result of the cleanup, so neither error hides the other.

The module contains no unsafe code and no panicking destructor. [`tests/linear_ui.rs`](../tests/linear_ui.rs) compiles every way out of a scope without a receipt, such as a discard, `forget`, a bare `?`, a second finish or the receipt of another scope. It requires the exact error for each one. Every rejected program has a sibling with the same setup that must compile. [`tests/linear.rs`](../tests/linear.rs) covers what valid scopes do at run time, including unwinding.

## Marker attribute, schema 1

The macro emits a marker only when `BLOODLUST_EMIT_MARKERS` is exactly `1` in its process environment. Cargo does not rebuild when that variable changes, so analysis always uses a fresh target and build directory. An ordinary build never contains a marker.

The driver sets the variable, together with the flags that register the `bloodlust_check` tool. It does so for target units only, and removes the variable from every other unit. So a contract in a crate that a build script or a procedural macro uses compiles without a marker, also when the same crate is a dependency of the target. The command removes the variable before it starts Cargo, so a value of the caller has no influence.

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

Only markers in the selected target become roots. Markers in dependencies do not, and a marked function is analyzed like any other.

## Checker

### Module boundary

| Path | May name compiler types |
|---|---|
| `checker/src/lib.rs`, `policy.rs`, `graph.rs`, `report.rs`, `command.rs`, `command/` | No |
| `checker/src/bin/cargo-bloodlust.rs` | No |
| `checker/src/bin/bloodlust-driver.rs`, `driver.rs`, `driver/` | Yes |

The driver binary needs the `rustc-driver` feature. Without it the library, the command and their tests build on stable. A build with the pinned compiler passes `--all-features`.

`bloodlust-driver.rs` loads `driver.rs` through `#[path]`. Rust then looks for child modules next to `driver.rs`, not in `driver/`. Each one is declared with an explicit path.

```rust,ignore
#[path = "driver/mir.rs"]
mod mir;
```

`command` is an ordinary library module, so `mod cargo;` in `command.rs` finds `command/cargo.rs`.

There is no `rust-toolchain.toml`, because rustup would install that toolchain into the user's own home. The recipes use a private `RUSTUP_HOME`, by default `_scratch/rustup-pin`. Set `BLOODLUST_PIN_HOME` to use another. [Pin upgrade](pin-upgrade.md) describes how to move to another compiler.

### Policy types

| Type | Rule |
|---|---|
| `ServiceSet` | Iterates and serializes as `fs`, `net`, `stdio`, `clock`, `env`, `process`. Input can use any order without repeats |
| `AllocationPolicy` | `Unlimited`, `None` or `Limited(AllocationLimits)`. `AllocationLimits::new` rejects a pair without a limit |
| `AllocationCheckMode` | Derived from the policy. `static-zero-and-runtime` for `None` or any zero limit, `runtime-only` for positive limits, `none` for `Unlimited` |

### Driver

Cargo starts the driver instead of `rustc`. The driver treats an invocation in one of three ways.

| Invocation | Treatment |
|---|---|
| Version and print probes, and host units such as build scripts, procedural macros and their dependencies | Forwarded unchanged, without markers |
| Every other target unit | Forwarded with additional flags and the request for markers |
| The [selected unit](#command-and-driver-handshake) | Compiled inside the driver with the same flags and request, then analyzed |

The flags are `-Zalways-encode-mir`, `-Zmir-opt-level=0` and `-Zinline-mir=no`, so that every dependency carries the bodies of its functions. The driver also registers the `bloodlust_check` tool and stamps each crate with the name of its Cargo package. The stamp identifies the runtime. A crate or module that is merely called `bloodlust` gets no exemption.

After the compiler has checked the crate without errors, the driver does this.

1. It collects the markers of all local items, used or not. The path of a root comes from its definition, so an alias or a re-export has no influence.
2. It starts a generic root with its own parameters in the compiler's post-analysis environment. An instance that still has parameters is keyed by both the instance and its root. A closed instance can be shared. Repeated instances are expanded once.
3. It visits every block that control flow can reach, without judging a condition. Unwinding paths are included and labeled. Every kind of statement, value and call is matched by name, so a new compiler with a new kind breaks the build.
4. It resolves calls, trait methods, closures and destructors. It records work that belongs to the caller separately. Every other unresolved operation becomes an unknown with a reason.
5. It asks the [rules](rules-and-limits.md#rules) before it enters a body. A complete rule ends the walk there. A partial rule adds its facts, and the body is visited as well.

Library functions that were merged into their callers before the toolchain was shipped are recovered from the debug scopes of the body. When a complete rule covers such a function, its merged code is not visited a second time.

The caller boundary comes from the explicit clauses of the root and its enclosing implementation, including supertraits of those clauses. The driver matches the complete trait reference after substitution, normalization and lifetime erasure. A selected body is followed even when it is a default method. An unresolved specialization cannot cross this boundary.

At each step in a chain of projections such as `C::Instant`, the driver traces its owner to a written bound on a type parameter or one of its supertraits. The compiler must select that owner from the caller's bounds. The driver then matches the call against the bounds on the projected type. This includes the anonymous associated type of a method returning `impl Trait`. When the root repeats an associated type's own bound, the compiler can report two candidates. Both declarations must match in this case.

When the caller selects a method, the driver still checks its arguments. It follows the destructors of values taken by the method, the destructors of callback results and the implementations available through bounds on the method and its enclosing trait. It follows supertraits and bounds on associated types until it has seen each interface. A growing chain that reaches the depth or size limit yields `handed-over`. Parameters of callback methods and generic associated types get separate indices so they cannot use an unrelated bound of the root.

For example, `Extend::extend` accepts an `IntoIterator`. Its `IntoIter` type implements `Iterator`. A mapper can run when the recipient calls `next`, even if `into_iter` just returns its argument. On the pinned standard library, slice iterators and chains of `map` over them use the same stored operations for stepping, folding and unchecked access. For primitive items or references to them at every step, the driver follows `next` and drop. The other operations come from the recipient. This rule checks the compiler's iterator trait and the definitions in the sysroot. It does not cover user implementations of `Iterator`.

A function pointer or trait object created in a generic function or its helpers can reach caller code inside another value. The driver follows the function or the methods available through the object's vtable at the coercion. Closed helpers reached from generic definitions are therefore kept separate from the same helpers reached from concrete roots.

For constant operands the driver follows pointers in the evaluated allocations, including other statics and the method and drop entries of vtables. It visits each allocation once per operand, so cycles terminate. For a mutable static it checks the initializer and also reports `handed-over` if the value can hold code. When evaluation depends on a parameter, the driver checks whether the type can hold code by walking its fields. This leaves ordinary data such as `Option<usize>` outside the callback check.

For a composite type that still has parameters, the driver builds drop glue in the same root environment. This exposes the wrapper's own destructor, field drops and cleanup paths. Caller drops cover only type parameters and their caller-supplied projections that may need destruction.

A rule describes an operation on the heap. Before one applies, the driver reads the bounds of the definition and takes the type arguments of all parameters bound by `core::alloc::Allocator`. The rule only applies when each of them is `Global` or `System` of the standard library. For any other allocator the lookup returns no rule, and the walk follows the body into the methods of that allocator. An entry in the inventory cannot opt out of this question.

### Graph

The driver builds a graph with `GraphBuilder` and calls `graph::analyze`, which returns one `RootReport` per root in the same order.

| Node | Meaning |
|---|---|
| `Analyzed` | Every reachable operation was visited |
| `Reviewed` | A rule is complete for services **and** allocation |
| `Opaque` | Neither holds. The node has whatever is known and what is missing |

- A resolved call is an edge. An unresolved one is an observation of `Fact::Unknown`. A function pointer that is a compile-time constant is resolved. A call that is effectful and opaque has both facts.
- A rule that covers one dimension adds observations to an `Analyzed` or `Opaque` node. It never makes a `Reviewed` one.
- The walk stops at 50,000 instances or 250,000 edges. Each node that was not expanded is `Opaque` with `expansion-cap`, so its roots fail.
- An unsupported root is an `Opaque` node with `unsupported-root`.
- A site is empty when the compiler has no position for it.

`GraphBuilder::finish` rejects nodes without a description, foreign handles and repeated root paths.

The analysis adds the facts of each callee to its callers until nothing changes. Facts are only ever added, so a cycle ends too. It then subtracts the declared services, and judges allocation only under a limit of zero. A breadth-first search from the root gives a shortest path to each of the nearest sources. The number of sources is exact, although at most three paths are stored.

`Fact::MayExhaust` marks a call that ends the program when an allocator has no storage left. It is searched in the same way, but reported as `exhaustion` instead of a finding.

[`checker/tests/graph_analysis.rs`](../checker/tests/graph_analysis.rs) compares verdicts and paths with a second, independent implementation.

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
| `function-pointer`, `dynamic-dispatch`, `raw-ffi`, `opaque-dependency`, `unresolved-generic`, `handed-over`, `unmodeled-intrinsic`, `inlined-call-loss`, `expansion-cap`, `missing-drop-glue` | `BL201` |
| `inline-assembly`, `unsupported-shim`, `coroutine`, `task-spawn`, `tls-init`, `unsupported-operation`, `unsupported-root` | `BL202` |

An unknown has a dimension of `effects`, `allocation` or `both`. One that can affect services always fails the root. One that affects only allocation fails it only under a zero limit. Either way it is listed in `inferred.unknowns`.

### Expectation file, schema 1

[`fixtures/frame-demo/expect.json`](../fixtures/frame-demo/expect.json) is the reference. The file names one package, one target, the exact feature set and at least one root. Paths start with `crate::`. Unknown fields, repeated roots, repeated features and repeated services are errors.

[`clock-control`](../fixtures/clock-control/expect.json) shows generic paths. The final name includes its own type and const parameters in order, such as `borrowed<C, const N>`. An anonymous argument has a parameter index such as `impl#0`. Lifetimes are erased. An implementation contributes its compiler number and target, for example `{impl#1 <dispatch::Offset<C, N> as Clock>}`. A closing brace inside the target is escaped as `%7D`. Reordering implementations can change their numbers. Review the new paths with `inventory`.

`allocation` is `{"kind": "unlimited"}`, `{"kind": "none"}` or `{"kind": "limited"}` with `allocations`, `bytes` or both.

### Command and driver handshake

The command runs the pinned Cargo once per check. It sets these variables, whatever the caller has in the environment.

| Variable | Value |
|---|---|
| `RUSTC`, `CARGO` | Absolute paths of the verified compiler and its Cargo |
| `SYSROOT` | Sysroot of that compiler |
| `LD_LIBRARY_PATH` | `lib` in that sysroot, in front of an inherited value. The driver finds the compiler libraries there |
| `RUSTUP_AUTO_INSTALL` | `0` |
| `RUSTC_WRAPPER`, `CARGO_BUILD_RUSTC_WRAPPER` | Path of `bloodlust-driver` |
| `RUSTC_WORKSPACE_WRAPPER` | Empty |
| `CARGO_TARGET_DIR`, `CARGO_BUILD_BUILD_DIR` | New directories of this run |
| `CARGO_INCREMENTAL` | `0` |
| `BLOODLUST_EMIT_MARKERS` | Removed. The [driver](#marker-attribute-schema-1) sets it for each target unit |
| `BLOODLUST_DRIVER_REQUEST` | Path of the request file |

It also passes `--config build.rustc-workspace-wrapper=""` to Cargo, because an empty variable does not remove a wrapper that a configuration file names.

Existing wrappers and flags are handled by where they come from.

| Source | Behavior |
|---|---|
| Wrapper in the environment: `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` and their `CARGO_BUILD_` forms | Refused with status 2. The caller asked for it in this command, and two wrappers cannot both run |
| Flags in the environment: `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS` and `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` | Refused with status 2, because they could undo the MIR flags |
| Wrapper, `target-dir` or `build-dir` in a Cargo configuration file | Replaced for this run. Such a file is often a setting of the whole machine, for example a compiler cache |
| `rustflags` in a Cargo configuration file | Kept, because they can select which code is compiled |

An empty variable counts as absent. The [command reference](cli.md#environment-and-cargo-configuration) lists what this means for a user.

The request file is a `DriverRequest`.

```json
{
  "schema": 3,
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

### Driver report, schema 3

[`checker/tests/golden/driver-report-v3.json`](../checker/tests/golden/driver-report-v3.json) is the reference.

| Field | Content |
|---|---|
| `schema`, `rules_version` | Versions that must equal those of the command |
| `run_id`, `package`, `target`, `host`, `profile` | Copied from the request |
| `compiler_commit`, `features` | Observed by the driver |
| `roots[]` | `path`, `declared`, `check_mode`, `scope`, `inferred`, `rule_hits`, `findings`, `exhaustion`, `verdict` |
| `roots[].scope` | `{"kind":"concrete"}` or `{"kind":"generic","through_caller":[{"call":"<C as Clock>::tick"},{"drop":"C"}]}`. The latter lists the distinct operations excluded from the static check. The run-time budget includes them when they run inside the guard |
| `roots[].findings[]` | `code`, `violation`, exact number of `sources`, and one to three shortest `witnesses` |
| `roots[].exhaustion` | `null`, or the `sources` and `witnesses` of calls that end the program when storage runs out. It has no influence on the verdict |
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

## Where to find each part

| Part | Files |
|---|---|
| Meter | `src/meter.rs`, `src/meter/`, `tests/meter*` |
| Scratch storage | `src/scratch.rs`, `src/scratch/`, `tests/scratch*`, `tests/ui/scratch/`, `examples/scratch_intersection.rs` |
| Scoped resources | `src/linear.rs`, `tests/linear*`, `tests/ui/linear/` |
| Contract macro | `bloodlust-macros/src/`, `tests/contract_ui.rs`, `tests/ui/contract/` |
| Compiler driver and rules | `checker/src/driver.rs`, `checker/src/driver/` |
| Analysis and formats | `checker/src/{policy,graph,report}.rs`, `checker/tests/graph_analysis.rs`, `checker/tests/golden/` |
| Command | `checker/src/command.rs`, `checker/src/command/`, `checker/tests/command_protocol.rs` |
| Consumers and their expected results | [`fixtures/`](../fixtures/README.md), `checker/tests/e2e_matrix.rs`, `checker/tests/e2e_matrix/` |

## Related projects

No code, rule table or test of these projects is copied or vendored. The links point to the revisions that were read. The projects were not run.

| Project | License | Relation |
|---|---|---|
| [Blood](https://github.com/anomalyco/blood/blob/67d5fc5544d606ba549f95094c9b3bbce744d7a6/LICENSE) and [Bloodshot](https://github.com/anomalyco/bloodshot/blob/d3585dc2473cb2bb86b89c405bec1aa82001fc01/LICENSE) | MIT | The language and the renderer whose services, budgets and linear types inspired this crate. The mechanisms here are different |
| [Stillpath](https://github.com/akamoyoo/stillpath/tree/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410) | [Apache-2.0](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/LICENSE) | Closest design. It also [encodes dependency MIR](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/main.rs#L68-L128), [resolves instances and drops](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/mir_walk.rs#L900-L978) and [searches for witnesses](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/analysis.rs#L609-L770). It checks allocation, panics and blocking, not services. Bloodlust pins the same compiler |
| [Candor](https://github.com/tombaldwin/candor-rust/tree/1df5d579dd6a324631b39c7147cdda6e198357c2) | [MIT OR Apache-2.0](https://github.com/tombaldwin/candor-rust/blob/1df5d579dd6a324631b39c7147cdda6e198357c2/Cargo.toml#L1-L30) | Also separates effects from uncertainty. It [infers them from source](https://github.com/tombaldwin/candor-rust/blob/1df5d579dd6a324631b39c7147cdda6e198357c2/crates/candor-scan/src/collector.rs#L184-L240) with a broader set of effects |
| [Cackle 0.2.0](https://docs.rs/crate/cackle/0.2.0/source/src/checker.rs) | MIT OR Apache-2.0 | Permissions for whole packages, taken from symbols. It complements contracts for single functions |
| [Sovereign SDK lints](https://github.com/Sovereign-Labs/sdk-lints/blob/a15729d955b11dda1e088789da1f6bf9e34143a3/src/lib.rs#L48-L105) | None found | Reports drops of marked types. A forgotten value has no drop to report, so Bloodlust requires a receipt instead |
| [Humpty Dumpty](https://github.com/Manishearth/humpty_dumpty/blob/4dbef10a38424eb85c79843a3666ee096c043078/src/lib.rs#L1-L58) | [MPL-2.0](https://github.com/Manishearth/humpty_dumpty/blob/4dbef10a38424eb85c79843a3666ee096c043078/Cargo.toml) | Early compiler plugin for linear types, built on compiler features that no longer exist |
| [linear_type 0.8.0](https://docs.rs/crate/linear_type/0.8.0/source/src/lib.rs#343) and [drop_bomb 0.1.6](https://docs.rs/crate/drop_bomb/0.1.6/source/src/lib.rs#110) | MIT OR Apache-2.0 | Panic when a value is dropped too early. Forgetting the value avoids the panic, and the compiler reports neither |
| [generativity 1.2.1](https://docs.rs/crate/generativity/1.2.1/source/src/lib.rs) | MIT OR Apache-2.0 | Unique lifetimes as a library. `linear::run` gets one from its closure and needs no unsafe code |
| [allocation-counter 0.8.1](https://docs.rs/crate/allocation-counter/0.8.1/source/src/allocator.rs) | MIT/Apache-2.0 | Counts per thread in front of the system allocator. `Counting` wraps the allocator that the application chose, and restores its state after a panic |
| [assert_no_alloc 1.1.2](https://docs.rs/crate/assert_no_alloc/1.1.2/source/src/lib.rs) and [stats_alloc 0.1.10](https://docs.rs/crate/stats_alloc/0.1.10/source/src/lib.rs) | BSD-1-Clause and MIT | The first can be switched off in release builds. The second counts for all threads together |

[Rules and limits](rules-and-limits.md#dependencies-and-licenses) lists the crates that Bloodlust does depend on.
