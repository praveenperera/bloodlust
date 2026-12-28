# Performance

Use the defaults below from the first pass. They keep the code simple, and ordinary changes need no profile. [Measure](#measure-a-claim) when speed or memory is the goal, before you claim a gain, and before you keep code that is harder to maintain for its sake.

## Plan the work

- Name what grows, such as rows, distinct keys, record length or open requests. Plan for the usual size and for the largest
- Count passes, lookups, copies and requests for each item. When they rise with the input, look for a repeated scan, a sort inside a loop or an index that is built again and again
- Compare the cost of repeated work with the cost of doing it once, such as one sort at the end instead of a sorted map that is updated for every row. A sorted map pays off when someone reads in order between updates
- Stream the input when each part can be handled and forgotten. Load it whole when it's bounded and borrowed slices save many copies. That raises peak memory by the size of the input
- Cache a result under a key with everything that can change it, and give the cache a size limit
- Move setup such as compiling a pattern or building an index out of the loop
- Buffer small reads and writes. Call `flush` on a `BufWriter` and handle its error, because dropping it hides the error
- A faster stage saves at most the time that it takes today. When the goal needs more, change the algorithm or remove work across stages

## Data layout

- Prefer `Vec`, slices and indices when access is sequential or by index. Use a map or set when lookup by key is the real work. Small dense integer keys can index a `Vec`
- Link records with indices instead of `Rc` or boxes when they live together. Wrap the index in its own type, and decide what happens to it after a removal
- Keep fields that are read together in one struct. Split them into separate arrays when a hot loop reads a few fields of many records
- Check `size_of` for a type that you store in bulk. One large, rare enum variant makes every value large. A `Box` around it costs a request and a pointer to follow
- Borrow slices of an input that stays alive anyway, or keep offsets into it
- Consider `compact_str::CompactString` for many short strings and `smallvec::SmallVec` for lists that are nearly always short. Both allocate when they outgrow their inline space, and larger inline space costs more on every move

## Hashing and trust

Choose the hasher by who can choose the keys, not by where the map is.

- Keep the standard hasher for keys that someone outside can choose, including keys that arrive in a file or from a database. It's seeded at random to resist crafted collisions
- Hash trusted keys with a faster hasher such as `ahash::AHashMap`, or the one that the project already has
- Look up a borrowed key, and create an owned one only on a miss. When the input outlives the map, borrow the keys
- Reserve for the distinct keys that you expect, not for all rows. A table much larger than its contents costs memory and can be slower
- The order of a hash map isn't stable. Sort before the order shows in output, a file or a test
- Pass a map or set into a function with `effects()`. Creating one with the standard hasher can need `fs` for its seed. For trusted keys, a fixed `BuildHasherDefault<DefaultHasher>` avoids that. Growth can still allocate

## Allocation and retained memory

The number of requests, the bytes requested, the memory kept between calls and the peak are four different things. A budget limits the first two for one call. It doesn't see the others.

- Reserve from a bound that you trust. Cap a size that comes from input before you reserve it
- Create a buffer once, and `clear` it between batches
- A reused buffer keeps its largest capacity, once for every worker that has one. Call `shrink_to` after a rare large input, or drop the buffer. When memory matters more than the number of requests, allocate per call
- Write into the final buffer. One `write!` into a `String` that you keep replaces a `format!` for every row
- Write into a slice from the caller when a function must not allocate. An ordinary `Vec::push` can always grow, so the checker refuses it under `no_alloc` even after `reserve`. For several lists, see [Lists without the heap](#lists-without-the-heap)
- Consider `mimalloc` as the global allocator of a new executable where it's supported. Keep the allocator that a project has already chosen. A library never sets one
- Since Rust 1.100, `Vec` and `Box` can take an allocator of their own, as in `Vec::new_in(System)`. Such a request bypasses a budget, because `Counting` sees only the global allocator. The checker still reports it

A test can hold such a claim. Here a second pass over known words requests nothing.

```rust
use std::{alloc::System, collections::HashMap};

use bloodlust::{Counting, Limits, Run, check, prepare_thread};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

fn count(counts: &mut HashMap<String, u32>, text: &str) {
    for word in text.split_whitespace() {
        if let Some(count) = counts.get_mut(word) {
            *count += 1;
        } else {
            counts.insert(word.to_owned(), 1);
        }
    }
}

fn main() {
    prepare_thread().expect("Counting is the global allocator");

    let mut counts = HashMap::new();
    count(&mut counts, "to be or not to be");

    let again = check(Limits::NONE, || count(&mut counts, "to be or not"));
    assert!(matches!(again, Ok(Run::Within { .. })), "{again:?}");
    assert_eq!(counts["to"], 3);
}
```

`no_alloc` on `count` would fail the check, because the code for a new word can allocate. To declare it, give each key an index while you parse, reserve one slot for each, and let the hot function update a slice of slots.

## Lists without the heap

Pick the simplest storage that fits.

- **A slice from the caller** for one or two results whose length you can compute first
- **`Scratch`** for several lists or boxes whose lengths are only known at the end. It lends a fixed buffer to the standard `Vec` and `Box`
- **A list on the heap that you `clear` and use again** when allocating is acceptable. It can't have `no_alloc`

Keep a list and `clear` it instead of making a new one when you can. That was the fastest choice on the heap and in `Scratch`, where kept lists take about the same time as on the heap with `push` and `extend`. A list in `Scratch` can be kept until its `Scratch` is reset or its scope ends.

```rust
use std::{alloc::System, mem::MaybeUninit};

use bloodlust::{Counting, Scratch, ScratchFull, ScratchVecExt, contract, prepare_thread};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

/// Lists that borrow the buffer of the caller
struct Batch<'s> {
    levels: Vec<i32, &'s Scratch<'s>>,
    /// Positions of the samples below zero
    refused: Vec<usize, &'s Scratch<'s>>,
}

#[contract(effects(), no_alloc)]
fn sort_out<'s>(space: &'s Scratch<'_>, samples: &[i32]) -> Result<Batch<'s>, ScratchFull> {
    let mut levels = Vec::new_in(space);
    let mut refused = Vec::new_in(space);
    for (position, &sample) in samples.iter().enumerate() {
        if sample < 0 {
            refused.try_push(position)?;
        } else {
            levels.try_push(sample)?;
        }
    }
    Ok(Batch { levels, refused })
}

fn main() {
    prepare_thread().expect("Counting is the global allocator");

    let mut buffer = [MaybeUninit::uninit(); 64];
    let mut space = Scratch::new(&mut buffer);
    let batch = sort_out(&space, &[5, -1, 7]).expect("three samples fit");
    assert_eq!((&*batch.levels, &*batch.refused), (&[5, 7][..], &[1][..]));
    drop(batch);

    // the whole buffer is free again
    space.reset();
    assert_eq!(sort_out(&space, &[1; 17]).err(), Some(ScratchFull));
}
```

- Create the buffer once, outside the contract, such as `Box::new_uninit_slice(size)`. A `Scratch` stays on its thread, so give each worker one
- Treat `ScratchFull` as an ordinary outcome, such as refusing one request. Never continue on the heap, because that breaks `no_alloc`
- `push`, `extend`, `Vec::with_capacity_in` and `Box::new_in` end the program when the buffer is full. Use `try_push`, `try_extend`, `try_extend_from_slice`, `try_collect` and `try_box`. The checker notes every place that can still end the program
- `scope_with_limit(bytes)` lends a part of the buffer to one step, so a bad input can't use up the rest
- Choose the size from `peak()` after your largest input on a generous buffer. Never search for the smallest size that works, because a slightly larger one can fail. A list that grows with another one behind it moves, and needs room for both copies
- Call `try_reserve_exact(count)?` before a loop when you know the count or a good guess. A list with enough room never moves, and long loops get much faster, also `try_extend` with a `filter`. Skip it for lists of one to three values
- Use `sort_unstable`. `sort` takes a buffer from the heap for long lists

**Proven:** nothing in the buffer outlives it or a `reset`. **Not proven:** that the buffer is large enough.

## Parallel work

- Get one worker right first. Add workers when a batch takes much longer than handing it over
- Give each worker its own state, and merge once at the end. Shared counters and locks in a hot loop can cost more than the work
- Send one message for one complete change, such as `Reserve`. Two callers that first read the free space and then set it can both take the last place
- Bound every queue, by bytes when items differ in size. Decide what happens when it's full
- Keep blocking calls and long computations off the threads of an async runtime
- Count the threads of all pools together. A parallel library inside a parallel loop can start far more than the machine has
- A budget counts only its own thread, so put the contract on the work of one worker and [prepare that thread](contracts.md#set-up-the-allocator-and-threads)

## Measure a claim

1. Fix an input that resembles real use, a check of the output, and the number that users notice, such as total time, slowest requests or peak memory
2. Time the whole program in the profile that you ship, without a profiler. Then profile a separate run, and change what takes the most time
3. Run the old and the new version in turn on the same machine, several times. Check every output
4. Report both results, their spread, the input and the machine. When the difference is no larger than the spread, call it inconclusive
5. Look at peak memory and at a small input too, because a gain on large inputs can cost both

- Fewer requests or copies don't prove a faster program or lower peak memory use
- `no_alloc`, a heap `budget` and `Counting` also run in release builds. Measure with them if you ship them. `effects(...)` and `no_alloc(static)` add nothing at run time
- Ask for a measured gain of the whole program before you add unsafe code, SIMD by hand or an allocator of your own. First try slices of equal length, `chunks_exact` and iterators, which the compiler can often turn into vector code
- Don't ship `target-cpu=native` to other machines. They can lack the instructions
- When a gain depends on fewer requests or copies, protect it with a contract. Time limits in CI are noisy, so treat them as a hint
