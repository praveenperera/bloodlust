# What can one call cost?

The checker reports two upper bounds on heap requests in the checked build. A finite bound applies to every input under the [rules and trust assumptions](rules-and-limits.md#trust-assumptions). It can be higher than any measured count.

- **On return** counts work up to a normal return. A caller can rely on a callee's runtime limit for the part of the call inside its guard. If the callee exceeds the limit, its guard panics. The callee's own report shows what its body could do before this check.
- **All prefixes** includes work before a panic, during cleanup and in calls that never finish. A guard that checks only on return cannot reduce this number.

A parameter's destructor runs outside the guard. It counts on both paths where it can run. The checker uses a guard only when it sees the runtime entry with a constant limit and can isolate the guarded region. A direct request to `System` bypasses the global meter, so it prevents this reduction. The meter itself, panic machinery and panic hooks are outside these counts.

The checker adds sequential requests and takes the largest alternative at a branch. Each possible growth counts even when the capacity is sufficient. For example, reserving 128 bytes for a string and appending two short strings normally costs one request. The upper bound is three. The checker makes no claim about the number of bytes.

A loop or recursive call that can repeat a request gives no numeric bound, even with a fixed trip count. The report shows the cycle. Missing code and arithmetic overflow also give no number. A positive runtime limit still applies in each case. A bound above it is a note. The static zero-allocation rule still rejects any possible request.

## Copies and relocations

`#[contract(effects(), budget(copies = 2))]` allows at most two logical copies on any path, including a panic. `no_copy` means zero. Both clauses need the checker. The runtime never checks these counts. An unknown, overflow, cycle that can repeat a copy, or bound above the limit fails the clause. A large bound can reflect alternatives that never coincide on real inputs.

One logical copy duplicates buffer contents and leaves the source usable. Each call counts once, independent of length. A clone of a nested buffer can add more copies. The checker follows the library implementation to find these operations.

| Operation | Count |
|---|---|
| Slice `copy_from_slice`, `clone_from_slice`, `copy_within`, vector `extend_from_slice`, `extend_from_within`, string `push_str` | One per call |
| Slice `to_vec`, `to_vec_in`, slice or string `to_owned`, string slice `to_string` | One per call |
| Cloning a vector, string or boxed slice | One per buffer |
| Explicit raw pointer copies in application code | One per call |
| Moving a value, passing a scalar, cloning an `Rc` or `Arc`, formatting, reading a device | No logical copy for the operation itself |

A relocation can move live contents when a block grows or shrinks, or shift contents on insert, removal or drain. These counts are separate. A possible move counts even if the allocator keeps the same address. Logical operations do not measure machine traffic. The compiler can eliminate a copy or lower a move to a memory copy.

Every contract lists copy sites with a path from the root. Look for a buffer inside a derived clone, `Cow::into_owned`, `resize` with vector elements and `cloned().collect()`. An operation with no copy review gives an unknown copy count. This does not change service or allocation findings.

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
