# Checking event bounds

The [bound engine](../../src/bounds.rs) counts requests, logical buffer copies and relocations separately. Each summary gives two sets of bounds.

- `prefixes` covers every finite part of an execution from entry. This includes work before a panic or an infinite loop and work during cleanup.
- `returns` covers only executions that reach a normal return. `Returns::Never` means that no such path exists. A return with zero events is a separate result. The entry cannot use its own guard to prove that the guard will pass.

For example, a caller can invoke a helper with a limit of four requests twice and then return. If the helper can allocate in a loop, the caller can still establish at most eight requests on normal return. The helper can make more before a panic, so the caller has no finite bound on all prefixes. These counts say nothing about bytes, machine instructions or elapsed time.

## Input

Use one instance graph. Give `Program::new` each body once, with block zero as its entry. A local destination names the same function and an existing block. Calls refer to instances by their graph indices. Keep the map that issued the indices with the graph. A missing body can return or unwind, can hide all four facts and never establishes a successful charge.

Split a block at each call, destructor, operation that can unwind, and tick. Give each block the source position of its transfer. Add one count per event, in execution order. An unknown names each fact that the operation can hide. Include all possible transfers even when the operation is unknown. For a tick, only the edge on which the caller's budget loses at least one unit is a success. A failed or zero charge, or a charge to a new local budget, cannot break a cycle. Represent those paths with ordinary edges.

`Steps::Metered` says every reachable cycle crosses a marked success. A loop can create a fresh `Steps::new(1)` on each iteration and call a shared helper that always ticks its argument. The helper's success alone cannot show that the loop spends the contract caller's budget. The driver must report budget creation separately throughout a steps contract and establish that each marked spend uses the caller's finite budget or one of its loans.

Give a guarded region a `ReturnBudget { limit, failure }` only when the [guard](../../../src/meter.rs) covers the whole region. Each `End::Return` then represents the check. The engine also follows the local `failure` block with the full cost before the check. The block can start cleanup, resume unwind or stop. It cannot return through the same guard. An earlier panic follows its own unwind edge without a check. The engine conservatively includes failure even if it cannot prove that the limit can be exceeded.

For work outside the guard, intern the guarded region separately and call it from an unguarded wrapper. Put each parameter drop on the wrapper's normal and unwind continuations, once per path. For example, two requests under a limit of one can cause a panic. With `End::Unwind` as the failure block and one request in the wrapper's cleanup, the prefix costs three. If coverage cannot be established, omit the limit and include all possible transfers explicitly.

## Analysis

`analyze` computes all summaries together. Query `summary` for a single instance and `unticked` for all reachable regions with cycles that can skip a charge. Each region gives a closed walk and every transfer on such a cycle. Overlapping cycles can number exponentially many. The transfer list represents them together. A walk that descends into another frame without returning identifies recursion. Use `Program::block` to find the source positions.

For each block, the engine considers a normal exit, an unwind exit and a prefix. A call can stop within the callee or take a continuation after its matching exit. A least fixed point finds the possible exits, first with all edges and then without successful ticks. This prevents a returning path that always charges from hiding an uncharged unwind path, or a diverging call from reaching dead code.

Each productive alternative adds its local cost to at most two child counts. Alternatives take the maximum. Within a strongly connected component without internal limits, all maxima coincide because each child contributes a nonnegative cost. Repeating an internal edge with positive surrounding work gives no finite bound. A rule with two internal children can repeat positive work from a base case. Without either source of growth, removing the internal edges leaves the maximum unchanged. A zero-cost loop can thus have a finite count and still fail the step check. Overflow and unknown information have separate results.

For a completed normal call, use the smaller of the proven request count and the enforced limit. A helper that proves two requests with a limit of 100 costs two. A repeated or overflowing count can use the limit. Missing information stays unknown on the paths it affects.

Solve components in dependency order. For each component, keep the finished values of all lower callees and first ignore only its internal guards. This gives an independent bound. If it is at most the smallest internal limit, no guard changes the result. Otherwise [refine the component](../../src/bounds/guarded.rs) as follows.

1. A zero limit contributes zero after missing facts have propagated. For every other edge, determine whether the work around its child can be positive. This includes work from a sibling that can complete.
2. For a guard of size `L`, consider links that pass at least `L` when given that much. If the guarded link is on a cycle in a component with positive surrounding work on an internal link, the count equations can reach `L`. Each trip through that work adds at least one until the count reaches `L`. Every link in the component preserves at least that much thereafter. The completed call can therefore contribute exactly `L` in these equations. This argument uses finite expansions of the recursive calls. It does not require the program to have a real input that achieves the bound.
3. Replace those contributions with constants. In any remaining component with an internal guard, a positive cycle would have reached the smallest limit in step 2. The remaining links can only forward a count or reduce it. Propagate the largest pending count first. No later path can increase it.

For the same paths, adding or lowering a limit cannot raise a return bound. Adding a new panic path can change which paths reach a return, for example when a caller catches the panic and does extra work.

The engine divides the range of limits in half at each step and contracts components for the lower half. Each link goes to one subproblem per level, at most 64 splits. A radix queue handles the forwarding links with at most 65 bits per count, including overflow and repetition. Work and space stay linear for fixed-width counts. Each summary lookup takes constant time. Listing regions expands the shared lists reachable from that entry.

## Reproduce

Run these commands from the repository root.

```sh
cargo +stable test --manifest-path checker/Cargo.toml --locked --test bounds
just prove-bounds
cargo +stable test --manifest-path checker/Cargo.toml --locked --release --test bounds scale::scale -- --ignored --nocapture --test-threads=1
```

The proof recipe needs Kani 0.68.0 with CBMC 6.11.0 and Lean 4.37.1 on the search path. It runs the checks in a temporary copy and requires each deliberate fault to produce a counterexample.

| Evidence | Scope |
|---|---|
| Kani 0.68.0, proof of [production decisions](../../src/bounds/algebra.rs) | All pairs of 64-bit counts, overflow, unknown precedence, the minimum on guarded returns and the component update with zero, one or two internal children. Evidence payloads are opaque. No loop bound is needed. |
| Lean 4.37.1, [model proof](Bounds.lean) | For every finite derivation, local upper bounds imply a global upper bound, assuming each completed guarded call respects its limit. This applies to both prefixes and returns. A missing fact propagates along any path if it propagates across each edge. Every edge on a tick-free cycle is reported if ranks never increase and every equal-rank edge is reported. |
| [Component check](../../src/bounds/tests.rs), exhaustive within bounds | All 65,536 directed graphs on four labeled vertices, including self-loops. An independent search checks component membership and the order of dependencies. |
| [Replay](../../src/bounds/tests.rs), bounded check | The production solver supplies the local obligations to the same Lean predicates on 96 programs, including 32 with two guarded recursive functions. The model assumes the translation to path alternatives, exit feasibility, edge labels, local facts and ranks. |
| [Independent search](search.rs), tests | 12,000 small programs with an explicit call stack, 2,000 with recursion and work before or after a call, and 2,000 recursive programs with three sets of limits each. The last search expands call trees to a fixed point and checks that adding or lowering a limit never raises the return bound. Together they check 74,000 entries. |
| [Scaling](scale.rs), measurement | Three trials each at one quarter, one half and all of 50,000 instances and 250,000 calls. One graph has a long chain with loose limits. The other has one recursive group with a different limit per instance. The timed interval resolves the input, computes summaries and checks the results for every entry. |

The searches must detect lost events, ignored success, a charged failure, a wrong unwind exit, a guaranteed charge invented for a callee, an ignored limit, a missing guard failure path, a lost unknown, wrapping addition, lost recursive growth, choosing the higher charge, using prefix counts for returns and assuming every recursive guard reaches its limit. Separate mutations exercise each Kani harness and each Lean replay predicate.

The proofs do not establish that the compiler supplied every fact or that the Rust graph algorithms satisfy the model on every input.
