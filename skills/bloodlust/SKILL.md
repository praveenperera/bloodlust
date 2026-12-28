---
name: bloodlust
description: "Use in Rust projects that depend on Bloodlust, or that need input and result checks, declared services, heap limits or resources that must be finished. Design, write, check and review the code."
license: Apache-2.0
---

# Bloodlust

Written for Bloodlust 0.3.3. First read the version of `bloodlust` in `Cargo.lock`. For any other version, follow [docs.rs](https://docs.rs/bloodlust) and that version's tag on [GitHub](https://github.com/praveenperera/bloodlust/tags).

Parse input once into types. Do I/O in the caller, and pass times, bytes and buffers as arguments. From the first pass, reuse buffers, reserve capacity, and keep allocation out of hot loops.

Open only the guide you need.

- [Design](references/design.md) to shape types, services, resources and buffers.
- [Contracts](references/contracts.md) to choose, set up or repair a contract or budget.
- [Checking](references/checking.md) to run `cargo bloodlust` or read its result.

Say what each result covers. Types hold for all safe code. A runtime budget covers the calls that ran. A checker pass covers one target, profile and feature set. Unknown is never a pass.

Fix the code before you change its contract.
