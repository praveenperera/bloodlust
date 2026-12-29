---
name: bloodlust
description: "Use for all Rust work in projects that depend on Bloodlust, or that need declared services, checked inputs and results, heap limits or resources that must be finished."
license: Apache-2.0
---

# Bloodlust

Written for Bloodlust 0.4.0. Check `Cargo.lock`. For another version, use [docs.rs](https://docs.rs/bloodlust) and its [tag](https://github.com/praveenperera/bloodlust/tags).

Design for the whole workload, then place contracts where a regression would hurt. Skip weak contracts. Prefer static checks in CI. Meter batches only when needed.

- Parse input once into types. Return typed errors.
- Do I/O in the caller. Pass in times, bytes and buffers.
- Remove repeated work. Prefer slices and indices.
- Reuse buffers in hot loops, but cap what they retain.
- Use fast hashers for trusted keys only.
- Measure before you claim a gain.

Open only what you need.

- [Design](references/design.md): types, APIs, errors, ownership, tasks, services, resources
- [Performance](references/performance.md): algorithms, layout, hashing, memory, timing
- [Contracts](references/contracts.md): choose, set up, repair
- [Checking](references/checking.md): inspect facts, review suggestions, protect selected facts in CI
- [Testing](references/testing.md): tests, unsafe code, proofs

Runtime budgets cover the calls that ran. A checker pass covers one build configuration. Unknown is never a pass. Fix the code before you change its contract.
