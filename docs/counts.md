# What can one call cost?

The checker reports two upper bounds on heap requests in the checked build. A finite bound applies to every input under the [rules and trust assumptions](rules-and-limits.md#trust-assumptions). It can be higher than any measured count.

A bound for one call cannot show whether you can reuse a buffer across calls. Use a heap profile to find repeated allocations. Put a contract on the inner loop.

- **On return** counts work up to a normal return. A caller can rely on a callee's `runtime` limit for the part of the call inside its guard. If the callee exceeds the limit, its guard panics. The callee's own report shows what its body could do before this check.
- **All prefixes** includes work before a panic, during cleanup and in calls that never finish. A guard that checks only on return cannot reduce this number.

A parameter's destructor runs outside the guard. It counts on both paths where it can run. The checker uses a guard only when it sees the runtime entry with a constant limit and can isolate the guarded region. A direct request to `System` bypasses the global meter, so it prevents this reduction. The meter itself, panic machinery and panic hooks are outside these counts. So is the work inside the global allocator.

The [input and result checks](rules-and-limits.md#conditions) run inside a heap budget. The checker includes their code in copy and step checks too. Reading a scalar or saving a slice length copies no buffer. A failed check panics, so the checker must still consider cleanup on that path.

The checker adds sequential requests and takes the largest alternative at a branch. Each possible growth counts even when the capacity is sufficient. For example, reserving 128 bytes for a string and appending two short strings normally costs one request. The upper bound is three. The checker makes no claim about the number of bytes.

A loop or recursive call that can repeat a request gives no numeric bound, even with a fixed trip count. The text gives each loop or recursion a number, shows the counted place and adds a second position when there is one. For a loop, this is its earliest position in the same file. For recursion, it is the next position on the path, which can be in another file. Counts with the same explanation share a number. Use `--json result.json` for the full cycle in each repeated count. Missing code and arithmetic overflow also give no number. A positive `runtime` limit still applies in each case, and a bound above it is a note. The static zero-allocation rule still rejects any possible request.

## Limit heap requests

`#[contract(effects(), budget(allocations = 2))]` allows at most two heap requests on any path, including a panic. Only the checker enforces these limits, and [the program has no extra code](../README.md#what-runs-in-your-program). A bound above the limit or a cycle that can repeat a request fails with `BL111`. A call that the checker cannot follow fails with `BL201` or `BL202`.

`no_alloc` and `budget(allocations = 0)` mean the same. They reject any possible request without counting. In a generic function, they cover [its own requests](rules-and-limits.md#generic-functions-and-methods) and list the calls that a caller supplies under `through its caller`. A limit above zero has to include that work, so it fails when the function runs any of it.

The limit applies to the number under **all prefixes**. Suggested contracts use the same number. When a function needs a loop of requests or a [caller's implementation](#generic-calls), the checker has no bound to offer. Move the allocation out of the loop, reserve the space first in the caller, or write `budget(allocations = n, runtime)` and let a guard count.

`runtime` changes what the checker does with a limit above zero. The guard then decides, and a bound over the limit is only a note.

## Generic calls

Counts and step coverage include the work of the caller's implementations. A generic function can prove a limit when it only borrows a parameter. If it calls a method selected by the caller, the method can run a callback any number of times. A caller-selected destructor can also do unknown work. The checker reports `handed-over` at the call or drop. Limits on heap requests and copies and `steps` then fail. A limit with `runtime` still applies at run time.

When the standard library chooses between implementations, the checker takes the largest count across the possible paths. For example, `slice.to_vec()` can call a hand-written `Clone::clone` even with `T: Copy`. The generic copy count is unknown. For `slice.iter().copied().collect::<Vec<_>>()`, the iterator copies the elements directly and the checker counts one buffer copy.

In [the callback example](../fixtures/clock-control/src/limits.rs), `through` gives a receiver a closure that copies a slice and makes one request. The report lists the copy site but gives no total. The concrete function `once` proves one copy and one request. The function `twice` has two of each and breaks the one-copy limit.

## Copies and relocations

`#[contract(effects(), budget(copies = 2))]` allows at most two logical copies on any path, including a panic. `no_copy` means zero. Both clauses need the checker. The runtime never checks these counts. An unknown, overflow, cycle that can repeat a copy, or bound above the limit fails the clause. A large bound can reflect alternatives that never coincide on real inputs.

One logical copy duplicates buffer contents and leaves the source usable. The count depends on the number of destination buffers, regardless of their length. A clone of a nested buffer can add more copies. The checker follows the library implementation to find these operations.

| Operation | Count |
|---|---|
| Slice `copy_from_slice`, `clone_from_slice`, `copy_within`, `write_clone_of_slice`, `write_copy_of_slice`, vector `extend_from_slice`, `extend_from_within`, `extend` with borrowed elements, string `push_str` | One per call |
| Slice `to_vec`, `to_vec_in`, slice or string `to_owned`, string slice `to_string` | One per call |
| Cloning a vector, string, boxed slice, deque, linked list, binary heap, B-tree map or B-tree set | One per buffer or collection |
| Collecting or extending a library collection from `copied()`, `cloned()` or `str::bytes()` | One per destination collection, plus any buffers cloned by the elements |
| Collecting copied items into a pair of vectors with `unzip`, `partition` or tuple `collect` | Two, even when one vector can be empty |
| Collecting copied items into `(Count, Vec<u8>)` when `Count` only counts items | One for the vector. Two counters would add no copies |
| Collecting copied bytes into `Cow<[u8]>` | One for the owned vector |
| Collecting copied items into a B-tree set or map | One for the input vector. Sorting and moving entries into the tree can add relocations |
| Set union, intersection, difference and symmetric difference with `\|`, `&`, `-` and `^` on borrowed B-tree sets | One for the cloned elements, plus any copies inside each clone |
| Filling with one value: `vec![x; n]`, vector and deque `resize`, slice `fill`, collecting `repeat_n` | None for the fill itself, plus the buffers that each `clone` of the value copies |
| Explicit raw pointer copies in application code | One per call |
| Moving a value, passing a scalar, cloning an `Rc` or `Arc`, formatting, reading a device | No logical copy for the operation itself |

An iterator such as `a.iter().copied().rev().take(3)` still supplies copies. This also applies through `skip`, `filter`, `chain`, `step_by`, `peekable`, `fuse` and `inspect`. A `map` produces new values. The checker still follows calls in the mapping function. When a partition fills two `Vec<u8>` values from a slice iterator, each vector copies the referenced bytes. Two `Vec<&u8>` values store the references instead.

A user-defined iterator also defines its own items. For example, consider `struct Wrap<'a>(std::iter::Copied<std::slice::Iter<'a, u8>>);` with a `next` method that returns `self.0.next()`. Collecting `Wrap(a.iter().copied())` adds no buffer copy for the iterator. The checker still follows `next` and counts any buffer operations inside it.

The count does not detect all ways to produce the same bytes. A loop with `push`, `s.chars().collect::<String>()` and `a.iter().map(|x| *x).collect::<Vec<_>>()` do not count as buffer copies. Arrays are values, so cloning a `Box<[u8; N]>` can allocate without a buffer copy. Exchanging two slices with `swap_with_slice` makes no buffer copy either.

A fill repeats one value, so there is no source buffer to duplicate. This holds for a value of any size, such as `[u8; 4096]`. If the value owns a buffer, each clone copies that buffer: `v.resize(n, vec![])` has no bound on copies. A fill that grows a vector can still relocate the old elements once.

For a user-defined collector, the checker follows its `Extend` implementation. Suppose `struct Output(Vec<u8>);` forwards `extend(items)` to `self.0.extend(items)`. A direct call to `out.extend(a.iter().copied())` counts one copy. A call to `a.iter().copied().partition::<Output, _>(predicate)` gives each collector one item at a time. Like a loop with `push`, this adds no buffer copy. A call to `copy_from_slice` inside the collector still counts each time it runs.

A relocation can move live contents when a block grows or shrinks, or shift contents on insert, removal or drain. A deque can also move elements across the end of its ring when it grows or changes shape. A binary heap shifts elements when it restores their order. Vector `remove` and `try_remove` can shift the tail once. Both `insert` and `insert_mut` can also grow the vector, for a total of two possible relocations. Dropping a vector drain can shift the tail even when another function created the drain. These counts are separate. A possible move counts even if the allocator keeps the same address. Logical operations do not measure machine traffic. The compiler can eliminate a copy or lower a move to a memory copy.

Every contract lists copy sites with a path from the root. Look for a buffer inside a derived clone, `Cow::into_owned`, `resize` with vector elements and `cloned().collect()`. The checker follows the compiler's control flow through ordinary calls. An unreviewed library clone, collection conversion or rule that replaces code gives an unknown copy count. This does not change service or allocation findings.

For an explicit raw transfer the checker charges the application call. Inside the standard library it checks which operation owns the transfer. For example, the raw transfer inside slice `to_vec` is part of that copy. The shift inside vector `remove` is a relocation. A transfer without such a review, for example inside slice `repeat`, gives an unknown count. Extending a vector from another vector consumes the source. Extending it from borrowed elements leaves the source usable.

A hash table can grow by moving buckets to a new block or by rebuilding the table in place. Either operation counts as one possible relocation. The in-place rebuild also duplicates a group of control bytes at the end of the table. That counts as one logical copy. Reading a single hash word or SIMD register does not duplicate a buffer. The checker follows the hasher and includes repeated element drops if hashing panics.

The default hasher can read a fresh seed from the operating system. This does not duplicate a buffer. The Linux read can retry after each interruption, so the checker gives no step guarantee for it. The loops in insertion and reserve can also run without a tick.

The checker counts operations in the compiler representation. It cannot recognize a new buffer algorithm from its intent, for example a series of scalar assignments that duplicates a buffer.

### Assembly

An `asm!` block with `options(pure, nomem)` or `options(pure, readonly)` adds no heap request. Its author promises the compiler that the block has no side effects and writes to no memory that other code can see, so it cannot change the allocator or a buffer outside of the block. The checker relies on this promise without reading the block, and the result lists it as `pure-assembly`.

The block can still use its own stack space and copy a buffer there or shift its contents. Add `nostack` to rule that out, as in `options(pure, nomem, nostack)`. The block then adds no copy or relocation. Without `nostack`, both counts are unknown.

Two things stay open even with `nostack`. The block must return, but it can contain a loop of any length. A contract with `steps` therefore gives an unknown. The block can also produce an address, so a call through a function pointer that assembly wrote has an unknown target. Any other block, for example one with only `nomem`, makes every count unknown.

## Measured controls

The [counts example](../fixtures/counts/src/main.rs) compares both bounds with observations in dev and release builds. A sample can disprove a bound. It cannot establish one.

| Operation | Most requests observed | Bound on return | Why a gap remains |
|---|---:|---:|---|
| Reserve once, copy a slice or box a number | 1 | 1 | Each can use one block |
| Push twice | 1 | 2 | The first growth usually leaves spare capacity |
| Reserve and append text twice | 3 | 3 | Short inputs need only the first request |
| Map a slice and collect | 1 | 2 | The checker allows growth after the initial reservation |
| Clone a header with a vector, a string and a boxed slice | 3 | 4 | The boxed slice can shrink its allocation |
| Copy bytes three times into existing storage | 0 | 0 | No extra storage is needed |
| Insert, remove and drain a vector prefix | 1 | 1 | The insert can grow the vector |
| Call a function with a limit of two and a parameter that allocates on drop | 3 | 3 | Unwinding can exceed the limit. There is no bound on all prefixes |
| Allocate at each level of recursion | 256 | None | The checker does not prove the depth |

The slice makes one logical copy. The text makes two. The three bulk copies and the three buffers in a derived clone each give a count of three. Insertion, removal and draining a prefix can shift live contents without making copies. A possible growth counts as a relocation even if the old buffer was empty or the allocator extended it in place. The measurement counts a move only when live contents change address.

## Check every loop

Use `#[contract(effects(), steps)]` to require a successful charge on every reachable cycle. Stable Rust enforces the calls to `Steps`. Only `cargo bloodlust check` checks cycle coverage.

```rust
use bloodlust::{Steps, StepsExhausted, contract};

#[contract(effects(), steps)]
fn skip(input: &mut &[u8], steps: &mut Steps<'_>) -> Result<(), StepsExhausted> {
    while input.first() == Some(&b' ') {
        steps.tick()?;
        *input = &input[1..];
    }
    Ok(())
}
```

One unit means what the author chooses. It does not measure time or instructions. A successful `tick` or a `tick_n` with a known positive amount can cover a loop. A failed charge cannot. For example, `let _ = steps.tick();` permits an infinite loop after exhaustion. Returning an error with `?`, leaving the loop on `Err`, or panicking on error makes that difference visible to the checker.

The budget must come from a parameter or a loan through `Steps::lend`. The checker follows moves and reborrows for each call. A tick on an unrelated value cannot establish the claim. Swapping budgets, taking a raw pointer to a budget or giving a library function unreviewed write access can prevent a proof. Creating a new budget is a separate finding even in straight-line code. The checker can reject a valid loop if it loses track of a reference, an amount or the result of the charge. Use a direct reborrow and test the result immediately.

You can combine `steps` with `ensures`. The checker can follow a captured budget into a closure called immediately with no arguments. The budget still has to come from a parameter or a loan. A budget stored in a field of `self` does not qualify. A closure that escapes or takes arguments can lose this information.

A loop that calls a helper with `ensures` can fail with `BL105` even if the helper charges the budget. The helper checks the result before it returns, so the checker cannot follow the charge. Call `steps.tick()?` in the loop or use a charge helper without `ensures`.

The checker reports whether there is no cycle, every cycle spends, or it found a cycle without a successful charge. It shows a path for each region where a cycle can skip all ticks. Unknown operations can hide more cycles.

The report lists exceptions for reviewed library code. The byte and UTF-8 scans advance over a finite slice. Substring search advances a position in the needle or the search window. Integer conversion and arithmetic helpers have a fixed word width. Bulk memory operations have an explicit length. These operations can run between charges, so one step can do more work on longer inputs. A callback or an iterator written by the caller has no such exception.

A heap request or a release calls the global allocator, which the checker does not look into. Copy limits and `steps` rely on the [assumption](rules-and-limits.md#trust-assumptions) `allocator-internals`: every request ends, and the allocator copies nothing except the contents of a block it resizes. A `GlobalAlloc` of your own that loops without an end or copies other buffers breaks the assumption, and the check still passes. A result that relies on it lists it under `assumes`. The checker does follow an allocator that you pass to a `Vec` or `Box`.
