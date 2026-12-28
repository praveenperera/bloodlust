# Scratch memory

A function with `#[contract(effects(), no_alloc)]` can still build lists. It uses storage that its caller already has, such as an array on the stack or a buffer that a worker keeps. There are three ways to lend that storage.

| Choose | When |
|---|---|
| [Borrowed slices](#borrow-a-buffer) | One or two results of one type, or lengths that you can compute first. This is the simplest way, and nothing can go wrong with cleanup. |
| [`Scratch`](#several-lists-in-one-buffer) | Several results with different types and lengths that are only known at the end. You get ordinary `Vec` and `Box` values, and a full buffer is an error that you can handle. |
| [An arena crate](#use-an-arena-directly) | You do not know a useful maximum, and asking the heap for more is acceptable. Such a function needs a budget instead of `no_alloc`. |

If allocating is acceptable in the first place, vectors on the heap that you clear and use again are the simplest fast choice. They beat new lists in all of our [measurements](performance.md#lists-in-fixed-storage). Lists in `Scratch` that you clear and use again were as fast with the ordinary methods.

## Several lists in one buffer

`Scratch` lends out a buffer in blocks. A shared reference to it is an allocator for the standard `Vec` and `Box`. This function sorts the fields of a line into numbers and text without knowing how many of each there are.

```rust
use std::{alloc::System, mem::MaybeUninit};
use bloodlust::{Counting, Scratch, ScratchFull, ScratchVecExt, contract, prepare_thread};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

pub struct Fields<'s> {
    pub numbers: Vec<u32, &'s Scratch<'s>>,
    pub text: Vec<u8, &'s Scratch<'s>>,
}

#[contract(effects(), no_alloc)]
pub fn parse<'s>(space: &'s Scratch<'_>, line: &str) -> Result<Fields<'s>, ScratchFull> {
    let mut numbers = Vec::new_in(space);
    let mut text = Vec::new_in(space);
    for field in line.split(',') {
        match field.parse() {
            Ok(number) => numbers.try_push(number)?,
            Err(_) => text.try_extend(field.bytes().map(|byte| byte.to_ascii_lowercase()))?,
        }
    }
    Ok(Fields { numbers, text })
}

fn main() {
    prepare_thread().unwrap();
    let mut buffer = [MaybeUninit::uninit(); 64];
    let mut space = Scratch::new(&mut buffer);

    let fields = parse(&space, "7,Red,300,Blue").unwrap();
    assert_eq!(fields.numbers, [7, 300]);
    assert_eq!(fields.text, b"redblue");
    drop(fields);

    // the whole buffer is free again
    space.reset();
    assert_eq!(parse(&space, &"x".repeat(65)).err(), Some(ScratchFull));
}
```

- `Scratch::new` takes any `&mut [MaybeUninit<u8>]`. For a larger buffer, create `Box::new_uninit_slice(size)` once, before the call with the contract. A `Scratch` stays on one thread, so give each worker its own.
- `&Scratch` in the signature tells the caller that the function needs working space. It never counts as a heap request.
- `reset` needs `&mut`, so the compiler rejects it while a list is in use. It also rejects a list that outlives its `Scratch`. Both cases are [tested](../fixtures/cache-key/tests/borrow.rs).
- Every value is dropped as usual, also after `?` and during a panic. The storage goes back at the same time. A value that you leak with `mem::forget` keeps its bytes until the next `reset`, and its destructor does not run.

### Limit a part of the work

`scope` lends the remaining space to a part of the work and takes it back at the end. `scope_with_limit` lends a fixed number of bytes, so one bad input cannot use up the space of the others.

```rust
use std::mem::MaybeUninit;
use bloodlust::{Scratch, ScratchFull, ScratchVecExt};

fn longest<'s>(space: &'s Scratch<'_>, line: &str) -> Result<Vec<u8, &'s Scratch<'s>>, ScratchFull> {
    let mut result = Vec::new_in(space);
    {
        let work = space.scope_with_limit(64)?;
        let mut words = work.try_collect(line.split(' '))?;
        words.sort_unstable_by_key(|word| word.len());
        if let Some(word) = words.last() {
            result.try_extend(word.bytes())?;
        }
    } // the 64 bytes are free again, and the result stays
    Ok(result)
}

let mut buffer = [MaybeUninit::uninit(); 96];
let space = Scratch::new(&mut buffer);
assert_eq!(longest(&space, "a quick test").unwrap(), b"quick");
assert!(longest(&space, "one word too many here").is_err());
assert_eq!(space.used(), 0);
```

### Choose the size

Run your largest input on a generous buffer and read `peak()`. Use that number and not the smallest size that you find by trying. A list that moves takes room for twice its values if it can, so a program can fail in a buffer below the peak although it worked in a smaller one.

These rules explain the number.

- A block costs its exact size, plus padding for its alignment.
- One list at the end of the used space grows in place. `try_push` then takes exactly what it needs.
- A list with another block behind it has to move. It needs room for the old and the new block at the same time, and the old one can stay behind as a hole. 16 lists of 64 numbers that grew in turn needed 8,128 bytes for 4,096 bytes of data. With `try_reserve_exact` before the first value they needed 4,096.
- `push` and `extend` round up like on the heap. An input that just fits with `try_push` can be too large for `push`.

Call `try_reserve_exact(count)?` before a loop when you know the count or have a good guess. A list with enough room never moves, and the loop is [much faster](performance.md#what-the-try_-methods-cost) for long lists. This also holds for `try_extend` with an iterator that does not know its length, such as a `filter`. For lists of one to three values it is not worth a call. If the guess was too low, the list grows as before.

### When the buffer is full

Neither the compiler nor the checker proves that a buffer is large enough. You decide what happens when it is not.

| Ends the program | Returns an error |
|---|---|
| `push`, `extend`, `extend_from_slice`, `insert`, `reserve` | `try_push`, `try_extend`, `try_extend_from_slice`, `try_reserve`, `try_reserve_exact` |
| `Vec::with_capacity_in`, `collect`-like loops with `push` | `Scratch::try_collect` |
| `Box::new_in` | `Scratch::try_box` |

The methods of `Scratch` and `ScratchVecExt` lose nothing. A failed `try_push` leaves the list as it was, and the error holds the value. After a failed `try_extend` or `try_collect` you still have the values that fit, the first one that did not, and the rest of the iterator. Use `?` if you do not need them. `try_extend_from_slice` adds all values or none, because you still have the slice.

These methods [cost more](performance.md#what-the-try_-methods-cost) than `push` and `extend`. For real cache keys, new lists took about the same time with both. A loop that only fills one new list with `try_push` took 2.4 times as long as with `push` in the same `Scratch`. In a list that already had the room, it took 1% to 3% longer.

The checker tells you which contracts can end the program this way. Replace `try_push(number)?` with `push(number)` in the first example and check it again.

```text
pass crate::parse
  note: aborts when an allocator has no storage left, in 1 place
    calls alloc::vec::Vec::push at src/lib.rs:18:27
```

The contract still passes, because an abort is not heap use. The note names the calls to replace. If `with_capacity_in`, `push`, `extend_from_slice` and `Box::new_in` can all reach the same handler, the note lists all four. It shows up to eight places and says how many more there are. The [report](cli.md#reading-a-call-path) gives up to 16 places with a path through each one. Without the note and without unknown operations, no operation of a `Vec` or `Box` in that contract ends the program because its storage is full. `push` keeps the note even after a successful `try_reserve`, because the call to abort is still in its code.

### What still breaks the contract

`Scratch` keeps no heap behind it. The code around it can still reach one, or a service.

| Mistake | Notice at run time | `cargo bloodlust check` |
|---|---|---|
| A full buffer continues in an ordinary vector, or in an allocator of your own that uses the heap | Only when the buffer was full | `BL102` |
| A stored value reads the clock in its destructor | Never | `BL101`, `clock` |
| A stored `File` is closed when its box is dropped | Never | `BL101`, `fs` |
| `sort` instead of `sort_unstable`, because it takes a buffer from the heap for long lists | Only for long lists | `BL102` |

### A complete program

[`fixtures/cache-key`](../fixtures/cache-key/src/lib.rs) builds the cache keys of a proxy. Requests that mean the same get the same key, for example `/search?q=a+b&page=2` and `/search?page=2&q=a%20b&utm_source=mail`. Each request needs its decoded text, its path segments and its parameters at once. They share a scope with a limit, and all keys of a batch take the rest of the buffer.

- A request that needs more than its limit is refused, and the batch goes on.
- When the buffer has no room for the next key, the finished keys stay valid. The caller sends them, resets the buffer and continues with the rest.

```sh
cargo run --manifest-path fixtures/Cargo.toml -p cache-key --release --locked
```

It prints `3 keys and 1 refused in 2 batches, 0 heap requests, 400 of 768 bytes`. The [tests](../fixtures/cache-key/tests/memory.rs) cover the exact size and one byte less, a full buffer and a panic, also under Miri. The [program](../fixtures/cache-key/src/main.rs) contains the mistakes of the table above.

## Borrow a buffer

Size the buffer for the parts that must fit **at the same time**, and pass a separate one for each element type.

The [prefix search](../fixtures/scratch-memory/src/lib.rs) ignores ASCII case. It keeps `ru` in the first two bytes. The words `Rust`, `dust` and `RUBY` each use the next four bytes in turn. Six bytes suffice for the whole search.

```rust
use std::alloc::System;
use bloodlust::{Counting, contract, prepare_thread};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

#[derive(Debug, PartialEq, Eq)]
pub enum Short {
    Prefix,
    Word,
}

pub fn lowercase<'a>(space: &'a mut [u8], input: &[u8]) -> Option<(&'a [u8], &'a mut [u8])> {
    let (word, rest) = space.split_at_mut_checked(input.len())?;
    word.copy_from_slice(input);
    word.make_ascii_lowercase();
    Some((word, rest))
}

#[contract(effects(), no_alloc)]
pub fn count_matches(space: &mut [u8], prefix: &[u8], words: &[&[u8]]) -> Result<usize, Short> {
    let (prefix, rest) = lowercase(space, prefix).ok_or(Short::Prefix)?;
    let mut matches = 0;
    for input in words {
        let (word, _) = lowercase(rest, input).ok_or(Short::Word)?;
        if word.starts_with(prefix) {
            matches += 1;
        }
    }
    Ok(matches)
}

fn main() {
    prepare_thread().unwrap();
    let mut space = [0; 6];
    let words: &[&[u8]] = &[b"Rust", b"dust", b"RUBY"];
    assert_eq!(count_matches(&mut space, b"Ru", words), Ok(2));
}
```

`split_at_mut_checked` returns two disjoint slices or `None` if the input is too long. Each loop iteration borrows only the space after the prefix. Rust [rejects a word that outlives the buffer](../fixtures/scratch-memory/tests/ui/escape.rs).

The [example program](../fixtures/scratch-memory/src/main.rs) also measures the call with `check(Limits::NONE, …)`. Run it from the repository root.

```sh
cargo run --manifest-path fixtures/Cargo.toml -p scratch-memory --release --locked
```

It prints `2 matches, 0 requests, 0 bytes`. With the [checker installed](cli.md#requirements), check the function separately.

```sh
cargo bloodlust check --manifest-path fixtures/Cargo.toml -p scratch-memory \
  --lib --release --expect fixtures/scratch-memory/expect.json \
  --json target/scratch-memory.json
```

The library passes. The check covers `count_matches` and its callees. It does not cover the caller's setup.

If you use a vector as the buffer, pass `&mut buffer[..]` after setting its length. Capacity alone gives an empty vector no elements to borrow.

## Read the result

- **Scratch space ran out.** With five bytes, `Ru` fits but `Rust` does not. The search returns `Err(Short::Word)`. A prefix too large for the whole buffer gives `Err(Short::Prefix)`. Neither error requests heap storage. The caller can immediately reuse every byte. Ending a borrow leaves earlier writes in place and runs no element destructors. The owner still drops its elements.
- **The heap budget was exceeded.** Append `-- --heap` to the run command. The binary's `count_with_heap` creates a vector inside its contract. The request goes through, then the contract panics on return. Checking the binary with `--bin scratch-memory` and [its expectation file](../fixtures/scratch-memory/expect-heap.json) gives `BL102` for a possible allocation.
- **The checker lacks information.** For example, `BL201` means the checker could not resolve an operation. This fails a zero-budget check even if a particular run records zero requests. It does not establish that an allocation occurred.

## Use an arena directly

These observations are for a 64-byte value, default crate features, Rust 1.101.0 in release mode on x86-64 Linux and the [pinned checker](../checker/toolchain-pin.json). With space ready, all three calls passed `no_alloc` at run time with zero requests. When the arena had to grow, each call panicked on return. The checker found a possible allocation in all three, because it follows their code to the heap.

| Crate | Requests / bytes on growth through `Counting<MiMalloc>` | Lifetime and cleanup |
|---|---|---|
| [bumpalo 3.20.4](https://docs.rs/bumpalo/3.20.4/bumpalo/struct.Bump.html) | 1 / 496 | Use for groups of values that need no cleanup. `reset` releases extra chunks. Neither reset nor dropping the arena runs destructors for plain `alloc` values. |
| [bump-scope 3.0.4](https://docs.rs/bump-scope/3.0.4/bump_scope/struct.Bump.html) | 1 / 1,024 | Use `begin_scope` for nested work. Dropping the child restores the parent's position. An owning box ran its destructor even on unwind. The owner's `reset` keeps the largest chunk. |
| [typed-arena 2.0.2](https://docs.rs/typed-arena/2.0.2/typed_arena/struct.Arena.html) | 2 / 224 | Use for objects of one type. Dropping the arena runs their destructors. Create another arena to start over. |

To measure growth, the same operations ran with a positive budget on fresh bump allocators and a full one-slot typed arena. Counts can vary by build and input. The checker also reported `BL201` for pointer formatting in `bumpalo`. A clock read in a boxed destructor in `bump-scope` produced `BL101` for an undeclared service.

A standard `Vec` can use an arena as its allocator, for example `Vec::new_in(&bump)` with `bump-scope`. Bloodlust 0.1.0 reported `BL102` for any vector that can grow, whatever its allocator was. Since 0.2.0 the checker follows the allocator. A vector in `Scratch` passes, and one in `bump-scope` still gets `BL102`, because a full chunk continues on the heap.

Reset gives no credit against the [heap budget](rules-and-limits.md#what-a-budget-measures). With `System` as the backing allocator for `bump-scope`, growth bypassed the global `Counting` wrapper. The meter recorded zero requests and the checker still reported `BL102`.
