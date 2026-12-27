# What is proven about the checker

`cargo bloodlust check` works in two steps. A compiler driver first writes down which function calls which, and what each function does. The analysis then decides from that graph whether each contract holds. The second step is proven: **it cannot lose a fact that the graph contains.** The first step is tested, not proven.

The proofs use [Verus](https://github.com/verus-lang/verus). They read the source files that ship, [`graph.rs`](../checker/src/graph.rs), [`policy.rs`](../checker/src/policy.rs) and [`report.rs`](../checker/src/report.rs), not a copy or a model of them. They hold for graphs of every size.

## What is proven

| Property | In plain words |
|---|---|
| Soundness | A contract passes only when nothing it can reach uses an undeclared service, does something unknown that the contract depends on, or allocates under a limit of zero. Destructors, cleanup after a panic, and functions that call each other in a circle are included |
| Exactness | Every reported problem exists. Its example path starts at the contract, each step is a call in the graph, and the last function does what the finding says. The note on running out of storage is just as exact |
| Real places | Each path marks a call or operation in the checked crate. From that point to the fact the path never enters that crate again. This includes paths that reach a local closure through a library. Each step reports the owner of the callee in the graph |
| Complete places | Before the display limit, every reachable local observation of the fact and every local call with a path to the fact through dependencies alone has a place. Combining instances with the same identity cannot lose a different identity |
| Termination | The analysis ends for every graph |
| Order | Listing functions, calls or facts in another order, or listing some twice, changes neither the verdict nor the facts nor the set of findings |
| Incomplete graphs | A graph is refused when it calls a function that was never added, or has a function that was never described. A function cannot be described twice. A part that the driver did not follow is an unknown, and a contract that reaches it does not pass |
| Stored reports | The verdict always follows from the findings, and the findings always follow from the facts. A report that is read back from its file is refused when they disagree |

An unknown about allocation alone does not fail a contract that sets no limit of zero, because such a contract does not promise anything about it at compile time.

The proofs cover both forms of `no_alloc`. They check that each selects a zero limit for analysis and that only `no_alloc(static)` selects the checker-only mode. Tests cover the macro expansion and the text and JSON that identify the mode.

A pass also means the reverse: a contract that is satisfied by the graph always passes.

## How the checker finds the places

The driver supplies the owner of each body and an identity for each positioned operation. It combines the original span with the operation in the generic body, before substituting concrete types. For example, a loop can call both `into_iter` and `next` at the same span. Without a position the analysis uses the visit and the index in the list of calls or operations.

For each fact a reverse search starts at the external bodies that have it. A mark means that a chain of real calls with strictly decreasing distances leads to the fact without entering local code. Every external caller of a marked node gets a mark. By induction over the length of a path, every external path to the fact starts at a marked node.

A forward search visits all functions reachable from the contract. In each local body the checker takes every direct observation and each call to a marked node. The proof checks that adding a place keeps all earlier places, including when a shorter route replaces the previous one. It checks the path through each selected place and the limit on the number of paths. The limit applies after the search.

## What is not proven

- **The graph itself.** If the driver misses a call or a fact, the analysis cannot know. The driver is covered by tests on real programs
- **The rules about the standard library.** They are reviewed by people. A wrong rule gives a wrong fact. [Rules and limits](rules-and-limits.md) lists them
- **Uniqueness of the count and shortest distances.** The proof covers inclusion of every place. A separate implementation walks forward from each call on 5,000 generated graphs and compares the distinct places, counts and path lengths. A test checks that a normal drop wins a tie with its cleanup copy in both orders. Other ties can depend on the order of calls. Tests also check the counts of rule hits
- **Compiler names, owners and place identities.** The proof starts with the graph that the driver supplies. Tests on real reports check calls in a macro and a loop, drops of the same and different types at one closing brace, generic calls across instances and a dependency called by the standard library
- **The text format of a report and the exit status of the command.** Both are tested. A stored report can be changed into another report that agrees with itself, so it is no protection against someone who edits it on purpose
- **Running out of memory.** The analysis then stops without a verdict

A target without any contract passes, because there is nothing that could fail.

## What the proofs assume

- Verus and its solver are correct, and so is the Rust compiler
- The descriptions of `Vec`, `VecDeque`, `BTreeSet` and other standard types that come with Verus are right
- Two small types are ordered consistently, so that a sorted set can hold them. The order is generated by the compiler. A test checks it for every possible value
- A sorted set that was read from a file is a normal sorted set
- Generated equality compares every field, and a generated copy equals its original
- The count of rule hits, which has no influence on a verdict, does not disturb the analysis

[`trusted.txt`](../proofs/checker/trusted.txt) lists every place where the code tells Verus to believe something. The proof run fails when that list changes.

## Running the proofs

```sh
just prove-checker
```

This needs the Verus release that the command names when it is missing, and stable Rust. The proofs are not part of `just accept`, because most contributors do not have Verus. Nothing is reported as proven when a tool is missing.

The run also puts deliberate defects into copies of the real code, such as an analysis that skips destructors. [Each one](../proofs/checker/mutations) has to break the proof of the function it is in, otherwise the run fails. A few of them claim something false at the end of an important function, which shows that the assumptions do not contradict each other there.

The annotations in the source files are only visible to Verus. An ordinary build ignores them and needs none of its crates.
