# Roadmap

Bloodlust brings strengths of the [Blood](https://github.com/anomalyco/blood) programming language to Rust: a function says what it may do and how much, and the claim is checked. This page lists what is planned. Order and content can change, and nothing here is available before its release is in the [changelog](../CHANGELOG.md).

| Version | What it adds |
|---|---|
| **0.2** | Standard `Vec` and `Box` on a fixed buffer without heap use, a checker that follows the actual allocator of a collection, and Cargo features for picking single capabilities |
| **0.3** | Contracts on methods and generic functions, budgets for buffer copies and for steps of work, and allocation limits that are proven before the program runs |
| **0.4** | `no_panic`, `no_block`, stack budgets, checks for hidden sources of different results between runs, values that must be finished wherever they go, and conditions on inputs and results |
| **0.5** | Policies for the services that each dependency may use, services passed in and replaced in tests, and the exact set of errors a function can return |
| **0.6** | Running only the tests that a change can affect, and finding regressions in allocations, copies, steps and instructions |
| **0.7** | One contract for run-time checks and for provers such as Kani and Verus, and contracts and budgets across Rayon and async tasks |

## Principles

- Build what existing crates cannot give on their own, and work with them for the rest. Rayon, Tokio, proptest, Loom, Criterion, bumpalo and others are used, not replaced
- The stable library works without the checker and without any prover
- Every result says what it is: a type guarantee, a static finding, a proof, a check within bounds, a run-time result, or unknown
- A check that was asked for never disappears silently
- The memory safety of the library and the logic of the checker are formally verified step by step, and each proof says what it covers
