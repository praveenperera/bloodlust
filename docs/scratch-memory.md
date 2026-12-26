# Scratch memory

In Bloodlust 0.1.0, a function with `#[contract(effects(), no_alloc)]` can lend each helper a slice of storage that already exists. Size the buffer for the parts that must fit **at the same time**.

| Choose | When |
|---|---|
| A local array such as `[0_u8; 64]` | The maximum size is small and fixed. Allow for the stack space on each call. |
| A borrowed slice | The size varies or a worker can reuse a large buffer. Create an array or a vector of the required length before the call. Pass a separate slice for each element type. |
| An arena crate | You need many objects with a common lifetime or nested scopes for different types. Use the crate directly. For a checked zero budget, obtain the slices from the arena before the call. |

## Borrow a buffer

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

If you use a vector, pass `&mut buffer[..]` after setting its length. Capacity alone gives an empty vector no elements to borrow. The 0.1.0 checker reports possible `Vec` growth for **any allocator**. For example, it reported `BL102` for `push` on a vector backed by `bump-scope`, even with space reserved for the push.

## Read the result

- **Scratch space ran out.** With five bytes, `Ru` fits but `Rust` does not. The search returns `Err(Short::Word)`. A prefix too large for the whole buffer gives `Err(Short::Prefix)`. Neither error requests heap storage. The caller can immediately reuse every byte. Ending a borrow leaves earlier writes in place and runs no element destructors. The owner still drops its elements.
- **The heap budget was exceeded.** Append `-- --heap` to the run command. The binary's `count_with_heap` creates a vector inside its contract. The request goes through, then the contract panics on return. Checking the binary with `--bin scratch-memory` and [its expectation file](../fixtures/scratch-memory/expect-heap.json) gives `BL102` for a possible allocation.
- **The checker lacks information.** For example, `BL201` means the checker could not resolve an operation. This fails a zero-budget check even if a particular run records zero requests. It does not establish that an allocation occurred.

## Use an arena directly

These observations are for a 64-byte value, default crate features, Rust 1.101.0 in release mode on x86-64 Linux and the [pinned checker](../checker/toolchain-pin.json). With space ready, all three calls passed `no_alloc` at run time with zero requests. When the arena had to grow, each call panicked on return. The checker found a possible allocation in all three.

| Crate | Requests / bytes on growth through `Counting<MiMalloc>` | Lifetime and cleanup |
|---|---|---|
| [bumpalo 3.20.4](https://docs.rs/bumpalo/3.20.4/bumpalo/struct.Bump.html) | 1 / 496 | Use for groups of values that need no cleanup. `reset` releases extra chunks. Neither reset nor dropping the arena runs destructors for plain `alloc` values. |
| [bump-scope 3.0.4](https://docs.rs/bump-scope/3.0.4/bump_scope/struct.Bump.html) | 1 / 1,024 | Use `begin_scope` for nested work. Dropping the child restores the parent's position. An owning box ran its destructor even on unwind. The owner's `reset` keeps the largest chunk. |
| [typed-arena 2.0.2](https://docs.rs/typed-arena/2.0.2/typed_arena/struct.Arena.html) | 2 / 224 | Use for objects of one type. Dropping the arena runs their destructors. Create another arena to start over. |

To measure growth, the same operations ran with a positive budget on fresh bump allocators and a full one-slot typed arena. Counts can vary by build and input. The checker also reported `BL201` for pointer formatting in `bumpalo`. A clock read in a boxed destructor in `bump-scope` produced `BL101` for an undeclared service.

Reset gives no credit against the [heap budget](rules-and-limits.md#what-a-budget-measures). With `System` as the backing allocator for `bump-scope`, growth bypassed the global `Counting` wrapper. The meter recorded zero requests and the checker still reported `BL102`.
