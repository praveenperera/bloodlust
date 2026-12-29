# Architecture

Bloodlust is a stable library with an attribute macro, and a separate command that checks contracts through the private interfaces of a reviewed stable release. They live in separate Cargo workspaces.

| Workspace | Toolchain | Contents |
|---|---|---|
| `/` | Current stable | `bloodlust` runtime and the `bloodlust-macros` attribute |
| `checker/` | Exact stable release in [`toolchain-pin.json`](../checker/toolchain-pin.json) | `cargo-bloodlust` command and `bloodlust-driver` compiler driver |
| `fixtures/` | Current stable, and the pin during a check | Independent consumers with their own lockfile |
| `measure/` | Current stable | Overhead measurements behind [Performance](performance.md) |

The root workspace excludes the others. What a user of the library builds never contains a compiler crate or a checker dependency, and `just stable` fails when that changes. The packages of `/` and `checker/` are published under Apache-2.0. The packages of `fixtures/` and `measure/` cannot be published, and `just stable` enforces that split.

The formats below are contracts between the parts. A change to one has to reach every part that it names in the same commit. Raise its schema version when old data would be misread.

## From source to verdict

1. `#[contract]` checks its own syntax. It asks the library for a budget guard when there is a run-time heap limit, and a marker when the checker asks for one.
2. `cargo bloodlust check` verifies the project compiler and checks the selected targets with the driver as compiler wrapper.
3. The driver applies MIR settings to every target crate. In each selected crate it finds the markers and builds a graph of everything that they can reach.
4. The analysis moves services, allocation and unknowns from callees to callers, and compares each contract with the result. [What is proven about the checker](verification.md#the-checker) covers this step.
5. The command matches the report with this run and with the reviewed expectation file, then sets the exit status.

An ordinary stable build stops after the first step. The body that the checker analyzes has the same instrumentation as the one that runs.

In [automatic mode](cli.md#automatic-checks), Cargo uses a project-specific workspace wrapper. Only a metadata check of the selected library or binary triggers a separate analysis. The analysis disables the workspace wrapper and uses the same driver and verified dependency cache as an explicit check. The driver then compiles the ordinary unit with its original options. A callback checks the enabled features and converts witness positions back to compiler spans. The report path is a tracked compiler input. The wrapper deletes that report after compilation so even a previous pass requires another check. Each enable creates a new wrapper path to separate the first check from any older Cargo artifacts.

The wrapper compares the source path with the selected Cargo target. It follows the dependency fingerprints beside the compiler inputs and the analyzed artifact. For each reachable unit it compares the package, target, path, enabled features and dependency edges, including the host tools. Missing or ambiguous records fail the check. The nested Cargo starts without the calling unit’s package, target, primary status or build script output directory.

## Runtime API

`bloodlust` exports exactly these names. [`tests/public_api.rs`](../tests/public_api.rs) holds the signatures in place.

- `contract`
- `Counting`, `Excess`, `IncompleteReason`, `Limits`, `Run`, `SetupError`, `Usage`, `check`, `prepare_counting`
- `CollectResult`, `Rejected`, `Scratch`, `ScratchFull`, `ScratchVecExt`
- `Steps`, `StepsExhausted`
- `linear::{Abort, Closed, Open, Outcome, Resource, run}`
- `linear::{Disconnected, Duty, Queue, Receiver, Sender, Unfinished, drain, finish_writer, try_drain}`
- `__private::{BudgetGuard, enter_budget, guard}`, hidden and reserved for the macro

`Limits` cannot be empty. `Limits::NONE` means zero requests and zero bytes, not an absent limit. `SetupError` and `IncompleteReason` can gain variants. `Run` and `Excess` cannot.

### Features

| Feature | Modules and names |
|---|---|
| `contract` | `contract`, and the dependency on `bloodlust-macros` |
| `budget` | `meter` with everything it exports, and the guard of a contract |
| `linear` | `linear` |
| `scratch` | `scratch` with everything it exports |
| `steps` | `steps` with `Steps` and `StepsExhausted` |

A new capability gets its own feature, which is on by default. `just features` fails when the default is not everything.

For a limit with `runtime`, `bloodlust-macros` always writes a call of `__private::guard!`. With `budget`, that macro opens the window. Without it, it is a compile error at the clause that names the missing feature. The library that answers is the one that the program calls, also when Cargo builds it a second time with other features for a build script. A new clause that needs a feature follows the same pattern.

[`tests/features.rs`](../tests/features.rs) builds each case. During a check, a missing feature is the same compile error, so the command ends with status 2 and judges nothing.

### Guard and expansion

For [conditions](rules-and-limits.md#conditions), the macro parses each expression once. It saves the named scalars and slice lengths before the body and checks the input. For `ensures`, a closure with the declared return type captures every normal exit. An owned argument with a destructor could have some of its fields moved into that closure and change their drop order. This is why the macro accepts only primitive scalars and references as arguments with `ensures`. A type bound checks that the result is `Copy`.

The emitted code binds each scalar to a primitive type from a local import of the standard library. A user type with the same spelling fails that assignment before it can supply an operator. Conversions name both primitive types and the standard `From` trait. Slice lengths use the slice type directly. Tag checks match standard variants by value. Checked integer operations leave the whole expression with `false` on failure. The optional input helper uses the same generated expression. No guard gives the compiler an unchecked assumption.

A contract with a `runtime` limit expands to this shape. Any other contract without conditions gets only the first, disabled statement. The compiler removes it and leaves the original body. Such a contract needs no path to the runtime, so it works through a re-export of the attribute. [`tests/static_contracts.rs`](../tests/static_contracts.rs) compiles one program with and without these contracts and requires identical assembly, with and without optimization.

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
| `no_alloc(runtime)` | `Limits::NONE` |
| `budget(allocations = n, runtime)` | `Limits::requests(n)` |
| `budget(bytes = b, runtime)` | `Limits::bytes(b)` |
| `budget(allocations = n, bytes = b, runtime)` | `Limits::both(n, b)` |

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

- `prepare_counting` sends one request of an unusual size through the global allocator. The thread is ready only when this copy of the crate saw exactly that request, exactly once. A missing wrapper, a second wrapper and another copy of the crate all fail.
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

This protocol needs no unsafe code and no panicking destructor. [`tests/linear_ui.rs`](../tests/linear_ui.rs) compiles every way out of a scope without a receipt, such as a discard, `forget`, a bare `?`, a second finish or the receipt of another scope. It requires the exact error for each one. Every rejected program has a sibling with the same setup that must compile. [`tests/linear.rs`](../tests/linear.rs) covers what valid scopes do at run time, including unwinding.

### Obligations

`linear::Duty` is the part that travels, described in [Values that must be finished](obligations.md).

- `bloodlust::linear::duty::Duty` has the only destructor that notices a lost obligation, and it is not generic. A value is dropped too early exactly when that destructor runs. Every other type in the module gets the property from a duty inside its values
- `drain`, `try_drain` and `Queue` contain no normal path on which they drop a value of the user. `drain` therefore frees the emptied vector as a `Vec<MaybeUninit<T>>`, which is the only unsafe code of the module
- `Queue` lends its ends instead of sharing its storage in an `Arc`. The last `Arc` would have to drop the values that are left

[`tests/linear_duty.rs`](../tests/linear_duty.rs) runs all of this, also under Miri.

The driver looks for lost values in the whole crate, in `checker/src/driver/duties.rs` and `checker/src/graph/duty.rs`. This walk is separate from the one of the contracts.

| Decision | Reason |
|---|---|
| The result is a field of the report and never a root | A root is a promise in the source. Nobody wrote one here |
| It exists only when an expression of the crate has a type that leads to a `Duty`, or the manifest asks for another type | `linear` is a default feature, so most crates that can name a `Duty` never use one. They get no output and no walk |
| The type is found by its definition in the verified runtime, with its one destructor that is not generic | Any crate can spell a type `Duty` |
| Every function of the crate is a start, also one that nothing calls | A loss is a mistake where it is written. A library has callers that the check cannot see |
| Generic code is visited because of what its arguments can select, never because of what they mention | No type says what a body does. A generic function can create the value itself and hand it to an implementation for every `T`. The driver therefore visits each instance outside of the standard library that has a type or constant argument, and each one of the standard library with an argument from outside. Without such an argument, the library can only select code of its own |
| The methods of a trait object and the end of an owned one are judged at the coercion, whatever its type is | Nobody who calls the object can see what is behind it |
| A crate that never names a `Duty` is searched when a dependency uses the runtime, or for a binary the library of its own package, and only a finding becomes a result | Either can hand its value to code of the crate |
| A state is a function with the moment in which it runs, `Normal` or `Unwinding` | A duty stays silent while the thread unwinds. A caught panic returns to the moment of the caller, and a new thread starts in `Normal` |
| A drop of a type counts, whatever its value is | The compiler has no proof that a vector is empty. `drain`, `Queue` and destructuring have no such drop |
| Library code is followed like other code, and raw memory in it is unknown until somebody read the operation | [`library.rs`](../checker/src/driver/duties/library.rs) lists the reviewed ones. The review ends where a closure or a trait method of the caller runs |
| A finding points into the crate, with the shortest way to the loss behind it | The last call of the crate is the place to change |
| Known losses and gaps never hide each other | A gap is not fixed by fixing a loss at the same call |

## Marker attribute, schema 2

The macro emits a marker only when `BLOODLUST_EMIT_MARKERS` is exactly `1` in its process environment. The driver adds the request path to rustc’s tracked environment inputs of the selected unit. Each invocation has a different request, so Cargo checks that unit again. An ordinary build never contains a marker.

The driver sets this variable only for the selected unit. It also sets `BLOODLUST_MARKER_TOOL` to `bloodlust_check_` followed by the run ID with each dash replaced by an underscore. The compiler adds this name to its set of attribute tools for that unit. A fresh name keeps the registration from interfering with a module or attribute macro in the project. The driver adds no crate attributes and enables no language features.

The examples below use `bloodlust_check` for the tool name. This is also the name the macro uses when no tool name is supplied.

One marker is added to the function. The instrumented body stays the same in both builds.

```text
marker  = "#[bloodlust_check::v2(schema = 2, " effects ", " alloc ", " clauses ")]"
effects = "run_time_only" | "effects(" [ service { ", " service } ] ")"
service = "fs" | "net" | "stdio" | "clock" | "env" | "process"
alloc   = 'alloc = "unlimited"'
        | 'alloc = "none"'
        | 'alloc = "none-static-only"'
        | 'alloc = "limited-static-only", allocations = ' u64
        | 'alloc = "limited"' [ ", allocations = " u64 ] [ ", bytes = " u64 ]
clauses = "clauses(" [ clause { ", " clause } ] ")"
clause  = "copies = " u64 | "steps" | "no_block" | "deterministic"
        | "stack = " u64 | "no_panic" | "no_panic_if_valid"
        | "requires = " text | "ensures = " text
text    = normalized expression as a Rust string literal
u64     = unsuffixed decimal integer literal
```

```rust,ignore
#[bloodlust_check::v2(schema = 2, run_time_only, alloc = "unlimited", clauses(requires = "n > 0"))]
#[bloodlust_check::v2(schema = 2, effects(clock), alloc = "unlimited", clauses())]
#[bloodlust_check::v2(schema = 2, effects(), alloc = "none", clauses())]
#[bloodlust_check::v2(schema = 2, effects(), alloc = "none-static-only", clauses())]
#[bloodlust_check::v2(schema = 2, effects(), alloc = "limited-static-only", allocations = 1, clauses(copies = 1))]
#[bloodlust_check::v2(schema = 2, effects(fs, env), alloc = "limited", allocations = 4, bytes = 4096, clauses(copies = 1, steps))]
```

`clauses` holds every clause besides services and allocation, so a new clause needs no new marker schema. An older driver rejects it as unknown. The macro rejects the syntax of a clause until a checker for it exists.

The macro writes fields in this order, services in the order of the `service` rule and clauses in the order of the `clause` rule. The driver accepts any order and rejects everything else that differs.

| Rejected | By |
|---|---|
| A second marker on one item, a repeated, missing or unknown field or clause, a suffixed or out-of-range number | Driver, while reading the attribute into `MarkerRecord` |
| Another schema, an unknown or repeated service, an unknown `alloc` kind | `Contract::try_from(MarkerRecord)` |
| A heap limit on `none`, `none-static-only` or `unlimited`, bytes on `limited-static-only`, a limited kind without a limit | `Contract::try_from(MarkerRecord)` |

A rejected marker is a protocol failure with exit status 2, never an absent contract. `none` and `limited` have a guard in the program, and the kinds with `static-only` have none. `budget(allocations = 0, bytes = 0, runtime)` stays `limited`. It enforces the same as `no_alloc(runtime)`, but counts as a different declaration.

Each selected target has its own contract roots. Dependencies outside the selection compile without markers. The checker follows their contracted functions like any other call.

## Checker

### Module boundary

| Path | May name compiler types |
|---|---|
| `checker/src/lib.rs`, `policy.rs`, `graph.rs`, `report.rs`, `command.rs`, `command/`, `machine.rs`, `machine/` | No |
| `checker/src/bin/cargo-bloodlust.rs` | No |
| `checker/src/bin/bloodlust-driver.rs`, `driver.rs`, `driver/` | Yes |

The driver binary needs the `rustc-driver` feature. Without it the library, the command and their tests build on stable. A build with the pinned compiler passes `--all-features`.

`bloodlust-driver.rs` loads `driver.rs` through `#[path]`. Rust then looks for child modules next to `driver.rs`, not in `driver/`. Each one is declared with an explicit path.

```rust,ignore
#[path = "driver/mir.rs"]
mod mir;
```

`command` is an ordinary library module, so `mod cargo;` in `command.rs` finds `command/cargo.rs`.

There is no `rust-toolchain.toml`, because rustup would install that toolchain into the user's own home. The maintainer recipes use a private `RUSTUP_HOME`, by default `_scratch/rustup-pin`. Set `BLOODLUST_CHECKER_HOME` or `BLOODLUST_PIN_HOME` to use another. The installed command uses the project compiler by default. [Pin upgrade](pin-upgrade.md) describes how to move to another compiler.

### Policy types

| Type | Rule |
|---|---|
| `ServiceSet` | Iterates and serializes as `fs`, `net`, `stdio`, `clock`, `env`, `process`. Input can use any order without repeats |
| `AllocationPolicy` | `Unlimited`, `None`, `StaticOnly`, or `Limited(AllocationLimits)`. `AllocationLimits::new` rejects a pair without a limit |
| `AllocationCheckMode` | Derived from the policy. `static-zero-only` for `StaticOnly`, `static-zero-and-runtime` for `None` or a budget with a zero limit, `runtime-only` for positive limits, `none` for `Unlimited` |

### Driver

Cargo starts the [launcher](#command-and-driver-handshake), which replaces itself with the driver. A selected library can also supply the runtime. The driver then applies both checks in one compilation.

| Invocation | Treatment |
|---|---|
| Version and print probes, and host units such as build scripts, procedural macros and their dependencies | Forwarded unchanged, without markers |
| Target dependency | Compiled inside the driver with MIR settings and without markers |
| Target library named `bloodlust` from the package `bloodlust` at the checker’s version | Compiled inside the driver with MIR settings to identify the runtime. Only selected units request markers |
| The [selected unit](#command-and-driver-handshake) | Compiled inside the driver with MIR settings and a request for markers, then analyzed |

The compiler callback asks rustc to encode MIR for all functions, sets the MIR optimization level to zero, and disables MIR inlining. These settings preserve calls across crate boundaries without enabling unstable syntax in the project.

For a runtime library, the driver checks the Rust 2024 edition, the library root at `src/lib.rs` and the paths and SHA-256 hashes of all source files read against [`runtime.rs`](../checker/src/driver/runtime.rs). Features can leave files out. The driver rejects injected crate attributes or `cfg(test)`.

The same source can call different code if a dependency takes the name `std`. With the `contract` feature, the driver requires exactly one explicit dependency, `bloodlust_macros`. Without it, no explicit dependency is allowed. It checks the compiler’s metadata for a procedural macro in that crate. Every other crate the compiler loaded must come from the pinned compiler’s sysroot. These checks also apply to local packages that declare the same name and version.

The driver locks each record before rustc can announce its metadata to Cargo. A consumer that starts early waits on that lock. After a successful build, the driver writes the package name, version and SHA-256 hash of each library and metadata file beside that file, with `.bloodlust` appended to its name.

The meter rules apply only when every file that rustc loaded for the crate matches its record. A Cargo alias changes none of these files. A missing record, a replacement file or a different version makes the checker follow the code without the exemption. A record stays valid with the same artifact across runs.

After the compiler has checked the selected crate without errors, the driver does this.

1. It collects the markers of all local items, used or not. The path of a root comes from its definition, so an alias or a re-export has no influence.
2. It starts a generic root with its own parameters in the compiler's post-analysis environment. The key includes the instance, the root and any branch assumptions. Closed instances without extra assumptions can be shared. Repeated instances are expanded once.
3. It visits every block that control flow can reach, without judging a condition. Unwinding paths are included and labeled. Every kind of statement, value and call is matched by name, so a new compiler with a new kind breaks the build.
4. It resolves calls, trait methods, closures and destructors. It records work that belongs to the caller separately. Every other unresolved operation becomes an unknown with a reason.
5. It asks the [rules](rules-and-limits.md#rules) before it enters a body. A complete rule ends the walk there. A partial rule adds its facts, and the body is visited as well.

Library functions that were merged into their callers before the toolchain was shipped are recovered from the debug scopes of the body. When a complete rule covers such a function, its merged code is not visited a second time.

The caller boundary comes from the explicit clauses of the root and its enclosing implementation, including supertraits of those clauses. The driver matches the complete trait reference after substitution, normalization and lifetime erasure. A selected body is followed even when it is a default method. An unresolved specialization cannot cross this boundary.

For a blanket implementation that also permits unsized receivers, rustc can leave the method unresolved because a trait object could supply a different method. If the root proves the receiver is `Sized`, the driver follows the body defined by the selected implementation when that body is final. It does not guess at an inherited body or a specialization.

At each step in a chain of projections such as `C::Instant`, the driver traces its owner to a written bound on a type parameter or one of its supertraits. The compiler must select that owner from the caller's bounds. The driver then matches the call against the bounds on the projected type. This includes the anonymous associated type of a method returning `impl Trait`. When the root repeats an associated type's own bound, the compiler can report two candidates. Both declarations must match in this case.

When the caller selects a method, the driver still checks its arguments. It follows the destructors of values taken by the method, the destructors of callback results and the implementations available through bounds on the method and its enclosing trait. It follows supertraits and bounds on associated types until it has seen each interface. A growing chain that reaches the depth or size limit yields `handed-over`. Parameters of callback methods and generic associated types get separate indices so they cannot use an unrelated bound of the root.

For example, `Extend::extend` accepts an `IntoIterator`. Its `IntoIter` type implements `Iterator`. A mapper can run when the recipient calls `next`, even if `into_iter` just returns its argument. On the pinned standard library, slice iterators and chains of `map` over them use the same stored operations for stepping, folding and unchecked access. For primitive items or references to them at every step, the driver follows `next` and drop. The other operations come from the recipient. This rule checks the compiler's iterator trait and the definitions in the sysroot. It does not cover user implementations of `Iterator`.

A function pointer or trait object created in a generic function or its helpers can reach caller code inside another value. The driver follows the function or the methods available through the object's vtable at the coercion. It follows the compiler’s adapter when a tracked function becomes a pointer or implements an untracked trait method in that table. The adapter fixes the caller location. If the trait method itself tracks the caller, the table forwards that location. This also applies when a sized receiver selects a final blanket implementation. A direct call through a generic bound needs no such adapter. Closed helpers reached from generic definitions are therefore kept separate from the same helpers reached from concrete roots.

For constant operands, associated constants and native thread-local initializers the driver follows pointers in the evaluated allocations, including other statics and the method and drop entries of vtables. It visits each allocation once per operand, so cycles terminate. For mutable storage, including a thread-local slot, it checks the initializer and also reports `handed-over` if the value can hold code. When evaluation depends on a parameter, the driver checks whether the type can hold code by walking its fields. This leaves ordinary data such as `Option<usize>` outside the callback check.

For a composite type that still has parameters, the driver builds drop glue in the same root environment. This exposes the wrapper's own destructor, field drops and cleanup paths. Caller drops cover only type parameters and their caller-supplied projections that may need destruction.

The control-flow analysis uses the same instance, arguments and root environment as the service walk. Loading a function pointer from a constant, static or thread-local slot can add a service edge. The load does not execute the stored function. A known invocation contributes its costs at the call. At a caller-selected call or drop, the checker records unknown request, copy and relocation counts and unknown step coverage. This prevents a single callback edge from being counted as one invocation when the recipient can repeat it. The report still lists the copy sites reachable through that edge.

**Dispatch by element type**

For a method on a non-public trait in the reviewed sysroot, the driver can check a set of possible bodies. Public traits stay open even if they are unstable. The trait, every implementation and each method body must belong to that sysroot. An unknown body or a separately overridable associated type or constant prevents a complete answer.

The driver begins with all implementations from rustc. It follows parent links in the specialization graph to find each effective method, including inherited defaults. The list of children can omit groups of foreign implementations. If rustc already selects an implementation, only it and its descendants can supply the method. Otherwise the driver starts with the whole set.

The compiler's structural check treats parameters on both sides as variables and ignores lifetimes. A missing bound on an open parameter cannot exclude a candidate. For a unary library trait on a non-fundamental library container, the orphan rules also exclude new downstream implementations. The driver can show that such a bound is impossible by checking all the implementations and their own requirements. Ambiguous cases stay in the set.

Each branch adds its requirements to the type environment. The invocation key includes those assumptions for both the graph and the count analysis. Only the original root environment can authorize a caller operation. If a receiver such as `[U; N]` matches an open `T` without fixing `U` and `N`, the driver checks the body for all its own arguments, with no caller permissions.

The service walk includes every branch. For counts, each call has the same return and unwind destinations. The largest cost on each path applies. When a library constant selects a function by element size, the driver traces every possible write to the result in the compiler's constant evaluation body. It follows all the function targets or leaves the call unknown.

For operations that erase a callback, the driver resolves the `FnOnce` implementation from its concrete bound. For Unix sockets it resolves the path argument's `AsRef<Path>` implementation and checks the destructor of the argument. It checks a stored thread-local accessor or lazy initializer at each call site. Two statics of the same type can hold different functions. A missing target stays unknown.

For a zero-size element, the driver checks the concrete layout before a vector passes it to untyped storage code. It still follows user code that handles elements.

For a virtual call the driver traces the receiver through copies and reborrows to a single unsizing coercion from a concrete reference. It reads the selected slot in the compiler's method table. If the receiver still has type parameters, the driver substitutes the traced receiver into the trait method and resolves it with the root's bounds. A reassignment, a mutable or raw borrow of the reference slot, a field load, a call result or a trait upcast stops the trace. A drop through a trait object stays unknown.

A direct call can carry one known method table into an ordinary function or method. The graph key includes the argument position, trait object type and concrete trait reference. A helper called with a different table or with no known table has a separate node. Repeated calls with the same key reuse the node and the same expansion limits apply.

For the compiler's copy of `hashbrown`, the key also records the position and value of a known `Fallibility` argument. Only a constant or an unchanged copy can establish this fact. At `alloc_err` only a proved `Fallible` receiver rules out the allocation error handler. The checker treats `capacity_overflow` as an error return or a panic.

In the reviewed `RawTable<T, A>::reserve_rehash`, the hasher closure and the optional cleanup function come from the same element type `T`. The inner helper forwards both unchanged to `rehash_in_place`. When the method table identifies that closure, the driver reads `T` from its type arguments. At the drop of the cleanup guard it follows the compiler's drop glue for `T`. A trivial element has no callback. Without that evidence the driver walks the guard normally, so an unresolved function pointer stays unknown.

Before a heap rule applies, the driver reads the bounds of the definition and takes the type arguments of all parameters bound by `core::alloc::Allocator`. The rule only applies when each of them is `Global` or `System` of the standard library. For any other allocator the lookup returns no rule, and the walk follows the body into the methods of that allocator. An entry in the inventory cannot opt out of this question.

### Graph

The driver builds a graph with `GraphBuilder` and calls `graph::explain`, which returns one `RootReport` per root in the same order.

| Node | Meaning |
|---|---|
| `Analyzed` | Every reachable operation was visited |
| `Reviewed` | A rule is complete for services **and** allocation. It says separately whether the operation can wait and whether its result can vary, and an operation without one of these reviews adds an unknown |
| `Opaque` | Neither holds. The node has whatever is known and what is missing |

- A resolved call is an edge. An unresolved one is an observation of `Fact::Unknown`. The driver traces a function pointer to a constant only if each local has one recognized definition. For a direct field of a constant struct or tuple, it reads the pointer at the field offset in the compiler's layout. It uses the compiler's place visitor to check for other writes, including assembly outputs. A call that is effectful and opaque has both facts.
- A rule that covers one dimension adds observations to an `Analyzed` or `Opaque` node. It never makes a `Reviewed` one.
- The contract walk stops at 50,000 instances or 250,000 edges. The whole-target facts walk allows 200,000 instances or 1,000,000 edges. Each node that was not expanded is `Opaque` with `expansion-cap`, so its roots fail.
- An unsupported root is an `Opaque` node with `unsupported-root`.
- The owner of a function is the crate that defines its body. Local closures and methods stay local through a callback. Compiler glue and foreign functions count as external.
- The driver assigns a place number to the original span and the operation there. For calls and drops it uses the function or dropped type before substituting concrete type arguments. This separates different destructors at one closing brace but counts two drops of the same type there once. The site displays the position of the outermost macro call. Different spans in one expansion can have the same displayed position. Without a position, each operation or edge in its body counts separately.

`GraphBuilder::finish` rejects nodes without a description, foreign handles and repeated root paths.

The analysis adds the facts of each callee to its callers until nothing changes. Facts are only ever added, so a cycle ends too. It then subtracts the declared services, and judges allocation only under a limit of zero, waiting only with `no_block` and variation only with `deterministic`. A breadth-first search from each root gives a shortest path to each local function. For each fact, one reverse breadth-first search from the external operations that have it stops before entering a local function. All contracts share these routes.

The places to change are the operations with that fact in reachable local functions and the calls from those functions into a marked external body. A shortest path through a call consists of the path to its caller, the call, and the shortest external route to the fact. When several instances or a partial rule and a call share a place number, the shortest complete path wins. A normal call or drop wins a tie with its copy on the cleanup path.

After `graph::analyze` judges the full graph, `graph::explain` searches again without cleanup edges or paths through functions marked `#[cold]`. A call to a reviewed leaf remains eligible because it is the operation itself. A path from this search can replace the original only for the same fact and the same compiler place number. Unpositioned places keep their original paths. The preference is outside the proof of propagation.

`Fact::MayExhaust` marks a call that ends the program when an allocator has no storage left. It is searched in the same way, but reported as `exhaustion` instead of a finding. `Fact::MayAllocate`, `Fact::MayCopy` and `Fact::NewBudget` give the places for `BL111`, `BL104` and `BL106`, and only contracts that limit them search for these. See [counts and step coverage](#counts-and-step-coverage).

[`checker/tests/graph_analysis.rs`](../checker/tests/graph_analysis.rs) compares verdicts and paths with a second, independent implementation.

### Counts and step coverage

The driver records block successors and events while it walks each instance. It uses the same callee for the graph and the block. A call has separate continuations for normal return and cleanup. The checker can split an allocation guard into a region with a limit on return and a wrapper for the rest of the call. Only the wrapper runs the later drops. Failure of the guard cannot resume normal execution.

The bounds use the same method table and failure mode as the service graph. A first access to thread-local storage can call an initializer before the method. If initialization panics, the method can still drop the closure. The checker includes the method on this path as an upper bound. A hash table's rehash guard can drop zero or more elements during cleanup. One graph edge to the element destructor becomes a loop in the control flow.

A rule that replaces a body hides everything in it, so each fact has its own review in `checker/src/driver/rules/facts.rs`. A service rule says nothing about copies or loops. A rule without a review for a fact makes that fact unknown, and a new rule starts without any. A copy operation in the report includes the buffer type and a call path. See [counts](counts.md) for the units and controls.

For a `steps` root the checker tracks which arguments refer to its budget at each call. It treats a successful positive charge as a separate edge. It follows the charge through a helper only if the helper cannot return success without the charge. Each reviewed library loop in the result names the input that bounds its work.

For `BL105` the driver reads the regions that can skip every charge. Within each frame it lists the heads of back edges in a depth-first walk. It also lists recursive descents. For an external cycle it follows incoming calls back to every last local call. This search uses only reachable calls in the same budget context. It cannot affect the step decision.

For a call to a closure with no arguments, a captured budget can also come from the caller. The driver matches the compiler’s call trait and the construction of the closure immediately before the call. It maps each field separately to its input through direct moves and reborrows. No call, write or escape can intervene. The closure used by `ensures` follows the same rule as user code. A helper that checks its result before returning cannot forward a charge to the loop. See [the limit on charge helpers](counts.md#check-every-loop).

The driver also adds each recorded copy and each new budget to the graph as a fact of the body that contains the call. The search for places then works as for any other fact. These facts never decide a verdict, which follows from the counts and the step coverage alone. Relocations have no clause, so nothing looks for their places.

The report keeps the counts for `returns` and `prefixes` in `bounds`, with `steps` present as a result only for a requested check. A broken limit appears in `findings` and in `checks`. Unresolved and unsupported operations can prevent a proof for one fact while leaving others intact.

### Diagnostics

| Code | Meaning | Exit status |
|---|---|---|
| `BL101` | The root can use a service it does not declare | 1 |
| `BL102` | The root has a zero limit and can allocate | 1 |
| `BL103` | A normal path of the crate can lose a value that must be finished. No root is involved | 1 |
| `BL104` | The logical copy count exceeds the limit, repeats or overflows | 1 |
| `BL105` | A cycle can skip every successful step charge | 1 |
| `BL106` | A call creates a step budget inside a `steps` contract | 1 |
| `BL107` | A root with `no_block` can reach an operation that may wait | 1 |
| `BL108` | A root with `deterministic` can reach a listed source of variation | 1 |
| `BL109` | The bound in the executable is larger than the stack limit | 1 |
| `BL110` | A path in the executable leads from a function with `no_panic` to the start of a panic | 1 |
| `BL111` | The number of heap requests exceeds a limit without `runtime`, repeats or overflows | 1 |
| `BL201` | A relevant call or fact is unresolved | 1 |
| `BL202` | A relevant form is unsupported | 1 |
| `BL301` | An expected root was not found | 2 |
| `BL302` | A root was found that is not in the expectation file | 2 |
| `BL303` | A root has another policy than the reviewed one | 2 |
| `BL304` | The crate-wide check follows other types than the reviewed ones, or none | 2 |

| Unknown reasons | Code |
|---|---|
| `function-pointer`, `dynamic-dispatch`, `raw-ffi`, `opaque-dependency`, `unresolved-generic`, `handed-over`, `unmodeled-intrinsic`, `inlined-call-loss`, `expansion-cap`, `missing-drop-glue` | `BL201` |
| `inline-assembly`, `unsupported-shim`, `coroutine`, `task-spawn`, `tls-init`, `unsupported-operation`, `unsupported-root` | `BL202` |

An unknown has a dimension of `effects`, `allocation`, `waiting`, `variation` or `all`. One that can affect services fails any root that asks for source checks. One that affects only allocation fails it only under a zero limit, one that affects only waiting only with `no_block`, and one that affects only variation only with `deterministic`. Either way it is listed in `inferred.unknowns`.

### Expectation file, schema 2

[`fixtures/frame-demo/expect.json`](../fixtures/frame-demo/expect.json) is the reference. The file names one package, one target, the exact feature set and at least one root. The optional `must_finish` lists the types of the crate-wide check, and a file with it can have no root. Paths start with `crate::`. Unknown fields, repeated roots, repeated features and repeated services are errors.
The required `clauses` array lists every other clause. `{"kind": "copies", "limit": 3}` has an unsigned 64-bit count, and `no_copy` and `budget(copies = 0)` both have the limit zero. `{"kind": "steps"}` requires each cycle to spend from the caller’s budget. `{"kind": "no-block"}` excludes operations that may wait. `{"kind": "deterministic"}` excludes listed sources of variation. `{"kind": "stack", "limit": 256}` limits the stack in bytes. `{"kind": "no-panic"}` excludes every start of a panic in the finished executable. `{"kind": "no-panic-if-valid"}` needs a `requires` clause and excludes a panic for inputs that meet it. The order does not matter. An unknown or repeated clause is an error, so an older reader never ignores a newer clause. A later clause adds a kind and leaves existing files valid.

Conditions have a kind of `requires` or `ensures` and a `text` field. The macro normalizes token spacing and keeps parentheses that a macro supplied through an expression argument. The checker compares this text exactly. The marker field `run_time_only` maps to `"effects": null`. It requires unlimited allocation and at least one condition, with no other clause. A stack limit and `no_panic` always need a service declaration. The executable verdict is `pass`, `conditional` or `fail`. Run-time checks alone do not determine it.

[`clock-control`](../fixtures/clock-control/expect.json) shows generic paths. A containing function, constant or static contributes a segment such as `{fn clock}`, `{const X}` or `{static Y}`. A closure or an unnamed constant in between contributes `{closure#0}` or `{constant#0}`. A compiler number goes inside the braces, as in `{fn clock#1}`. A module or trait keeps its name. The final name includes its own type and const parameters in order, such as `borrowed<C, const N>`. An anonymous argument has a parameter index such as `impl#0`. Lifetimes are erased. An implementation contributes its compiler number and target, for example `{impl#1 <dispatch::Offset<C, N> as Clock>}`. A closing brace inside the target is escaped as `%7D`. Reordering implementations can change their numbers. Review the new paths with `inventory`.

`allocation` is `{"kind": "unlimited"}`, `{"kind": "none-static-only"}` for `no_alloc`, `{"kind": "limited-static-only"}` with `allocations` for `budget(allocations = n)`, `{"kind": "none"}` for `no_alloc(runtime)`, or `{"kind": "limited"}` with `allocations`, `bytes`, or both for a budget with `runtime`. The checker compares the full declaration so removing a guard requires review.

### Command and driver handshake

The command runs `cargo check` from the verified toolchain. Rustc writes dependency MIR to metadata, so target crates need no machine code or linking. Host tools such as procedural macros still need full builds.

Cargo can replace a compiler's environment with values from a build script. The command therefore puts a link to `cargo-bloodlust` in the private run directory and gives Cargo that path as its wrapper. The launcher finds the driver path, sysroot and expected settings beside the link, using its program name. A build script cannot redirect this lookup with `rustc-env`. The command checks the archive driver's SHA-256 before the first probe, as for a direct launch.

The launcher checks only `BLOODLUST_DRIVER_REQUEST`, `BLOODLUST_MACHINE_REQUEST`, `BLOODLUST_EMIT_MARKERS`, `BLOODLUST_MARKER_TOOL` and `BLOODLUST_DRIVER_LIB`. A conflict stops the build and names the variable. By then Cargo has chosen the compiler, wrappers, arguments and output directories. The driver gets the compiler from its arguments and the sysroot from the verified toolchain. A script can set the crate's copies of those variables.

The launcher puts the verified compiler libraries first and replaces itself with the driver. It splits the search path at both `:` and `;`, as glibc does. It omits empty entries because the loader treats each as the current directory. The driver restores the crate's original value before rustc starts. This preserves an empty value, an absent value and every byte of a supplied value. The driver version probe and automatic diagnostics use the same startup code. The driver asks `rustc -vV` for its commit without the crate’s library path, so this separate query uses the compiler’s own libraries.

| Variable | Value |
|---|---|
| `RUSTC` | Absolute path of the verified compiler |
| `CARGO` | Path of the selected Cargo. A script can set the crate's value because Cargo is already running |
| `SYSROOT` | Sysroot of that compiler |
| `LD_LIBRARY_PATH` | Cargo's value, including any change from the package's build script |
| `BLOODLUST_DRIVER_LIB` | Private copy of the crate's library path. Empty for an absent variable, otherwise `=` followed by the original bytes. The driver removes it before compilation |
| `RUSTUP_AUTO_INSTALL` | `0` |
| `RUSTC_WRAPPER`, `CARGO_BUILD_RUSTC_WRAPPER` | Path of the link for this run |
| `RUSTC_WORKSPACE_WRAPPER`, `CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER` | Empty and unset, respectively |
| `CARGO_TARGET_DIR`, `CARGO_BUILD_BUILD_DIR` | Private dependency cache for this selection |
| `CARGO_INCREMENTAL` | `0` for explicit checks. Automatic checks preserve Cargo's profile. A script can set the crate's value after Cargo chooses the compiler arguments |
| `RUSTC_BOOTSTRAP` | Removed from the caller's environment. The compiler honors Cargo's project setting as in a plain build. It controls rustc feature gates and does not select driver behavior |
| `BLOODLUST_EMIT_MARKERS`, `BLOODLUST_MARKER_TOOL` | Unset. The [driver](#marker-attribute-schema-2) sets both only for a selected unit |
| `BLOODLUST_DRIVER_REQUEST`, `BLOODLUST_MACHINE_REQUEST` | Path of the request file for source analysis or for linking, respectively. The other is unset |

The command checks Cargo's build script records against the package IDs from Cargo metadata. A crate keeps its script's values unless they can change which code the driver checks.

| Variable | Effect of a build script directive |
|---|---|
| `CARGO_PKG_NAME` | Rejected because this name selects both the package under review and the runtime |
| `CARGO_PKG_VERSION` | Rejected for `bloodlust` because the driver uses the version to recognize the runtime. Other packages can add a revision. Missing metadata cannot rule out the runtime |
| `CARGO_MANIFEST_DIR` | Rejected because the directory identifies the package and its source files in an executable |
| `CARGO_PRIMARY_PACKAGE` | Rejected on a dependency that could appear to be a selected package. Only the presence of the marker matters |
| `CARGO_BIN_NAME` | Rejected for packages in the selection because the exact binary name distinguishes targets that share a Rust crate name |
| `CARGO_CRATE_NAME` | Passed through because Cargo already sets it on compiler units and the driver reads the name from `--crate-name` |
| `OUT_DIR` | Rejected for the selected package in automatic mode because its directory identifies the outer build script's fingerprint |

In automatic mode the outer wrapper matches the compiler's crate name and source path before it checks the package name. A changed package variable therefore cannot make the wrapper skip the selected file.

Cargo 1.101 starts the workspace wrapper directly. It applies `[env]` and build script output to child commands. A script can replace any variable for its own crate, including `PATH` or `BLOODLUST_DRIVER`. The wrapper therefore keeps two environments separate.

- The initial environment of the parent Cargo process supplies tool lookup, command settings, metadata, cache inputs and the nested Cargo build. On Linux the wrapper reads the original bytes from `/proc/<parent>/environ`. It checks the parent's executable name and matches the device and inode of `/proc/<parent>/exe` against Cargo in the verified sysroot. Missing access or a different parent stops the check. The nested Cargo applies project configuration and script output to its own units.
- The environment of the selected unit supplies its identity, its build script directory and the values compared with recorded `env!` inputs. The ordinary compiler and diagnostic driver inherit that environment. A value supplied to this unit cannot become a default for its dependencies.

The analysis driver sets its own incremental directory for the selected unit.
It keeps rustc queries under that unit's output directory in the verified
build cache. For dependencies it disables incremental compilation because
Cargo can reuse the whole artifact. The selected unit tracks a different
request file on each run. Cargo must invoke the driver again, and the driver
walks the contracts after compiler analysis and writes a new report.

The command also passes `--config build.rustc-workspace-wrapper=""` to Cargo, because an empty variable does not remove a wrapper that a configuration file names.

Existing wrappers and flags are handled by where they come from.

| Source | Behavior |
|---|---|
| Wrapper in the environment: `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` and their `CARGO_BUILD_` forms | Refused with status 2. The caller asked for it in this command, and two wrappers cannot both run |
| Flags in the environment: `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS` and `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` | Kept in automatic checks, which compare the actual compiler inputs. Refused with status 2 in explicit checks and inventory |
| Wrapper, `target-dir` or `build-dir` in a Cargo configuration file | Replaced for this run. Such a file is often a setting of the whole machine, for example a compiler cache |
| `rustflags` in a Cargo configuration file | Kept, because they can select which code is compiled |

An empty variable counts as absent. The [command reference](cli.md#environment-and-cargo-configuration) lists what this means for a user.

The optional `facts` field selects a report of every local body. It defaults to `false`. The alternative `suggest` field selects facts with source judgments. It holds an array of function or module paths, empty for the whole target. Neither request can also ask for duty checks or a later program build.

For `suggest`, the driver forms proposals by function path after collecting the facts. It binds each contract to the existing node for the definition, checks that the function can carry it and judges the new roots with the same graph and solved counts. Both steps see the same compiler input, including generated code. The command checks both run IDs and build identities, then matches each proposal to its own verdict, clauses, scope and allocation evidence. Only the facts go to `--json`.

The request file contains a `DriverRequest` or an array of requests with a common run ID, host and profile. For an automatic check without `--target`, the file wraps the single request in an `implicit` field. Each target has its own report path. The command accepts only a fresh Cargo artifact and a matching report for each request. A shared build failure leaves the entire selection unjudged.

```json
{
  "schema": 5,
  "run_id": "5f0c2a9e",
  "report_path": "/run/directory/report.json",
  "package": "frame-demo",
  "target": {"kind": "bin", "name": "frame-demo"},
  "host": "x86_64-unknown-linux-gnu",
  "profile": "release"
}
```

It leaves out features and the compiler commit on purpose. The driver reports what it observed, and the command compares that with the expectation file and the pin.

Explicit checks pass `--target <host>`. Automatic checks follow the outer Cargo invocation because without `--target`, flags also apply to host tools. In an explicit build, all units without a target triple go to the original compiler. This includes metadata checks of a selected library used by a procedural macro. The driver analyzes each unit that satisfies all these conditions for a request.

- It has `--target` equal to `host` or is a Cargo metadata check on the implicit host
- `CARGO_PRIMARY_PACKAGE` is set and `CARGO_PKG_NAME` equals `package`
- The crate name equals the target name with dashes replaced by underscores
- For a binary, `CARGO_BIN_NAME` matches the name before replacement
- The crate type matches the target kind or Cargo requested that target's test harness

The driver creates `report_path` only after analysis, and fails when it already exists. A second matching unit is therefore an error instead of a silent replacement.

For automatic checks the wrapper compares the ordered arguments in the driver’s `report.inputs.json` with its own. It ignores message formatting, output locations and artifact suffixes, including Cargo's build directory in the trim-paths mapping. It checks extern names and follows their artifact paths through Cargo 1.101 fingerprint records. The comparison covers profiles, compiler, flags, configuration, compile kind, local inputs, features and dependency edges. Unknown fields stop the check.

#### Limits of automatic environment checks

The driver records the selected unit's environment names and hashes of the value bytes after it restores the library path. The wrapper compares both sets, including variables the selected unit never reads. This can detect settings that only the outer Cargo sees. The wrapper skips changes the command makes to the nested Cargo environment and four settings Cargo supplies per build (`OUT_DIR`, `CARGO_MAKEFLAGS`, `CARGO_PRIMARY_PACKAGE` and `LD_LIBRARY_PATH`).

The wrapper also skips a name if the selected package's own build script sets it with `rustc-env` in both builds. It checks the saved script output for each build. A name set in only one build gets the usual comparison. Every `env-dep` that rustc records for the selected crate must match the outer value exactly, even for these exceptions.

For each pair of dependency compilations the wrapper compares all `env-dep` records in both directions. A missing record, a read of an unset variable and a read of an empty value are distinct. Missing dep-info stops the check.

A build script or procedural macro can read a variable without declaring that input. A setting that affects this read in only one build can go undetected in three cases.

- The wrapper skips the variable because the command or Cargo changes it per build.
- The selected package's own script overrides the variable in both builds.
- Cargo sets the variable on the selected unit. For example, Cargo sets `CARGO_BIN_NAME` for a binary. The binary can see the same name in both builds while a dependency's script sees a value from `--config` in only one.

Cargo gives each build script a private output directory. For a differing `-L native=` argument or a dependency's recorded path, the wrapper requires the same package and exact suffix below that directory. Each directory must belong to its build. The dependency walk must reach the two corresponding script executions as a pair. For local scripts with a package timestamp, the wrapper compares the saved output. It allows the script's own output directory to move in native link search paths and dependency `rustc-env` values. For the selected package it compares the `rustc-env` names in order and checks the values the crate reads separately. Other output must match byte for byte.

### Facts report, schema 1

The driver and `facts --json` use the same object. `schema` is 1. `run_id` identifies this run. `build` contains `package`, `target`, `compiler_commit`, `host`, `features`, `profile` and `rules_version`. The features are the ones Cargo passed to the compiler. `assumptions` lists the limits of the analysis.

`bodies` is an array sorted by `key`. Each body has the following fields.

| Field | Meaning |
|---|---|
| `key` | A `path`, the nested `closures` from outermost to innermost, and printed type and constant `arguments`. The path names a function in the form of a contract path, or the constant or static around a closure. Each closure has a `number` and an array `constants` with the numbers of the unnamed constants around it. Both arrays of the key are empty for the definition as written. Function items, closures and coroutines in type arguments use definition paths, so moving a line does not rename them. If an argument mentions an item defined inside a function, constant or static, it also lists the paths of its local definitions in parentheses, because the printed type can be the same for two of them. Instances whose arguments still read alike, such as the same type from two versions of a dependency, share one entry with the facts of both. Count witnesses in `check` and `facts` print arguments the same way, but without the paths in parentheses |
| `source` | Definition position or `null` |
| `scope`, `inferred` | The same generic caller operations, services, possible allocation, waiting, variation and unknowns as in a driver report |
| `counts` | `allocations` and `copies` on all execution prefixes. Each `kind` is `finite` with `maximum`, `repeated` with `recursive` and `cycle`, `overflow`, or `unknown` with `reason` and `at` |
| `places` | Own operations. Each has a `fact`, an `operation`, a nullable `rule` and `source`, and a `through` array of intermediate names. The fact's `kind` is `service` with `service`, `allocation`, `copy`, `wait`, `variation`, or `unknown` with `unknown` |
| `runs` | Zero-based indices of the next bodies in this array. A cycle can lead back to the same index |

A call into a dependency owns the facts found there. A callback into a local body can add a `runs` edge. A generic caller can share the entry of an ordinary local helper when the inputs and summaries agree. For a different call context, a more precise input or a local body without an entry, the report follows the call at that site. `through` can therefore contain functions of the checked crate as well as dependencies. This keeps another caller's effects out of the summary.

`gaps` lists `key`, display `name`, nullable `source` and `reason` (`async`, `not-followed`, `expansion-cap` or `unsupported-form`). Only a gap whose path cannot be expressed has a null key. Each key occurs once across both arrays. On reading a report, the checker verifies this rule, the order and indices, agreement of summaries with reachable places and the presence of evidence for positive counts.

### Driver report, schema 5

[`checker/tests/golden/driver-report-v5.json`](../checker/tests/golden/driver-report-v5.json) is the reference.

| Field | Content |
|---|---|
| `schema`, `rules_version` | Versions that must equal those of the command |
| `run_id`, `package`, `target`, `host`, `profile` | Copied from the request |
| `compiler_commit`, `features` | Observed by the driver |
| `roots[]` | `path`, `declared`, `checks`, `scope`, `inferred`, `rule_hits`, `findings`, `exhaustion`, `bounds`, `verdict` |
| `roots[].scope` | `{"kind":"concrete"}` or `{"kind":"generic","through_caller":[{"call":"<C as Clock>::tick"},{"drop":"C"}]}`. The latter lists the distinct operations excluded from the static service and zero-allocation checks. Counts and step coverage include them. A `runtime` limit includes them when they run inside the guard |
| `roots[].checks[]` | `clause`, `evidence` and `outcome` for each request of the contract. See [Result file](cli.md#result-file) |
| `roots[].findings[]` | `code` and `violation`, with `sources`, `omitted` and `witnesses` for services, allocation, waiting, variation, a copy limit, a cycle that skips the charge and a new budget. Gaps in counts and step coverage have only `paths` |
| `roots[].exhaustion` | `null`, or the `sources`, `omitted` and `witnesses` of calls that end the program when storage runs out. It has no influence on the verdict |
| `roots[].bounds` | `checked` with `returns` (null without a normal exit) and `prefixes`, or `unchecked` for a service graph without compiler bodies. See [counts](counts.md) |
| `obligations` | Result of the [crate-wide check](#obligations): `must_finish`, `functions`, `owners`, `findings`, `open` and `outcome`, which is `pass`, `fail` or `no-owner`. Absent when the crate does not ask for it |
| `assumptions` | Boundaries the result depends on |
| `stats` | `instances`, `edges`, `roots`, `failed_roots` |
| `verdict` | `fail` if any source check fails or `obligations` has a finding, `run-time-only` if there are roots but no source checks and `obligations` is absent or `no-owner`, otherwise `pass` |

For each finding with `witnesses` and for the exhaustion note, `sources` is the exact number of distinct places in the checked crate. The `witnesses` array holds one path per place. The reader requires `omitted` to be zero and the length of `witnesses` to equal `sources`.

Each witness has a sequence of `steps` with the callee, its `owner`, kind, control path and site, followed by the final `operation`, its `rule` and `site`. The owner is `local` for the checked crate, `standard-library` for the compiler's reviewed copies of `core`, `alloc`, `std`, `std_detect` and `hashbrown`, or `dependency` for other external code. The witness field `place` is the zero-based index into `steps` of the call to change. The length of `steps` selects the final operation. A site is `null` without a position. The reader rejects inconsistent counts and out-of-range indices.

The command orders places by the directory of the source file. It uses Cargo manifest directories, starting with the checked package, then other workspace members, then other files. Within each group it sorts by file, line and column. A place without a location comes last. Text shows the first eight places, counts the rest and gives the option to save all of them.

A report is rejected when it contradicts itself, or when a broken copy limit or a new budget names no place. Findings must match exactly what the declared and inferred facts imply. Codes, checks, findings about copies and steps, verdicts and root counts are derived, then compared with the stored values.

`evidence` has two values because two kinds of evidence exist today. A result for one entry of a finished executable and a result of a prover get their own values together with the tool that produces them. They never reuse `source`. A run-time check is `not-run` in every report of the command, since it runs no program.

A report without roots parses and has the verdict `pass`. The command returns an inventory mismatch for missing roots or a separate `no-contracts` outcome for an explicitly empty target in a group. Never use a driver report as the result of a check.

### Result file and exit status

For one target, `--json` writes a `CheckReport`. The exit status follows from it.

| `result` | Other fields | Exit status |
|---|---|---|
| `complete` | `schema`, `report` | 0 or 1 by the verdict of `report` |
| `inventory-mismatch` | `schema`, `mismatches` (at least one, each with a `code`), `report` | 2 |
| `tool-failure` | `schema`, `message`, optional `diagnostics` with the first five compiler errors and a count of further errors | 2 |

A different package, target, feature set, profile, host, run ID or compiler is a `tool-failure`, not an inventory mismatch.

The command requests a driver report for every candidate binary. Cargo artifacts decide which default binaries with required features belong to the check. Only an absent artifact and absent report together establish a skip after a successful build. Host copies of a library linked into macros or build scripts are separate from target artifacts.

For [several targets](cli.md#several-targets), the inventory and result each contain a `targets` array. Each result entry names the package and target and gives its `outcome`. A reviewed empty target produces `no-contracts` and contributes no judgment. A library of an unsupported type can have that outcome only if no normal dependency path reaches `bloodlust` or `bloodlust-macros`. Otherwise its inventory has `"roots": null` and its outcome is a tool failure. Only complete results count toward the contract totals. Any error, inventory mismatch or absence of judgments gives status 2. Otherwise a failed contract gives status 1 and all passes give status 0.

## Stack bounds of an executable

[`cargo bloodlust build`](cli.md#build) compares each `budget(stack = n)` with an upper bound for the stack that the function uses in one finished executable. It answers `no_panic` from the same file, with the same table and the same way to follow code. The section [Find the start of a panic](#find-the-start-of-a-panic) has the differences.

### Judge the values first

Before that, the command runs one `cargo check` with the driver for the same crates and keeps the result about [values that must be finished](obligations.md). That search reads unoptimized bodies of every dependency, and such settings would change the shipped code. The request for the second step has the result and the hashes of the source files of each package that the driver read. The driver compares them with the ones that it reads now and refuses to build other sources. Generated files outside of the package are not compared, because they can name the directory of the build.

### Keep and find the functions

The command runs `cargo build` with the driver as the compiler. `BLOODLUST_MACHINE_REQUEST` names a file that lists the executable and all libraries of the workspace by package, target and directory of the manifest. The driver finds the functions through the markers of their contracts, so no name has to be passed in. It compiles the crates as usual and makes three additions.

1. Each listed crate gets one static in the section `bloodlust_entries`, with a pointer to a table of its functions with a stack limit or `no_panic`. The linker has to keep both and therefore a body of each function, also after inlining, LTO and stripping. Names, linkage and inlining stay as they are. A crate without such a contract gets an empty table, so one that disappears cannot look like a crate that was never read
2. LLVM writes its frame sizes and the sizes of its jump tables into sections that the program does not load
3. After linking, the driver writes one record per listed crate with its contracts, the result about its values, features, compiler, options, linker, source hashes and the crates that it saw. The record of the executable has the SHA-256 of the file

The static holds a hash of the record, which covers the package, the target, the contracts in their order, the result about its values, and all inputs. The driver identifies a library by the number that the compiler gives each crate of a build, so two libraries can have the same name. Only the hash of the executable is left out, because the table is a part of that file. A bound is only given when the file has the recorded hash and every table belongs to exactly one record. Copies of a program that were linked from another build of one library are refused. A library that Cargo built but the program does not use has no table in it, which the record of the executable shows.

The markers in this build have the fixed namespace `bloodlust_check_build`, not one per run. The same sources in the same place therefore give the same file.

The driver refuses functions without a single body, coverage and profiling builds, `-C linker-plugin-lto` for the executable, and targets other than `x86_64-unknown-linux-gnu`.

### Follow the code

For a stack limit on a function that tracks its caller, the next slot after the function holds its function pointer adapter. An untracked trait method with a tracked implementation uses the same adapter. The adapters of `dyn Fn`, `dyn FnMut` and `dyn FnOnce` have no slot and count as code of the caller. The record names the functions with this second slot. The reader follows both entries, keeps the larger bound and reports an unknown if either has no bound. The adapter supplies a caller location and adds no panic path of its own.

The reader starts at each function and follows every instruction that can run, including all functions that it calls. For each path it tracks the stack pointer, saved registers, addresses in the frame, addresses in the file and small sets of numbers. The loader decides where the file is in memory, so an address in it counts as a number only when the file has a fixed place. Otherwise the distance between two addresses is known, but no comparison of an address with a number. A loop that moves the stack pointer, such as a stack probe, is followed round by round.

The bound is the largest distance from the stack pointer on entry down to any byte that is used or reserved. It includes return addresses, alignment, and the 128 bytes that a function can use below its stack pointer. The function's own return address does not count.

There is no bound when a target or a change of the stack pointer is not known. This covers dynamic libraries, recursion, function pointers and trait objects that the machine code does not fix, system calls, breakpoints, frames with a run-time size, and jumps or returns that Intel and AMD processors execute differently. A path that can panic reaches the panic hook, so it has no bound either. LLVM can also add calls to `memset` and `memcpy` in the C library. Unoptimized code therefore rarely has a bound.

LLVM's frame sizes are never used as a bound. They leave out the space below the stack pointer. If one is larger than what the instructions use, there is no bound.

### Find the start of a panic

For `no_panic`, the table of the executable also has the addresses of four functions that start or resume every Rust panic: the compiler items `panic_fmt` and the panic handler, and `panic_with_hook` and `rust_panic` of the reviewed standard library. The driver takes them from the compiler, so a function of the program with one of these names changes nothing. Stripping symbols leaves these addresses in place.

**A pass does not rely on these addresses.** A panic ends in the unwinder, the panic hook, an abort or a trap. The reader knows none of them, so a panic that starts in another way, or a table with wrong addresses, leaves the answer unknown. The addresses only turn an unknown answer into a finding.

The reader keeps a summary of each function. It records whether it saw a return, could only assume one because of a gap, or found no way back. It also records which registers the function gives back. It starts with the assumption that a function never returns, and visits its callers again when that turns out wrong. This also covers functions that call themselves, and it needs no bound for the stack.

After an assumed return, the next bytes could belong to another function. The reader stops at the end of the range in the unwind table (`.eh_frame`). If the table has no range for the call, the reader uses the size of the function in the symbol table. With neither range, the search stops at the call but the function can still return. When the call ends a known range, there is no return on that path.

A call or jump inside the range can lead to another function. The reader follows the target and uses its range if known. A return reached by a tail jump on this path is still an assumed return. The gap always rules out a pass. The reader reports a gap in the callee before a gap that follows from it in the caller. For example, a system call in the callee can leave the reader unable to follow the caller's stack pointer.

Each entry starts with empty summaries and its own limit of 1,000,000 blocks. The reader charges a visit when it finishes. At the limit it starts no more visits. Up to 128 visits already in progress can finish, each with a limit of 20,000 blocks. A visit that cannot start leaves a gap.

These things can end a path without a gap:

- A return, a jump to known code and an endless loop
- A call of a reviewed function of the C library. The list is in `checker/src/machine/panic.rs`, with the library and, for numeric functions, the version that the linker recorded. A function of the program or of another library with the same name is not on it

Everything else that cannot be followed is unknown, as for a bound. That includes `ud2` and `int3`, because the file does not show whether they stand for an abort or for a panic.

A function with `#[track_caller]` gets the source line of its caller as an argument. The reader traces the location used by the panic back to the constant in the file. It follows the six argument registers and the first two words of arguments on the stack. A saved argument survives a call when every returning target uses only registers. It keeps both lines when one path uses the caller's line and another uses the function's own line. When it loses track of the location, the finding has the calls and no line.

A program without the reviewed standard library has its own panic handler. The compiler can copy a short one, such as an endless loop, into any function, where nothing marks it as a handler. Every `no_panic` in such a program is therefore unknown.

For plain `no_panic`, a panic in `requires` or `ensures` is a finding like any other.

### Limit the guarantee to valid calls

For `no_panic(if_valid)`, the driver and machine reader establish three facts before leaving out the input failure.

1. **There is a valid input.** The macro emits a constant that searches up to 256 tuples of at most eight arguments, ordered by signature position and by the sum of value indexes so all arguments vary early regardless of parameter names. It tries zero, one, literals from the condition, nearby values and type limits. A slice length is at most 1,048,576. The constant uses the same expression tree, checked arithmetic and short circuit rules as the guard. A primitive conversion uses a cast in the constant because the guard already requires the lossless `From` implementation. The driver checks the actual parameter types and reads the witness from the compiler. It accepts only integers, booleans and slices of these types. An unsupported parameter (such as `&self` or a ninth argument) or an empty search result means unknown.
2. **The entry cannot run again inside the call.** A second invocation can enter in three ways, and each has its own check:
   - **MIR calls and inlined calls:** the driver follows direct calls in the optimized compiler bodies, including the origins of inlined code, accepting only the reviewed intrinsics from `checker/src/driver/rules/intrinsics.rs` and stopping at monomorphic diverging (`-> !`) functions in the reviewed `core` library (whose code only runs after a panic starts; the machine reader still reports them if left in the file). A route back, an unresolved call, an unreviewed intrinsic, a drop that needs code, inline assembly or more than 256 function instances makes the answer unknown.
   - **Codegen-inserted calls and tail jumps (such as `memcpy`, `memset` or `global_asm!`):** the machine reader binds the exemption to the entry's exact, unambiguous code range. Only a call or jump whose instruction address lies inside that range can omit the failure target. Any transfer from outside that range into it (or to its stack adapter), any call into it from inside it, any straight-line fallthrough into it (including after a returning call), or any transfer to the failure target from outside that range is a `Reentry` gap. A jump inside the entry's own range is ordinary control flow.
   - **Codegen-inserted calls that LLVM inlines into the entry (such as a program-defined `memcmp`):** nothing in the finished executable distinguishes an inlined inner failure from the outer one. In an executable build, the driver therefore scans all non-sysroot Rust functions for fixed symbol names (`no_mangle`, `export_name`). If any exists, no `if_valid` answer of that program can be `conditional`. It is unknown with `FixedFunction`, or a finding when the machine code has another panic path.
3. **The failure belongs to this entry.** The check still calls a private function that panics. The driver identifies it by the enclosing function and the expansion that emitted the witness. Its address follows the direct entry and any stack adapter in the table. The function passes the address of its own retained immutable static to `black_box` before it panics, so even functions with identical panic messages refer to different data. This adds no mutable state or atomic operations, which preserves `deterministic`. If the linker shares the failure address with any other slot, the result is unknown.

Only a call or jump from inside the entry's code range to that failure address ends a path without a finding. For `Unresolved`, `Reentry`, `FixedFunction`, and `SharedGuard`, the reader still runs when the entry has a range: a definite panic is reported as a finding, while any other outcome (including a clean read) stays `Unknown` with the original reason. The reader uses separate summaries for this entry. No source name, message or condition text can exempt another function. A successful result is always `conditional`, even when optimization removed the entire guard. The build hash covers the witness, the recursion check and the fixed-symbol check. The machine reader checks the same executable again during `verify`.

### From the build to the shipped file

The build runs in the [private cache](cli.md#dependency-cache) under its lock. The listed crates are compiled in every run. The command reads the executable once, compares these bytes with the hash in the record, compares all contracts with the reviewed file, judges the bytes, and then writes exactly them to the target directory. It never judges a file that was there before. `verify` repeats the judgment from the records in the report.

### What a bound and `no_panic` assume

- Unsafe code and assembly keep the rules of Rust and of the ABI. They do not write to registers that the compiler saved in the frame, and they use nothing more than 128 bytes below the stack pointer through a calculated address
- A function reaches the stack space that it uses only through the stack pointer and addresses calculated from it. When its stack lies in a static or in other memory of the program, it does not read or change this space through the name of the static or another pointer
- Unsafe code and assembly use the space below their stack pointer only through that register or an address that the same function calculated from it. They do not take such an address from an argument or from the result of a call, and they do not make a stack address the FS or GS base of the thread
- Assembly does not rebuild a stack address from facts about it, such as the result of a comparison, a processor flag or an entry of a constant table that a part of the address selected
- The linker keeps the addresses of separate statics apart. An option that gives this up, such as `--ignore-data-address-equality` in LLD together with `--icf=all`, can merge the failure of an `if_valid` entry with an identical function written by hand, and the reader then leaves out both
- At run time, the loader finds the libraries that the linker saw. No shared or preloaded library replaces a reviewed function or installs a callback in it. The program does not use dynamic lookup to set hooks that leave no name in the executable
- The recorded jump table sizes are right. An index beyond the table would already be undefined behavior
- The loader applies the relocations and makes the protected data read-only before the program starts
- Signal handlers and the kernel use other stack space, which is not counted
- A signal handler does not change the registers of the code that it interrupted and does not jump out of it. An instruction that the processor always refuses, such as `ud2`, therefore ends the path

## Where to find each part

| Part | Files |
|---|---|
| Meter | `src/meter.rs`, `src/meter/`, `tests/meter*` |
| Scratch storage | `src/scratch.rs`, `src/scratch/`, `tests/scratch*`, `tests/ui/scratch/`, `examples/scratch_intersection.rs` |
| [Steps](steps.md) | `src/steps.rs`, `src/steps/proofs.rs`, `tests/steps*`, `tests/ui/steps.rs`, `examples/steps.rs` |
| Proofs, described in [Verification](verification.md) | `src/scratch/proofs.rs`, `src/scratch/proofs/`, `checker/src/{graph,policy,report}/proof.rs`, `proofs/` |
| Scoped resources | `src/linear.rs`, `tests/linear*`, `tests/ui/linear/` |
| Contract macro | `bloodlust-macros/src/`, `tests/contract_ui.rs`, `tests/ui/contract/` |
| Compiler driver and rules | `checker/src/driver.rs`, `checker/src/driver/` |
| Analysis and formats | `checker/src/{policy,graph,report}.rs`, `checker/tests/graph_analysis.rs`, `checker/tests/golden/` |
| [Stack bounds and `no_panic`](#stack-bounds-of-an-executable) | `checker/src/machine.rs`, `checker/src/machine/`, `checker/src/driver/entries.rs`, `checker/tests/machine.rs`, `checker/tests/machine/` |
| Command | `checker/src/command.rs`, `checker/src/command/`, `checker/tests/command_protocol.rs` |
| Consumers and their expected results | [`fixtures/`](../fixtures/README.md), `checker/tests/e2e_matrix.rs`, `checker/tests/e2e_matrix/` |

## Related projects

No code, rule table or test of these projects is copied or vendored. The links point to the revisions that were read. The projects were not run.

| Project | License | Relation |
|---|---|---|
| [Blood](https://github.com/anomalyco/blood/blob/67d5fc5544d606ba549f95094c9b3bbce744d7a6/LICENSE) and [Bloodshot](https://github.com/anomalyco/bloodshot/blob/d3585dc2473cb2bb86b89c405bec1aa82001fc01/LICENSE) | MIT | The language and the renderer whose services, budgets and linear types inspired this crate. The mechanisms here are different |
| [Stillpath](https://github.com/akamoyoo/stillpath/tree/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410) | [Apache-2.0](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/LICENSE) | Closest design. It also [encodes dependency MIR](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/main.rs#L68-L128), [resolves instances and drops](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/mir_walk.rs#L900-L978) and [searches for witnesses](https://github.com/akamoyoo/stillpath/blob/b62e6b8dbcf87346a08b7db11e6a4f5d68c25410/crates/stillpath-driver/src/analysis.rs#L609-L770). It checks allocation, panics and blocking, not services. Bloodlust builds a driver for each reviewed stable compiler |
| [Candor](https://github.com/tombaldwin/candor-rust/tree/1df5d579dd6a324631b39c7147cdda6e198357c2) | [MIT OR Apache-2.0](https://github.com/tombaldwin/candor-rust/blob/1df5d579dd6a324631b39c7147cdda6e198357c2/Cargo.toml#L1-L30) | Also separates effects from uncertainty. It [infers them from source](https://github.com/tombaldwin/candor-rust/blob/1df5d579dd6a324631b39c7147cdda6e198357c2/crates/candor-scan/src/collector.rs#L184-L240) with a broader set of effects |
| [Cackle 0.2.0](https://docs.rs/crate/cackle/0.2.0/source/src/checker.rs) | MIT OR Apache-2.0 | Permissions for whole packages, taken from symbols. It complements contracts for single functions |
| [Sovereign SDK lints](https://github.com/Sovereign-Labs/sdk-lints/blob/a15729d955b11dda1e088789da1f6bf9e34143a3/src/lib.rs#L48-L105) | None found | Reports drops of marked types. A forgotten value has no drop to report, so Bloodlust requires a receipt instead |
| [Humpty Dumpty](https://github.com/Manishearth/humpty_dumpty/blob/4dbef10a38424eb85c79843a3666ee096c043078/src/lib.rs#L1-L58) | [MPL-2.0](https://github.com/Manishearth/humpty_dumpty/blob/4dbef10a38424eb85c79843a3666ee096c043078/Cargo.toml) | Early compiler plugin for linear types, built on compiler features that no longer exist |
| [linear_type 0.8.0](https://docs.rs/crate/linear_type/0.8.0/source/src/lib.rs#343) and [drop_bomb 0.1.6](https://docs.rs/crate/drop_bomb/0.1.6/source/src/lib.rs#110) | MIT OR Apache-2.0 | Panic when a value is dropped too early. Forgetting the value avoids the panic, and the compiler reports neither |
| [generativity 1.2.1](https://docs.rs/crate/generativity/1.2.1/source/src/lib.rs) | MIT OR Apache-2.0 | Unique lifetimes as a library. `linear::run` gets one from its closure and needs no unsafe code |
| [allocation-counter 0.8.1](https://docs.rs/crate/allocation-counter/0.8.1/source/src/allocator.rs) | MIT/Apache-2.0 | Counts per thread in front of the system allocator. `Counting` wraps the allocator that the application chose, and restores its state after a panic |
| [assert_no_alloc 1.1.2](https://docs.rs/crate/assert_no_alloc/1.1.2/source/src/lib.rs) and [stats_alloc 0.1.10](https://docs.rs/crate/stats_alloc/0.1.10/source/src/lib.rs) | BSD-1-Clause and MIT | The first can be switched off in release builds. The second counts for all threads together |

[Rules and limits](rules-and-limits.md#dependencies-and-licenses) lists the crates that Bloodlust does depend on.
