# Verification

`Scratch` lends your storage to standard `Vec` and `Box` through unsafe code. A mistake there would corrupt memory in a program that has no unsafe code of its own. So the allocator is proven, not only tested.

You need none of this to use the library. The proofs add no dependency and no code to your build.

## What is proven

| For every buffer, layout and history | How |
|---|---|
| A block that `Scratch` returns has the requested size and alignment, lies inside the buffer, and overlaps no other live block and no nested scope | Code and model |
| Growing and shrinking keep the common part of the old bytes. `grow_zeroed` and `allocate_zeroed` fill the rest with zeros. No byte outside the returned block changes | Code, with a [limit](#where-the-limits-are) |
| Freeing a block, `reset`, the end of a scope, scopes that end in another order and forgotten scopes never release storage that is still in use | Code and model |
| A request that fails changes nothing, and it fails only when there is no room or no free slot | Code |
| `used`, `peak` and `remaining` are exact, also across nested scopes | Code and model |
| No size, alignment or count overflows or underflows | Code |
| `try_push` and `try_box` keep every value, or return the one that did not fit. Reserving space never gives less than what was asked | Code |

**Code** means that [Kani](https://model-checking.github.io/kani/) proves it for the source that you compile. **Model** means that [Lean](https://lean-lang.org) proves it for a description of the allocator in [`proofs/lean`](../proofs/lean/Scratch/Model.lean).

### Why both are needed

Kani takes one operation at a time. It starts in any state that the rules of the allocator allow, runs the real function, and checks that the result follows the same rules. A proof about any allowed state holds after any number of operations.

Kani cannot name an unlimited number of blocks or scopes. It looks at the block in use, any other block and the last one. The model has complete lists instead. Lean proves that the same steps keep the rules for any number of blocks, siblings, nesting levels and operations.

Two rules are sums over all blocks or all nested scopes: there are never more live blocks than used bytes, and nested scopes never use more than their ranges. Kani assumes both at the start of an operation, and only the model proves that they always hold.

The model is a separate text, so it has to be tied to the code. A test records 35,290 random operations of the real allocator, with every address, result and counter. The model repeats them and must agree on all of them. This comparison is a test, not a proof.

## Where the limits are

- **Slots.** Kani proves which range a nested scope gets, and that releasing it is right, for up to four slots. Four is the default. The complete operations are proven with up to two slots. For more slots, only the model and the recorded operations cover it. Nothing else depends on the number of slots
- **Bytes.** For buffers of any size, Kani proves that a move copies exactly the common part from the old block to the new one, that zeroed growth fills exactly the rest, and that nothing else is written. What a copy and a fill do is taken from the standard library. For buffers of up to 16 bytes, Kani runs the real copy and checks every byte
- **Nesting.** Kani proves the counters for up to three outer scopes. The loop over them does the same at every level, and the model covers any depth
- **Buffer size.** Kani covers buffers up to 2^46 bytes, or 64 TiB. The buffer can start at any distance from an aligned address
- **Element types.** The growth of vectors is proven for elements of one byte, four bytes and no bytes, with any length and capacity. Boxes are proven for one, sixteen and no bytes
- **Tested only.** `try_extend` and `try_collect` repeat `try_push`. Tests and Miri cover them, and so do destructors, unwinding and the lifetimes that stop you from keeping a value after `reset`

## What is assumed

- The Rust compiler, the standard library, Kani with its solver, and Lean are correct
- Unsafe callers follow the contract of `Allocator`. They free or resize only live blocks, with the layout of that block. Standard `Vec` and `Box` do this for you
- The borrow checker ends every borrow before `reset` or the end of a scope. [Programs that must not compile](../tests/scratch_ui.rs) test this
- A buffer does not wrap around the end of the address space, which Rust guarantees for every allocation
- Kani does not check the aliasing rules for references. Miri checks them for the tests in this repository

## Run it

```sh
just prove
```

It needs these tools, which `just accept` does not need. The command stops with an explanation when one is missing.

```sh
cargo install --locked kani-verifier --version 0.68.0 && cargo kani setup
curl -sSfL https://elan.lean-lang.org/elan-init.sh | sh
```

For each property it prints the tool and version, the number of proofs, the bounds and the assumptions. It fails if a proof is missing, does not finish, or can never reach the case that it is about.

Then it breaks a copy of the allocator in 23 ways, such as ignoring the address of the buffer or releasing the wrong scope. For each one, a named proof must fail. The list is in [`proofs/properties.json`](../proofs/properties.json).

All of it takes about 15 minutes on a desktop computer. `PROVE_JOBS` sets the number of parallel solvers, 8 by default. `just prove code`, `just prove model` and `just prove mutations` run one part.
