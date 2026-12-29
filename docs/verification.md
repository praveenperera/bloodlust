# Verification

Bloodlust proves the parts where a mistake would stay hidden. The list says what is proven in the code, what in a model, and what is only tested.

- **The scratch allocator.** `Scratch` lends your storage to standard `Vec` and `Box` through unsafe code. A mistake there would corrupt memory in a program that has no unsafe code of its own
- **The analysis of the checker.** In `cargo bloodlust check`, a compiler driver first writes down which function calls which, and what each function does. The analysis then decides from that graph whether each contract holds. A mistake there would let a contract pass that does not hold. The driver is tested, not proven
- **The bounds of the checker.** The checker adds up copies and heap requests along every path and looks for cycles that spend no step. A mistake there would report a limit that is too low. The arithmetic and the decisions are proven in the code, the method in a model. The solver that connects them is tested
- **The accounting of `Steps`.** A mistake there would let a program do more work than its budget allows

The [stack bounds](architecture.md#stack-bounds-of-an-executable) of executables and the commands `build` and `verify` are tested, not proven. The tests build programs in many configurations, run their functions on a painted stack one instruction at a time, and compare the deepest use and every executed address with what the reader said. For each function, the first 4,000 instructions run one at a time, and the measured use covers each position of the stack pointer in them. After that, and for everything below the stack pointer, only changed paint counts. So the tests can miss space that is reserved late and never written, a read below the stack pointer, and any input that they do not try. They cover generated functions, generated assembly whose numbers depend on the path, and handwritten machine code with one mistake each.

The answers about `no_panic` are tested, not proven, too. Pairs of functions with and without a panic are built in eight ways, with and without unwinding, LTO, optimization and dynamic linking of the C library. Then each function runs, and a panic hook reports every panic that starts. No function with a pass may start one, and a finding whose lines are all known has to name each line that was seen. Generated functions with inputs chosen to panic go through the same comparison. Other tests replace `memcpy` or the allocator, import and define allocator hooks, supply an indirect function, imitate the names of panic functions, use another version of a reviewed library function, strip the file, or change the recorded addresses. The tests can miss a panic on an input that they do not try.

For `no_panic(if_valid)`, the generated programs run every byte input with a panic hook in release builds and in stripped builds with link-time optimization. Independent checks compare the calls with the input range, including overflow at its upper end. A conditional result must have no panic on any valid input. Every invalid input must still panic. The programs include equal names and condition text in separate modules, and a call that fails only in another function with the same guard.

For the commands, the tests try to get a pass from something other than the judged file: another compiler flag, a changed dependency, a changed or stripped program, an edited report, a second build at the same time, a limit that was raised, removed or never reviewed, a renamed function, a dynamic library, and two libraries with one crate name.

You need none of this to use the library or the command. The proofs add no dependency and no code to your build.

## What is proven

| Part | Property | How |
|---|---|---|
| Scratch | A block has the requested size and alignment, lies inside the buffer, and overlaps no other live block and no nested scope | Kani and Lean |
| Scratch | Growing and shrinking keep the common part of the old bytes. `grow_zeroed` and `allocate_zeroed` fill the rest with zeros. No byte outside the returned block changes | Kani, with a [limit](#limits-of-the-scratch-proofs) |
| Scratch | Freeing a block, `reset`, the end of a scope, scopes that end in another order and forgotten scopes never release storage that is still in use | Kani and Lean |
| Scratch | A request that fails changes nothing, and it fails only when there is no room or no free slot | Kani |
| Scratch | `used`, `peak` and `remaining` are exact, also across nested scopes | Kani and Lean |
| Scratch | No size, alignment or count overflows or underflows | Kani |
| Scratch | `try_push` and `try_box` keep every value, or return the one that did not fit. Reserving space never gives less than what was asked, and the list then owns exactly the block that the allocator has for it | Kani |
| Scratch | `try_extend` keeps every value that fits and returns the first one that does not with the rest. The length of the list is right each time the iterator runs, so also when it panics there | Kani, for [few values](#limits-of-the-scratch-proofs) |
| Scratch | `try_extend_from_slice` adds all values or none. No value counts before the last one is cloned | Kani, for [few values](#limits-of-the-scratch-proofs) |
| Checker | **Soundness.** A contract passes only when nothing it can reach uses an undeclared service, does something unknown that the contract depends on, or allocates under a limit of zero. A limit above zero without `runtime` needs a known count within it on every path. Destructors, cleanup after a panic, and functions that call each other in a circle are included | Verus |
| Checker | **Exactness.** Every reported problem exists. Its example path starts at the contract, each step is a call in the graph, and the last function does what the finding says. The note on running out of storage is just as exact. The graph judgment passes exactly when the graph satisfies the service and heap clauses | Verus |
| Checker | **Combined verdict.** A root passes if and only if it requests source checks, its graph judgment passes and the supplied evidence proves every requested limit on heap requests above zero without `runtime`, and every copy and step clause. The reader checks the stored findings against the same evidence, even for a failed root | Verus |
| Checker | **Real places.** Each path marks a call or operation in the checked crate. From that point to the fact the path never enters that crate again. This includes paths that reach a local closure through a library. Each step reports the owner of the callee in the graph | Verus |
| Checker | **Complete places.** Before the display limit, every reachable local observation of the fact and every local call with a path to the fact through dependencies alone has a place. Combining instances with the same identity cannot lose a different identity. This covers heap requests, copies and new budgets as well, when the contract limits them | Verus |
| Checker | **Termination.** The analysis ends for every graph | Verus |
| Checker | **Order.** Listing functions, calls or facts in another order, or listing some twice, changes neither the verdict nor the facts nor the set of findings | Verus |
| Checker | **Incomplete graphs.** A graph is refused when it calls a function that was never added, or has a function that was never described. A function cannot be described twice. A part that the driver did not follow is an unknown, and a contract that reaches it does not pass | Verus |
| Checker | **Stored reports.** The verdict always follows from the findings, and the findings always follow from the facts. The reader rejects a report when they disagree, or when a broken request or copy limit or a new budget names no place. It preserves the recorded scope and the operations left to the caller | Verus |
| Bounds | Adding, joining and comparing counts is right for all `u64` values. An overflow or an unknown never becomes a number | Kani |
| Bounds | A count that satisfies the local rules is an upper bound for every finite execution. A cycle without a successful charge is always reported | Lean, on a model. [Tests](../checker/tests/bounds/README.md#reproduce) compare the solver with it |
| Steps | [Each operation](steps.md#verify-the-accounting) spends exactly what it should, for every `u64` limit and balance. A loan cannot spend more than its parent has | Kani |
| Conditions | [Three functions](#conditions) satisfy their result checks for all allowed inputs in the stated ranges. Their callers meet the requirements | Kani |

- [**Kani**](https://model-checking.github.io/kani/) and [**Verus**](https://github.com/verus-lang/verus) prove the source that you compile, not a copy. Kani has bounds, which are listed below. Verus has none here, so its results hold for graphs of every size
- [**Lean**](https://lean-lang.org) proves a [description of the allocator](../proofs/scratch/lean/Scratch/Model.lean), a model. It has no bounds, but it is not the code

## The scratch allocator

### Why it needs two provers

Kani takes one operation at a time. It starts in any state that the rules of the allocator allow, runs the real function, and checks that the result follows the same rules. A proof about any allowed state holds after any number of operations.

Kani cannot name an unlimited number of blocks or scopes. It looks at the block in use, any other block and the last one. The model has complete lists instead. Lean proves that the same steps keep the rules for any number of blocks, siblings, nesting levels and operations.

Two rules are sums over all blocks or all nested scopes: there are never more live blocks than used bytes, and nested scopes never use more than their ranges. Kani assumes both at the start of an operation, and only the model proves that they always hold.

The model is a separate text, so it has to be tied to the code. A test records about 35,000 random operations of the real allocator, with every address, result and counter. The model repeats them and must agree on all of them. This comparison is a test, not a proof.

### Limits of the scratch proofs

- **Slots.** Kani proves which range a nested scope gets, and that releasing it is right, for up to four slots. Four is the default. The complete operations are proven with up to two slots. For more slots, only the model and the recorded operations cover it. Nothing else depends on the number of slots
- **Bytes.** For a buffer of any length at any address, Kani proves that a move copies exactly the common part from the old block to the new one, that zeroed growth fills exactly the rest, and that nothing else is copied or filled. For buffers of up to 2^46 bytes, it also proves that nothing else is written in any other way. What a copy and a fill do is taken from the standard library. For buffers of up to 16 bytes that start up to 4 bytes behind an aligned address, Kani runs the real copy and checks every byte
- **Nesting.** Kani proves the counters for up to three outer scopes. The loop over them does the same at every level, and the model covers any depth
- **Addresses.** Kani proves the position, alignment and padding of blocks, overflow, refusals and the counters of a scope for a buffer of any length that Rust allows at any address, with every alignment. Such a buffer is only an address and a length, because Kani has no memory there. Everything that needs real memory is proven for buffers of up to 2^46 bytes, or 64 TiB, that start less than 2^46 bytes behind an aligned address: that no other byte is written, nested scopes, counters of outer scopes, vectors and boxes
- **Element types.** The growth of vectors is proven for elements of one byte, four bytes and no bytes, with any length and capacity. Boxes are proven for one, sixteen and no bytes
- **Several values.** `try_extend` and `try_extend_from_slice` are proven for up to two new values, in lists of any length and capacity. The iterator may claim any length and allocate from the same buffer. That `try_extend` puts each value in its place is proven for elements of one byte. For four bytes, this is only proven for its single steps: growing, filling free slots and adding one value. A growth step alone is proven for any number of values
- **Tested only.** Kani does not follow a panic. The proofs show the length that a panic finds, and tests and Miri cover the unwinding itself. They also cover destructors, `try_collect`, which calls `try_extend` on a new list, and the lifetimes that stop you from keeping a value after `reset`

### What the scratch proofs assume

- The Rust compiler, the standard library, Kani with its solver, and Lean are correct
- Unsafe callers follow the contract of `Allocator`. They free or resize only live blocks, with the layout of that block. Standard `Vec` and `Box` do this for you
- The borrow checker ends every borrow before `reset` or the end of a scope. [Programs that must not compile](../tests/scratch_ui.rs) test this
- A buffer does not wrap around the end of the address space, which Rust guarantees for every allocation
- Kani does not check the aliasing rules for references. Miri checks them for the tests in this repository

## Conditions

Run `just prove-conditions` to check the [guarded functions and their callers](../proofs/conditions/lib.rs). The recipe tests them on stable Rust first. It then runs four Kani harnesses and requires all 15 covers.

To check a function of your own, put `#[requires_fn(frame_input)]` directly below its `#[contract(...)]`. This generates a private function from the same input expression. Its result uses `::core::primitive::bool`, so a local `bool` or a renamed `std` works. Leave `core` available under its usual name. With `extern crate self as core`, the helper can fail to compile. It takes only the inputs the expression reads, in declaration order, without a receiver. For an inherent method, call the helper on the type. Without the extra attribute there is no helper. Ordinary contracts need no Kani dependency, feature or configuration.

```rust,ignore
#[cfg(kani)]
#[kani::proof]
fn payload() {
    let n: u16 = kani::any();
    kani::assume(frame_input(n));
    kani::cover!(true, "entry");
    let r = frame_end(n);
    kani::cover!(true, "return");
    kani::cover!(n == 0 && r == 7, "empty");
    kani::cover!(n == 4096 && r == 4103, "full");
}
```

Only the callee proof assumes the requirement. Its real function checks the result, including arithmetic, with the same assertion as a release build. In each caller, **assert** `frame_input(n)` before calling `frame_end(n)`. Never assume the result. Give the caller an independent input range so that an accidental restriction of the callee fails the proof.

The examples cover all `u16` payload lengths, byte slices with symbolic contents and lengths from 0 through 9, and all `u8` positions of a method that changes its argument. The proof covers allowed inputs within those bounds. It does not establish that the written condition describes every intended use or that the macro works for every function.

A missing harness, empty domain, missed cover, timeout or reachable unsupported operation gives no proof. Kani can list unsupported operations in unreachable code. It fails if the harness reaches them. The [recipe](../proofs/conditions/prove.sh) also rejects a wrong answer, a narrower domain, a contradiction and a missing return cover for each function.

## The checker

An unknown about allocation alone fails a contract that limits heap requests. It does not fail a contract without such a limit, or one whose limits are all above zero and have `runtime`, because the source check does not judge those. An unknown that also covers services fails every contract with source checks. The same holds for an unknown about waiting and a contract without `no_block`. With the clause, both a possible wait and an operation without a review of its waits fail. An unknown about variation works the same way with `deterministic`. A target without any contract passes, because there is nothing that could fail.

The proofs cover heap limits with and without `runtime`. They check that `no_alloc` and a limit of zero select the strict analysis in both forms, that a higher limit without `runtime` fails unless the count on every path is known and within it, and that a missing fact about allocation fails each of them. Tests cover the macro expansion and the text and JSON that name the mode.

The search for [values that must be finished](obligations.md#find-lost-values-before-the-program-runs) has its own proofs. For every graph, it reports nothing exactly when no path from a function of the crate leads to a loss in normal execution. Each reported place has a real path to a real loss. Each finding keeps the type that the search followed, also when a shorter path replaces an earlier one. A callee on a cleanup path runs in the unwinding state, and a new thread starts in the normal one. A call that can lead to a known loss and to an unknown one is reported for both. If the report has a finding there, the whole report fails. The report then sorts its findings by their place in the source. That step is outside the proof, and tests cover that it keeps every finding.

### How the checker finds the places

The driver supplies the owner of each body and an identity for each positioned operation. It combines the original span with the operation in the generic body, before substituting concrete types. A copy at a call has the identity of that call. For example, a loop can call both `into_iter` and `next` at the same span. Without a position the analysis uses the visit and the index in the list of calls or operations.

For each fact a reverse search starts at the external bodies that have it. A mark means that a chain of real calls with strictly decreasing distances leads to the fact without entering local code. Every external caller of a marked node gets a mark. By induction over the length of a path, every external path to the fact starts at a marked node.

A forward search visits all functions reachable from the contract. In each local body the checker takes every direct observation and each call to a marked node. The proof checks that adding a place keeps all earlier places, including when a shorter route replaces the previous one. It checks that the report has one path through each selected place. The command limits only the text, after the search.

### What is not proven about the checker

The combined verdict proof starts with the reported counts and step coverage. It does not prove that the compiler driver found every operation, that a reviewed library routine has its stated behavior or that a marked edge always spends a step. The [measurement controls](counts.md#measured-controls) check finite bounds on sample inputs.

- **The graph itself.** If the driver misses a call or a fact, the analysis cannot know. The driver is covered by tests on real programs
- **Where a value can go.** The driver decides which drops and calls involve a value that must be finished. Tests on real programs cover it, with one that loses the value and one that keeps it for each kind of code
- **The rules about the standard library.** They are reviewed by people. A wrong rule gives a wrong fact. [Rules and limits](rules-and-limits.md) lists them
- **Uniqueness of the count and shortest distances.** The proof covers inclusion of every place. A separate implementation walks forward from each call on 5,000 generated graphs and compares the distinct places, counts and path lengths. A test checks that a normal drop wins a tie with its cleanup copy in both orders. Other ties can depend on the order of calls. Tests also check the counts of rule hits
- **Compiler names, owners and place identities.** The proof starts with the graph that the driver supplies. Tests on real reports check calls in a macro and a loop, drops of the same and different types at one closing brace, generic calls across instances and a dependency called by the standard library
- **The text format of a report and the exit status of the command.** Both are tested. A stored report can be changed into another report that agrees with itself, so it is no protection against someone who edits it on purpose
- **Running out of memory.** The analysis then stops without a verdict

### What the proofs of the checker assume

- Verus and its solver are correct, and so is the Rust compiler
- The descriptions of `Vec`, `VecDeque`, `BTreeSet` and other standard types that come with Verus are right
- Two small types are ordered consistently, so that a sorted set can hold them. The order is generated by the compiler. A test checks it for every possible value
- A sorted set that was read from a file is a normal sorted set
- Generated equality compares every field, and a generated copy equals its original
- The count of rule hits, which has no influence on a verdict, does not disturb the analysis

[`trusted.txt`](../proofs/checker/trusted.txt) lists every place where the code tells Verus to believe something. The proof run fails when that list changes.

## Run the proofs

```sh
just prove          # everything
just prove-checker  # the analysis of the checker
just prove-scratch  # the scratch allocator
just prove-steps    # the accounting of work budgets
just prove-conditions  # input and result checks on real functions
just prove-bounds   # the limits on counts and cycles
```

The proofs are not part of `just accept`, because most contributors do not have the tools. [`proofs.yml`](../.github/workflows/proofs.yml) runs them on GitHub, and [a release](releasing.md) needs them. Nothing is reported as proven when a tool is missing, or when a proof is missing, does not finish or fails.

| Tool | Needed for | Install |
|---|---|---|
| Kani 0.68.0 | Scratch, steps, bounds, conditions | `cargo install --locked kani-verifier --version 0.68.0 && cargo kani setup` |
| Lean | Scratch, bounds | [elan](https://elan.lean-lang.org), which picks the version from [`lean-toolchain`](../proofs/scratch/lean/lean-toolchain) |
| Verus 0.2026.12.20.7c69201 | Checker | [The release](https://github.com/verus-lang/verus/releases/tag/release/0.2026.12.20.7c69201), with `verus` and `cargo-verus` on your `PATH` |

The runs for the checker and the scratch allocator print what they have shown for each property, with the tool, its version and the assumptions. [Steps](steps.md#verify-the-accounting) and [the bound checks](../checker/tests/bounds/README.md) describe theirs. `PROVE_JOBS` sets how many solvers run at the same time, 8 by default. With one solver, everything takes about an hour on a desktop computer. `just prove-scratch code`, `just prove-scratch model` and `just prove-scratch mutations` run one part of them.

The scratch proofs build the library with only the feature `scratch`. The allocator does not depend on any other feature. Without `scratch`, the library has neither the allocator nor its proofs.

### Proofs that have to fail

A proof is worth little if it also accepts wrong code. So both runs put deliberate defects into copies of the real code, and each defect has to break the proof that is named for it.

- **Scratch.** [45 defects](../proofs/scratch/properties.json), such as ignoring the address of the buffer, releasing the wrong scope or counting a value before it is there. For 17 of them, the recorded operations must also differ from the model
- **Checker.** [91 defects](../proofs/checker/mutations), such as an analysis that skips destructors. A few of them claim something false at the end of an important function, which shows that the assumptions do not contradict each other there

The annotations in the source of the checker are only visible to Verus. An ordinary build ignores them and needs none of its crates.
