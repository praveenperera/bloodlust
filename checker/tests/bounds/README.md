# Checking event bounds

The [bound engine](../../src/bounds.rs) counts requests, logical buffer copies and relocations separately. Each summary gives two sets of bounds.

- `prefixes` covers every finite part of an execution from entry. This includes work before a panic or an infinite loop and work during cleanup.
- `returns` covers only executions that reach a normal return. `Returns::Never` means that no such path exists. A return with zero events is a separate result. The entry cannot use its own guard to prove that the guard will pass.

For example, a caller can invoke a helper with a limit of four requests twice and then return. If the helper can allocate in a loop, the caller can still establish at most eight requests on normal return. The helper can make more before a panic, so the caller has no finite bound on all prefixes. These counts say nothing about bytes, machine instructions or elapsed time.

## Input

Use one instance graph. Give `Program::new` each body once, with block zero as its entry. A local destination names the same function and an existing block. Calls refer to instances by their graph indices. Keep the map that issued the indices with the graph. A missing body can return or unwind, can hide all four facts and never establishes a successful charge.

Split a block at each call, destructor, operation that can unwind, and tick. Give each block the source position of its transfer. Add one count per event, in execution order. An unknown names each fact that the operation can hide. Include all possible transfers even when the operation is unknown. For a tick, only the edge on which the caller's budget loses at least one unit is a success. A failed or zero charge, or a charge to a new local budget, cannot break a cycle. Represent those paths with ordinary edges.

Use a callee's request limit only for a region that the guard covers completely. Put parameter drops and other work outside the window in separate blocks, and include possible guard panics. If coverage cannot be established, omit the limit. For example, a callee with a limit of one can make two requests and panic. The [guard](../../../src/meter.rs) restores state on unwind without checking the limit. A caller that then makes one request in cleanup needs a bound of at least three.

## Analysis

`analyze` computes all summaries together. Query `summary` for a single instance and `unticked` for all reachable regions with cycles that can skip a charge. Each region gives a closed walk and every transfer on such a cycle. Overlapping cycles can number exponentially many. The transfer list represents them together. A walk that descends into another frame without returning identifies recursion. Use `Program::block` to find the source positions.

For each block, the engine considers a normal exit, an unwind exit and a prefix. A call can stop within the callee or take a continuation after its matching exit. A least fixed point finds the possible exits, first with all edges and then without successful ticks. This prevents a returning path that always charges from hiding an uncharged unwind path, or a diverging call from reaching dead code.

Each productive alternative adds its local cost to at most two child counts. Alternatives take the maximum. Within a strongly connected component, all maxima coincide because each child contributes a nonnegative cost. Repeating an internal edge with positive surrounding work gives no finite bound. A rule with two internal children can repeat positive work from a base case. Without either source of growth, removing the internal edges leaves the maximum unchanged. A zero-cost loop can thus have a finite count and still fail the step check. Overflow and unknown information have separate results.

For a completed normal call, use the smaller of the proven request count and the enforced limit. A helper that proves two requests with a limit of 100 costs two. A repeated or overflowing count can use the limit. Missing information stays unknown on the paths it affects.

The first allocation pass ignores all limits. In the second pass, a call within a recursive component can use the first pass and the guard independently. This avoids assuming a result that depends on the call itself. Between components the callee is already solved, so a tighter nested limit also reaches the caller. Several guards in the same recursive component can give a conservative estimate because the first pass cannot rely on any of them.

The construction uses a fixed number of iterative graph traversals. Its expected work and space are linear in the descriptions, events and edges. A branch with many successors becomes possible on the first successful successor. Alternatives that need two children occur only at calls, with a fixed number of alternatives. Each summary lookup takes constant time. Listing regions expands the shared lists reachable from that entry.

## Reproduce

Run these commands from the repository root.

```sh
cargo +stable test --manifest-path checker/Cargo.toml --locked --test bounds
bash checker/tests/bounds/verify.sh
cargo +stable test --manifest-path checker/Cargo.toml --locked --release --test bounds scale::scale -- --ignored --nocapture
```

The verification script needs Kani and Lean on the search path. It runs the checks in a temporary copy and requires each deliberate fault to produce a counterexample.

| Evidence | Scope |
|---|---|
| Kani 0.68.0, proof of [production decisions](../../src/bounds/algebra.rs) | All pairs of 64-bit counts, overflow, unknown precedence, the minimum on guarded returns and the component update with zero, one or two internal children. Evidence payloads are opaque. No loop bound is needed. |
| Lean 4.37.1, [model proof](Bounds.lean) | For every finite derivation, local upper bounds imply a global upper bound, assuming each completed guarded call respects its limit. This applies to both prefixes and returns. A missing fact propagates along any path if it propagates across each edge. Every edge on a tick-free cycle is reported if ranks never increase and every equal-rank edge is reported. |
| [Component check](../../src/bounds/tests.rs), exhaustive within bounds | All 65,536 directed graphs on four labeled vertices, including self-loops. An independent search checks component membership and the order of dependencies. |
| [Replay](../../src/bounds/tests.rs), bounded check | The production solver supplies the local obligations to the same Lean predicates on 64 programs. This checks the connection on those inputs. The model assumes the translation to path alternatives, exit feasibility, edge labels, local facts and ranks. |
| [Independent search](search.rs), tests | 12,000 small programs with an explicit call stack, then 2,000 with recursive calls and work before or after a call. The searches check 44,000 entries. |
| [Scaling](scale.rs), measurement | Three trials each at one quarter, one half and all of 50,000 instances and 250,000 calls. Every function has a loose limit. The timed interval resolves the input, computes summaries and checks both sets of bounds for every entry. |

The searches must detect lost events, ignored success, a charged failure, a wrong unwind exit, a guaranteed charge invented for a callee, an ignored limit, a lost unknown, wrapping addition, lost recursive growth, choosing the higher charge and using prefix counts for returns. Separate mutations exercise each Kani harness and each Lean replay predicate.

The proofs do not establish that the compiler supplied every fact or that the Rust graph algorithms satisfy the model on every input.
