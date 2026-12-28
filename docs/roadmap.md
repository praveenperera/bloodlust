# Roadmap

Bloodlust brings strengths of the [Blood](https://github.com/anomalyco/blood) programming language to Rust: a function says what it may do and how much, and the claim is checked. This page lists what is planned. Order and content can change, and nothing here is available before its release is in the [changelog](../CHANGELOG.md).

| Version | What it adds |
|---|---|
| **0.2** | Standard `Vec` and `Box` on a fixed buffer without heap use, a checker that follows the actual allocator of a collection, and Cargo features for picking single capabilities |
| **0.3** | Contracts on methods and generic functions, budgets for buffer copies and for steps of work, and allocation limits that are proven before the program runs |
| **0.4** | `no_panic`, `no_block`, stack budgets, checks for hidden sources of different results between runs, values that must be finished wherever they go, and conditions on inputs and results |
| **0.5** | Policies for the services that each dependency may use, services passed in and replaced in tests, the exact set of errors a function can return, and [results for functions without a contract](#results-without-a-contract) with suggested contracts |
| **0.6** | Running only the tests that a change can affect, finding regressions in allocations, copies, steps and instructions, limits for work in loops, and rejecting a change that loses an established result |
| **0.7** | One contract for run-time checks and for provers such as Kani and Verus, and contracts and budgets across Rayon and async tasks |

## Results without a contract

The checker starts at each function with a contract and follows everything it calls. It will show the same facts for functions that have no contract, so you can see what your code does before you decide what to promise.

| Planned | What the checker does today | What is missing | Version |
|---|---|---|---|
| Find the functions that allocate | Follows allocations through all calls below a contract | An answer for every function in the crate | 0.5 |
| Find hidden copies and where they come from | Shows call paths to buffer copies below a contract | An answer for every function, with each copy listed once and the functions that reach it | 0.5 |
| Find the services that a function needs | Compares the services used below a contract, also through helpers, with the declared ones | The needed services of every function | 0.5 |
| Suggest contracts | Nothing | Contracts that already pass the check for this build | 0.5 |
| Find limits for allocations, copies and steps | Gives an upper limit for heap requests and copies when no loop or recursion repeats them. Checks that loops are charged as steps, without a total | Limits for loops with a known number of rounds or one that depends on the input, and a total for steps | 0.6 |
| Reject a change that loses a guarantee | Fails when code breaks its contract or when a contract differs from the reviewed file | The same protection for accepted results of functions without a contract | 0.6 |

A suggested contract contains only what already passes the check, and lists the assumptions behind it. If the checker cannot follow something, the result stays unknown and says why. An unknown never turns into a suggestion. You decide which contracts to add.

The results will have a documented JSON form with source positions and function names, so profilers and other performance tools can use them. Bloodlust does not sample CPU time, rank hotspots or recommend optimizations.

## Principles

- Build what existing crates cannot give on their own, and work with them for the rest. Rayon, Tokio, proptest, Loom, Criterion, bumpalo and others are used, not replaced
- The stable library works without the checker and without any prover
- Every result says what it is: a type guarantee, a static finding, a proof, a check within bounds, a run-time result, or unknown
- A check that was asked for never disappears silently
- The memory safety of the library and the logic of the checker are formally verified step by step, and each proof says what it covers
