---
name: bloodlust
description: "Use for Rust projects with Bloodlust, or to inspect functions, protect selected facts, check contracts and enforce resource limits."
license: Apache-2.0
---

# Bloodlust

Written for Bloodlust 0.6.0. Check `Cargo.lock`. For another version, use [docs.rs](https://docs.rs/bloodlust) and its [tag](https://github.com/praveenperera/bloodlust/tags).

Design for the whole workload. Place contracts where a regression would hurt. Prefer static checks in CI. Meter batches only when needed.

- Parse input once into types. Return typed errors.
- Do I/O in the caller. Pass in times, bytes and buffers.
- Remove repeated work. Prefer slices and indices.
- Reuse buffers in hot loops, but cap what they retain.
- Use fast hashers for trusted keys only.
- Measure before you claim a gain.

- [Design](references/design.md) for types, errors, ownership and resources
- [Performance](references/performance.md) for algorithms, layout and timing
- [Contracts](references/contracts.md) to choose and repair contracts
- [Checking](references/checking.md) to inspect facts and protect them in CI. Suggestions need an owner's decision.
- [Testing](references/testing.md) for tests and proofs

Runtime limits cover measured calls and need the word `runtime`. A pass covers one build. Unknown never passes. Fix code before changing contracts.
