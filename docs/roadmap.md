# Roadmap

Bloodlust brings strengths of the [Blood](https://github.com/anomalyco/blood) programming language to Rust: a function says what it may do and how much, and the claim is checked. The aim is to catch costly mistakes that hide several calls away or arrive with a later edit.

**Work after 0.4 has no dates.** First come results for functions without a contract, contracts suggested from them, and rejecting a change that loses a result you chose to keep. The other entries for 0.5 to 0.7 are ideas that wait until a real project needs them. Nothing here is available before its release is in the [changelog](../CHANGELOG.md).

| Version | What it adds |
|---|---|
| **0.2** | Standard `Vec` and `Box` on a fixed buffer without heap use, a checker that follows the actual allocator of a collection, and Cargo features for picking single capabilities |
| **0.3** | Contracts on methods and generic functions, budgets for buffer copies and for steps of work, and upper bounds on allocations from the checker. The run-time guard enforces the limits on allocations and bytes, and panics after a call that went over |
| **0.4** | Values that must be finished on every normal path, wherever they go, `no_block`, `no_panic`, conditions on inputs and results, checks for hidden sources of different results between runs, and stack budgets |
| **0.5** | [Results for functions without a contract](#results-without-a-contract), also inside `async` functions, and what a change did to them. Services passed in and replaced in tests, limits on the errors that a function can return, dependencies that use a service they were not granted, and suggested contracts |
| **0.6** | Rejecting a change that loses a result you chose to keep, a study of async tasks that nobody waits for, limits for work in loops, finding regressions in allocations, copies, steps and instructions, and a list of the tests that a change can affect |
| **0.7** | Contracts and budgets across Rayon and async tasks, then one contract for run-time checks and for provers such as Kani and Verus |

## Priorities

The order follows one question: which mistakes get past the compiler, Clippy, the tests and a review when an agent writes most of the code? Such mistakes can sit in a rare path or several calls away from the edit. Text that an agent has to write counts little. Declarations that can become wrong, unclear errors and slow checks count more.

### Available now

All of this is on crates.io. Entries marked 0.4 need that version or a later one.

| Capability | What it catches | State |
|---|---|---|
| Service effects | A helper that starts to read the clock, a file or the network | Published. Services passed in and results without a contract follow in 0.5 |
| Values that must be finished | An early `?` that skips the final flush, join or commit | Published for values lent to a closure. Everywhere else in 0.4, for normal paths. It can also report a container that is empty |
| `no_alloc` | An allocation that only a long input triggers | Published |
| `no_block` | A lock or a file read below a callback that must not wait | Published in 0.4 |
| `no_panic` | An index, an `unwrap` or a formatter that can panic in a rare path. Needs the linked program | Published in 0.4 |
| Conditions on inputs and results | A wrong assumption between two functions, when the call runs | Published in 0.4 |
| Allocation and copy budgets | One more `clone` or `collect` after a later edit | Published. The checker enforces copy limits. The run-time guard enforces allocation limits above zero. Limits for loops follow in 0.6 |
| Sources of different results | The order of a hash map in an export | Published in 0.4 |
| Step budgets | A retry loop that skips its charge | Published. Totals follow in 0.6 |
| Stack budgets | A large frame on a small worker stack. Needs the linked program | Published in 0.4 |
| Scratch memory | Temporary data on the heap. Lists and boxes in a fixed buffer let such code pass `no_alloc` | Published |

### Work that remains, in order

1. **Results for every function (0.5).** One pass over the crate shows allocations, copies and services without a contract. A comparison with a saved report comes first in the output. It names the first call that changed and anything the checker can no longer follow, and does not fail the check
2. **The same results inside `async` functions (0.5).** Today a contract refuses them. The checker will look at three things separately: creating the future, running it between its waits, and dropping it early. Each clause opens for `async` functions only when it gives useful answers on real handlers. Calls that Tokio makes through function pointers still leave gaps, so `no_block` can take longer than the others
3. **Services passed in and replaced in tests (0.5).** Catches a function that reads the real clock although the caller supplied one
4. **Limits on returned errors (0.5).** A contract names the variants of your existing error enum that can leave a function. The checker follows `?`, `From`, `map_err` and `match`, and drops a case on each path that handles it. The list is an upper bound: a listed error need not occur. The Rust type stays the same, so a caller's `match` still needs an arm for each variant or a wildcard. This ships only if it finds something useful in several unrelated libraries
5. **Dependencies that use a service they were not granted (0.5).** Shows the call path, and names every call it could not follow. It is not an approval
6. **Suggested contracts (0.5).** On request, and last, because a correct suggestion can still preserve a mistake
7. **Rejecting lost results (0.6).** Only for the results you chose to keep
8. **Async tasks that nobody waits for (0.6).** A study first. A `timeout` that owns a task handle leaves the task running, and so can a request that is cancelled while it waits. The check has to tell a lost task from one that was handed over, and has to find more than ordinary tests do
9. **Limits for loops and totals for steps (0.6)**
10. **Measured regressions and affected tests (0.6).** Allocations, copies, steps and instructions are compared through existing benchmark tools. The list of affected tests is advice: it shows what it would skip and still runs everything
11. **Contracts across tasks (0.7).** One service and one shared budget across Rayon and async tasks, also after a cancellation
12. **One contract for several provers (0.7).** Optional for users of the library

Approval of all services of a whole program has no version. It needs an answer for every call, and none of three programs in an early test had one.

### Not planned

- **An async runtime or task scopes of its own.** Tokio, Rayon, `futures` and `tokio-util` have them. The [skill for coding agents](../README.md#skill-for-coding-agents) explains who should wait for a task and who should stop it
- **A macro language for errors.** `match`, [`thiserror`](https://docs.rs/thiserror) and [`error_set`](https://docs.rs/error_set) cover the syntax, and the planned check works on the enums they produce
- **A `Scratch` that falls back to the heap.** Its fixed size is the guarantee

### Speed

A limit keeps a program from getting worse. It does not make the program fast. In four trials on real applications, the one clear gain came from a time profile, not from the checker. A contract can protect such a gain afterwards.

One small trial has covered programs that were written with Bloodlust from the start. Agents wrote the same program, which groups and sums a table, from different instructions, one agent for each. General advice on fast Rust made the largest difference. Bloodlust gave no clear gain in speed, and one task on a busy machine cannot settle the question.

A comparison should come before any larger checker. It would start with deliberate mistakes in the same code, to see which ones only Bloodlust finds. Then agents would get the same tasks and later changes with guidance alone, with the library, and with the checker. It would count the mistakes that got through and the unfinished tasks, and measure the time for each edit and the speed of the result. If good guidance alone prevents as many mistakes, that speaks against a larger checker.

An optional prelude with fast default types needs a test of its own, against the standard types and against direct use of the same crates. It has no version until then.

## Results without a contract

The checker starts at each function with a contract and follows everything it calls. It will show the same facts for functions that have no contract, so you can see what your code does before you decide what to promise.

| Planned | What the checker does today | What is missing | Version |
|---|---|---|---|
| Find the functions that allocate | Follows allocations through all calls below a contract | An answer for every function in the crate | 0.5 |
| Find hidden copies and where they come from | Shows call paths to buffer copies below a contract | An answer for every function, with each copy listed once and the functions that reach it | 0.5 |
| Look inside `async` functions | Refuses them | Separate results for creating a future, running it and dropping it | 0.5 |
| Find the services that a function needs | Compares the services used below a contract, also through helpers, with the declared ones | The needed services of every function | 0.5 |
| Suggest contracts | Nothing | Contracts that already pass the check for this build | 0.5 |
| Find limits for allocations, copies and steps | Gives an upper limit for heap requests and copies when no loop or recursion repeats them. Checks that loops are charged as steps, without a total | Limits for loops with a known number of rounds or one that depends on the input, and a total for steps | 0.6 |
| Show what a change did to the results | Nothing | A comparison with a saved report, as information | 0.5 |
| Reject a change that loses a guarantee | Fails when code breaks its contract or when a contract differs from the reviewed file | The same protection for functions without a contract, for the results you chose to keep | 0.6 |

A suggested contract contains only what already passes the check, and lists the assumptions behind it. If the checker cannot follow something, the result stays unknown and says why. An unknown never turns into a suggestion. You decide which contracts to add.

The results will have a documented JSON form with source positions and function names, so profilers and other performance tools can use them. Bloodlust does not sample CPU time, rank hotspots or recommend optimizations.

## Principles

- Build what existing crates cannot give on their own, and work with them for the rest. Rayon, Tokio, proptest, Loom, Criterion, bumpalo and others are used, not replaced
- The stable library works without the checker and without any prover
- Every result says what it is: a type guarantee, a static finding, a proof, a check within bounds, a run-time result, or unknown
- A check that was asked for never disappears silently
- The memory safety of the library and the logic of the checker are formally verified step by step, and each proof says what it covers
