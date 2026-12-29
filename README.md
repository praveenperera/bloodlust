<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/praveenperera/bloodlust/master/assets/logo-dark.svg">
    <img src="https://raw.githubusercontent.com/praveenperera/bloodlust/master/assets/logo.svg" alt="Bloodlust logo: a bat shaped like a check mark" width="420">
  </picture>
</p>

# Bloodlust

Bloodlust brings the benefits of the [Blood](https://github.com/anomalyco/blood) programming language to Rust. Put a contract on a function to say what it may do and how much, and Bloodlust checks it.

- `requires` checks inputs and `ensures` checks results [on each call](docs/rules-and-limits.md#conditions), including in release builds. Use [Kani](docs/verification.md#conditions) to prove the same checks for a range of inputs
- `effects(...)` declares which host services a function can use itself (files, network, standard streams, clock, environment, or processes), including through helpers. `effects()` allows none
- `no_alloc` rules out heap requests, and `budget(allocations = n)` limits them. The checker looks at every path, so [your program does no extra work](#what-runs-in-your-program). Add `runtime` to [check each call](#check-each-call-too) as the program runs
- `steps` checks that [each cycle spends from the caller’s budget](docs/counts.md#check-every-loop)
- `no_copy` and `budget(copies = n)` limit [logical copies](docs/counts.md) in the checker
- `budget(stack = n)` limits the [stack of a call](docs/rules-and-limits.md#stack-limits), which `cargo bloodlust build` judges in the finished executable
- `no_panic` excludes [every path to a panic](docs/rules-and-limits.md#no-panic) in the finished executable, which `cargo bloodlust build` judges too. Use `no_panic(if_valid)` when the caller must meet `requires`
- `no_block` rejects operations that [may wait](docs/rules-and-limits.md#waiting) for a lock, another thread, a timer or I/O
- `deterministic` rejects listed [sources of variation](docs/rules-and-limits.md#sources-of-variation), such as addresses, hash order, atomics and float arithmetic
- `cargo bloodlust facts` shows [what each function does](docs/cli.md#facts) without a contract, suggests contracts, and can fail CI when a change loses a result you chose to keep
- `linear::run` lends a resource that has to be finished or aborted before the scope returns
- `linear::Duty` marks a value that has to be finished wherever it goes, and the checker reports each path that loses one

Conditions, `runtime` limits and scoped resources work on stable Rust. Service, allocation and [copy](docs/counts.md) checks need `cargo bloodlust`, which uses the private interfaces of a matching stable compiler. Run `cargo bloodlust check` in CI or [enable checks during `cargo check`](docs/cli.md#automatic-checks).

## Install

```toml
[dependencies]
bloodlust = "0.6"
```

The library and macros require Rust 1.100 or later. The checker requires Rust 1.101.0.

Everything is on by default. To build only part of it, see [Features](#features).

`cargo bloodlust` is optional and Linux-only (`x86_64-unknown-linux-gnu`). Use the same version as the library. The [GitHub release archive](docs/cli.md#requirements) needs only a minimal Rust 1.101.0 installation. Verify its attestation before extracting it. There is no compiler to download with the archive and no need for `rustc-dev` or `RUSTC_BOOTSTRAP`.

To compile the checker from crates.io, install the compiler development files and LLVM tools first. Use your library version in place of the example version.

```sh
rustup toolchain install 1.101.0 --profile minimal --component rustc-dev,llvm-tools
RUSTC_BOOTSTRAP=bloodlust_driver cargo +1.101.0 install bloodlust-checker --version 0.6.0 --all-features --locked
```

`--all-features` builds the required driver. The feature setting applies only to the driver build. For a checkout, replace `bloodlust-checker --version 0.6.0` with `--path checker`.

To upgrade, allow the new version in `Cargo.toml`, run `cargo update -p bloodlust`, then install the matching checker.

### Features

| Feature | Gives you | Also builds |
|---|---|---|
| `contract` | The `contract` attribute, for the checker and for conditions | `bloodlust-macros` and its dependencies, such as `syn` |
| `budget` | `Counting`, `prepare_counting`, `check`, `Limits`, and `runtime` limits in a contract | nothing |
| `linear` | `linear::run`, `Duty`, `Queue`, `drain` and `finish_writer` | nothing |
| `scratch` | `Scratch`, fixed storage for `Vec` and `Box` | nothing |
| `steps` | [`Steps`](docs/steps.md), a work budget with a recoverable error | nothing |

All features are on by default.

```toml
[dependencies]
bloodlust = "0.6"
```

To pick individual features, turn the defaults off. This builds only scoped resources, with no dependencies.

```toml
[dependencies]
bloodlust = { version = "0.6", default-features = false, features = ["linear"] }
```

No feature turns another one on. A `runtime` limit needs both `contract` and `budget`. Without `budget` it won't compile.

Features only add. When crates in one build pick different ones, Cargo can build the library once with all of them, and each crate still works.

## Example

```rust
use std::time::Instant;

use bloodlust::contract;

#[contract(effects(), no_alloc)]
fn draw(sample: u8, pixels: &mut [u8; 4]) {
    *pixels = [shade(sample), 7, 3, 255];
}

fn shade(sample: u8) -> u8 {
    sample ^ 0x55
}

#[contract(effects(clock))]
fn host_time() -> Instant {
    Instant::now()
}

#[contract(effects(), budget(allocations = 1, copies = 1))]
fn copy_frame(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

fn main() {
    let _started = host_time();
    let mut pixels = [0; 4];
    draw(2, &mut pixels);
    assert_eq!(copy_frame(&pixels), [87, 7, 3, 255]);
}
```

`cargo bloodlust check` fails if `draw` can reach a heap request on any path, or if `copy_frame` can make more than one. A call it can't follow also fails the check.

### What runs in your program

| Clause | At run time |
|---|---|
| `effects`, `no_alloc`, `budget(allocations = n)`, `no_copy`, `budget(copies = n)`, `budget(stack = n)`, `no_block`, `deterministic`, `no_panic` | Nothing. The compiled program is the same with and without them |
| `requires`, `ensures` | The conditions, on each call |
| `steps` | The charges you write yourself with `tick` |
| `no_alloc(runtime)`, `budget(..., runtime)` | A [guard](docs/performance.md) on each call |

**The clauses in the first row protect you only where `cargo bloodlust check` runs.** A normal Cargo build checks their spelling. `budget(stack = n)` and `no_panic` need `cargo bloodlust build`.

### Check each call too

Add `runtime` when the limit must also hold in builds that you don't check, or when only a running program can tell. The checker counts requests, not bytes, so a byte limit always needs it.

```rust
use bloodlust::{Counting, contract, prepare_counting};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

#[contract(effects(), no_alloc(runtime))]
fn shade(sample: u8) -> u8 {
    sample ^ 0x55
}

#[contract(effects(), budget(allocations = 4, bytes = 4096, runtime))]
fn copy_frame(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

fn main() {
    prepare_counting().expect("the counting allocator is installed");

    assert_eq!(copy_frame(&[shade(2)]), [87]);
}
```

The guard panics on return if the call went over. If you want the return value and allocation counts instead of a panic, use [`check`](examples/frame_budget.rs). [Allocators and threads](#allocators-and-threads) explains the setup.

**With `runtime`, only the guard enforces a limit above zero.** The checker reports the bound that it can prove, and a bound over the limit is a note. It still fails `no_alloc(runtime)` and limits of zero when the function itself can make a request. In a [generic function](docs/rules-and-limits.md#generic-functions-and-methods), it leaves the caller’s types to the caller, while the guard counts their requests too. Adding or removing `runtime` changes the [expectation file](docs/cli.md#expectation-file).

### Scoped resources

With `linear::run`, the closure has to return the receipt that only `finish` or `abort` produces. Dropping the handle or returning early with `?` won't compile.

```rust
use bloodlust::linear::{Abort, Outcome, Resource, run};

struct Encoder(Vec<u8>);

/// All that a scope can do with the encoder
struct Sink<'a>(&'a mut Vec<u8>);

impl Sink<'_> {
    fn write(&mut self, frame: &[u8]) -> Result<(), &'static str> {
        if frame.is_empty() {
            return Err("empty frame");
        }
        self.0.extend_from_slice(frame);
        Ok(())
    }
}

impl Resource for Encoder {
    type Output = usize;
    type Error = &'static str;
    type View<'a> = Sink<'a>;

    fn view(&mut self) -> Sink<'_> {
        Sink(&mut self.0)
    }

    fn finish(self) -> Result<usize, &'static str> {
        Ok(self.0.len())
    }

    fn abort(self) -> Result<(), &'static str> {
        Err("cannot remove the partial file")
    }
}

fn export(frames: &[&[u8]]) -> Outcome<usize, &'static str> {
    run(Encoder(Vec::new()), |mut open| {
        for frame in frames {
            if let Err(error) = open.view().write(frame) {
                return open.abort(Abort::Failed(error));
            }
        }
        open.finish()
    })
}

fn main() {
    assert_eq!(export(&[b"one", b"two"]), Outcome::Finished(Ok(6)));

    // an abort that fails keeps both errors
    let Outcome::Aborted { cause, cleanup } = export(&[b"one", b""]) else {
        panic!("an empty frame aborts the export");
    };
    assert_eq!(cause, Abort::Failed("empty frame"));
    assert_eq!(cleanup, Err("cannot remove the partial file"));
}
```

### Values that travel

A value that you store, return or send to another thread cannot stay in one scope. Put a `linear::Duty` into its struct. Every path then has to fulfil it.

```rust,ignore
pub struct Upload {
    rows: Vec<String>,
    duty: Duty,
}
```

`cargo bloodlust check` looks at the whole crate and reports each normal path that drops such a value or gives it away (`BL103`), without a contract and also in code that never runs. Without the checker, a lost value panics when it is dropped. [Values that must be finished](docs/obligations.md) has the guide.

## Static checks

Before adding contracts, use [`cargo bloodlust facts`](docs/cli.md#facts) to inspect a target. Add `--suggest` for checked proposals. To protect selected facts in CI, save a baseline and use `--against old.json --require keep.json`.

`cargo bloodlust` compares the contracts in your source against a reviewed expectation file so none can be dropped or weakened unnoticed. Generate the file once, review it, and commit it.

```sh
cargo bloodlust inventory --manifest-path Cargo.toml -p my-app --bin my-app --out expect.json
```

To try it on the repo's `frame-demo` fixture, clone the repo and run this from the root.

```sh
cargo bloodlust check --manifest-path fixtures/Cargo.toml -p frame-demo \
  --bin frame-demo --release --expect fixtures/frame-demo/expect.json \
  --json target/frame-demo-report.json
```

Omit `--json target/frame-demo-report.json` if you only need the text.

After Cargo finishes checking, it prints this and exits 0.

```text
bloodlust: package `frame-demo`, bin `frame-demo`, release profile, features []
pass crate::draw
  allocation requests on return: at most 0
  logical copies on return: at most 0
  relocations on return: at most 0
  allocation requests including unwind and unfinished calls: at most 0
  logical copies on all paths (independent of machine traffic): at most 0
  relocations on all paths: at most 0
pass crate::host_time
  allocation requests on return: at most 0
  logical copies on return: at most 0
  relocations on return: at most 0
  allocation requests including unwind and unfinished calls: at most 0
  logical copies on all paths (independent of machine traffic): at most 0
  relocations on all paths: at most 0
pass crate::copy_frame
  allocation requests on return: at most 1
  logical copies on return: at most 1
  relocations on return: at most 0
  allocation requests including unwind and unfinished calls: at most 1
  logical copies on all paths (independent of machine traffic): at most 1
  relocations on all paths: at most 0
  proven: within 1 heap request
  proven: within 1 logical copy
  copies slice via alloc::slice::[]::to_vec
    frame_demo::copy_frame at frame-demo/src/main.rs:26:5
assumes: panic-machinery, process-termination, allocator-internals
scope: contracts only. Run `cargo build` to check code generation and linking.
result: pass, all 3 contracts hold
```

### Take a service from the caller

Put a contract on a generic function or a method in an `impl`. The checker can check the definition before it knows the type of the clock.

```rust
use bloodlust::contract;

trait Clock {
    fn tick(&self) -> u64;
}

#[contract(effects())]
fn sample<C: Clock>(clock: &C) -> u64 {
    clock.tick()
}

struct Fixed(u64);
impl Clock for Fixed {
    fn tick(&self) -> u64 { self.0 }
}

assert_eq!(sample(&Fixed(42)), 42);
```

```text
pass crate::sample<C>
  note: the caller selects the operations below. The check includes callbacks and values passed to them.
  through its caller: <C as Clock>::tick
```

The generic check lists calls through bounds and their supertraits, and drops of types the caller supplies. It still checks what the function passes in, such as the closure in `items.for_each(|item| write(item))`. A concrete contract calling `sample` checks the actual clock. The [clock example](fixtures/clock-control/src/lib.rs) passes with a fixed clock and needs `effects(clock)` with the host clock.

You can also [check collection code before choosing an element type](docs/rules-and-limits.md#library-code-chosen-by-element-type). For example, `items.sort_unstable()` on `&mut [T]` with `T: Ord` can pass `effects()`. The checker follows the library's sorting methods and lists the comparison under `through its caller`.

For a generic function, `no_alloc` covers the function's own work. A `runtime` limit counts everything in the [measured body](docs/rules-and-limits.md#what-a-budget-measures), including the caller's implementations.

[Allocation limits, copy limits and step coverage](docs/counts.md#generic-calls) need evidence for the whole call. If the caller chooses how often a callback runs, the checker reports the cost as unknown. A contract on a concrete caller can establish a bound.

### Reading a call path

Say `shade` starts reading the clock with `Instant::now().elapsed()`. Stable Rust still compiles the program, because `effects()` isn't checked there. `cargo bloodlust check` exits 1. Both calls read the clock.

```text
FAIL crate::draw
  BL101: can use the undeclared service `clock`, in 2 places
    calls std::time::Instant::now at frame-demo/src/main.rs:16:17
    calls std::time::Instant::elapsed at frame-demo/src/main.rs:16:17
    help: move the call to the caller and pass its result in, or declare `clock` and update the expectation file
```

The last line of the full result counts contracts, even if one contract has several findings.

```text
result: fail, 1 of 3 contracts violated, 0 could not be decided
```

`UNKNOWN` means the checker could not decide whether the contract holds. `FAIL` means it found a violation, even if other calls are unknown. Both give exit status 1.

Each place names a call or operation in your crate. If a helper crate reads the clock, the next line shows where the checker found the read. For example, if `palette` reads the clock while `scene` paints a frame, the [renderer](fixtures/frame-renderer/src/main.rs) gets these lines.

```text
    calls scene::paint at frame-renderer/src/main.rs:35:5
      reaches std::time::Instant::now (last known call at palette/src/lib.rs:26:23)
```

The [JSON report](docs/cli.md#reading-a-call-path) gives a shortest path through each listed place. To keep the contract, move the work up to the caller and pass the result in.

- A clock read becomes a time or sample argument
- A file read becomes bytes loaded upfront, as in [`frame-renderer`](fixtures/frame-renderer/src/main.rs)
- An allocation becomes a reusable buffer from the caller, as in [Scratch memory](docs/scratch-memory.md)

Only add the service to `effects(...)` if the function is actually supposed to use it.

### Running in CI

Use [one check for several targets](docs/cli.md#several-targets) with `--workspace` or repeated `-p`, `--lib` and `--bin`. Review one expectation file for each selection and feature set. Keep entries for targets without contracts. They appear in the summary and do not count as passes. Fail CI on any non-zero status. Status 1 means a finding. Status 2 means a tool failed, the inventory differs or no contract was judged.

The two commands under [Install](#install) set up a CI runner too.

## Allocators and threads

Only `runtime` limits and `check` need this setup. The final binary wraps its existing global allocator once. Libraries shouldn't install one.

```rust,ignore
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);
static HEAP: Counting<System> = Counting::new(System);
```

Every thread that enters such a limit has to call `prepare_counting()` first, including worker threads. Without it, the call panics before the body runs.

## What a result means

| Answer | Meaning |
|---|---|
| **Type guarantee** | Safe code can't return normally from `linear::run` without calling `finish` or `abort` |
| **Static finding** | The function can reach an operation its contract excludes. A pass holds for the checked build, under the listed assumptions |
| **Runtime result** | What one call requested on one thread. It catches excess on return and doesn't prevent allocations |
| **Unknown** | The checker couldn't follow a call. Not a pass |
| **Unsupported** | The code uses a form the checker doesn't handle. Not a pass |

A pass covers only what a contract asks for. `no_block` excludes operations that are known to wait and sets no time limit. `no_panic` holds for one finished executable. `deterministic` excludes the listed sources of variation and doesn't prove equal results. A `runtime` limit notices excess after the call has used it. The checker doesn't follow async code or work that a contract hands to another thread.

Bloodlust isn't a security boundary, and it doesn't reproduce the Blood language in Rust.

## Skill for coding agents

[`skills/bloodlust`](skills/bloodlust/SKILL.md) teaches Claude Code, Codex, and other agents to design with Bloodlust, choose and repair contracts, and read the checker's results. It also covers general Rust design, performance, and testing, so it doesn't need a second skill. Every release since 0.1.2 has one. The part after `#` is the Git tag of the release.

```sh
npx skills add 'praveenperera/bloodlust#v0.6.0' --skill bloodlust --agent claude-code codex --yes
```

This writes to the current project, so you can commit it for your team. Add `--global` to install it for yourself in every project. The [`skills`](https://github.com/vercel-labs/skills) installer needs Node.js 22.20 or later.

With only Git, copy the directory. This is the project directory for Claude Code. Codex reads `.agents/skills`. Each agent also reads its directory under your home directory.

```sh
git clone --depth 1 --branch v0.6.0 https://github.com/praveenperera/bloodlust /tmp/bloodlust-skill
mkdir -p .claude/skills
cp -R /tmp/bloodlust-skill/skills/bloodlust .claude/skills/
```

When you upgrade Bloodlust, install the skill again with the tag of the new version. If you copied it, delete the old directory first.

## Work on Bloodlust

The recipes need [just](https://github.com/casey/just) and `jq`, and [`ci.yml`](.github/workflows/ci.yml) runs the same ones. Run `just check-install pin-install` to install the minimum library compiler and the checker compiler with its development files into a repo-local directory without touching `~/.rustup`.

```sh
just stable       # library, examples, and documentation
just features     # library with single features
just checker      # command, and static checks for all example consumers
just automatic    # checks that run on every `cargo check`
just skill        # version, links, and examples of the skill for agents
just downstream   # example consumers at runtime
just package      # packages as crates.io gets them, installed and used
just accept       # all of the above, plus format, lint, and Miri
just prove        # all proofs, which need Kani, Lean, and Verus
```

## More

- Examples: [`frame_budget`](examples/frame_budget.rs), [`system_allocator`](examples/system_allocator.rs), and [`scoped_encoder`](examples/scoped_encoder.rs). Run one with `cargo run --example frame_budget`
- [Command reference](docs/cli.md): options, exit status, files, and setup errors
- [Rules and limits](docs/rules-and-limits.md): every known operation, assumptions, unsupported code, troubleshooting, and licenses
- [Scratch memory](docs/scratch-memory.md): temporary space without heap allocation
- [Architecture](docs/architecture.md): how the parts work together
- [Verification](docs/verification.md): what is proven about the scratch allocator and the checker, and what is not
- [Roadmap](docs/roadmap.md): what is planned
- [Performance](docs/performance.md): measured overhead
- [Pin upgrade](docs/pin-upgrade.md): moving the checker to another compiler
- [Releasing](docs/releasing.md): publishing a new version
- [Changelog](CHANGELOG.md)

## License

[Apache-2.0](LICENSE)
