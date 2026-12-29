# Consumers

These packages use `bloodlust` the way another project would. They form their own workspace with their own lockfile, and most import the crate under another name.

| Package | Shows |
|---|---|
| `frame-demo` | The small public example |
| `system-demo` | Counting in front of the system allocator |
| `frame-renderer`, `scene`, `palette` | A frame drawn through two crates without allocation. The `inject-*` features hide a file read, a clock read or an allocation behind a branch that ordinary samples never take |
| `clock-control` | Generic functions and methods with fixed and host clocks, caller bounds, callback counts, destructors and private dispatch |
| `exporter` | A file that appears only after finish, and disappears after abort |
| `feature-selection` | `no_alloc` with only `contract`, nested calls with and without `runtime`, fixed storage, heap requests, an unknown call, and a `runtime` limit without the feature it needs |
| `bounded-transform`, `transform-dep` | Positive, zero and measured budgets with `runtime`, also across threads |
| `scratch-memory` | Temporary space borrowed from one buffer. The library holds its contract, and the binary allocates inside one |
| `packet-agent`, `packet-codec` | Stack limits in an application and its library. The second program has the limits that are exceeded or have no bound, and the third has `no_panic` with and without a pass |
| `conditional-growth` | A contract that holds on one path only |
| `fixed-storage` | Vectors and boxes on fixed storage without the heap. Its program has allocators that only look like fixed storage |
| `cache-key` | Cache keys of a proxy. Lists of different types and a batch of results share one `Scratch` buffer. Its program has the mistakes that undo this |
| `dependency-mix` | A size check and an undeclared clock read alongside third-party dependencies, including `thiserror` 2.0.21. The matrix requires clean builds with and without the checker |
| `stable-only-violation` | A broken contract that stable Rust builds and runs |
| `static-matrix/clean` | Contracts that hold |
| `static-matrix/effects` | Contracts that each reach one forbidden operation |
| `static-matrix/incomplete` | Contracts that cannot be judged completely |
| `static-matrix/variation` | Contracts with `deterministic` on sources of variation in calls, statements, callbacks and a dependency, next to about 170 ordinary operations that pass, some of them from `arrayvec` and `either` |
| `static-matrix/waiting`, `static-matrix/engine` | Contracts with `no_block` on operations that wait, on ordinary code that does not, and a dependency that waits in a helper and a destructor |
| `static-matrix/maps`, `static-matrix/hashbrown` | Map and set growth, seeding, recoverable allocation failure, user destructors and a dependency with the same name as a system library |
| `static-matrix/duties`, `static-matrix/helper` | About 350 small functions around a `Duty`. The module of each one says whether the value is dropped, given away, out of sight or kept. `everyday` has ordinary correct programs, `refused` the correct ones that the check cannot prove, and the helper is a library that hides what it does |
| `static-matrix/handles` | The same for `JoinHandle` and `BufWriter`, which the manifest asks for |
| `static-matrix/received` | A crate that never names a `Duty`. The helper creates them and hands them to its code |
| `static-matrix/rust-101` | Hash map and set lookups, calls through trait objects, foreign calling conventions, optimization attributes and library operations in Rust 1.101 |

Each `expect.json` is the reviewed inventory of one target. [`checker/tests/e2e_matrix/controls.rs`](../checker/tests/e2e_matrix/controls.rs) states which contracts must fail, with which code and through which calls.

Run these from the repository root. The second one needs the [development installation](../docs/pin-upgrade.md#steps) in `BLOODLUST_PIN_HOME` and an installed stable toolchain.

```sh
cargo test --manifest-path fixtures/Cargo.toml --workspace --locked

RUSTUP_HOME="$BLOODLUST_PIN_HOME" RUSTC_BOOTSTRAP=bloodlust_driver cargo +1.101.0 test --manifest-path checker/Cargo.toml \
  --all-features --test e2e_matrix --locked -- --nocapture
```

A new contract needs a row in its `expect.json`, a control in `controls.rs` and a higher count in `checker/tests/e2e_matrix.rs`. The matrix fails when one of them is missing.

The functions in `duties`, `handles` and `received` have no contracts. A new one needs the right module and a higher count, see [`duties.rs`](../checker/tests/e2e_matrix/duties.rs).

[`counts`](counts/src/main.rs) runs the allocation controls with the meter and records logical copies and buffer moves. The checker tests compare the observations with both [upper bounds](../docs/counts.md) in dev and release.
