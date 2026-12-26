# Bloodlust

Bloodlust lets a Rust function state what it may do, and then checks it.

- **Services.** `effects()` says that a function uses no files, network, standard streams, clock, environment or processes, not even through a helper
- **Allocation.** `no_alloc` and `budget(...)` limit the heap requests of a call
- **Resources.** `linear::run` lends out a resource that must be finished or aborted before the scope can return

Budgets and resources work on stable Rust. Services are only checked by a separate command, `cargo bloodlust check`, which needs one exact nightly compiler.

## Install

Bloodlust is not on crates.io. Clone this repository next to your project and use it by path.

```toml
[dependencies]
bloodlust = { path = "../bloodlust" }
mimalloc = "0.1"
```

A current stable Rust is all that the library needs. The command is optional and runs on `x86_64-unknown-linux-gnu`. It also needs [just](https://github.com/casey/just) and `jq` for the setup below. Run this in the Bloodlust repository. It keeps the nightly compiler in a private directory, apart from your own toolchains.

```sh
export BLOODLUST_PIN_HOME="$PWD/_scratch/rustup-pin"
just pin-install
RUSTUP_HOME="$BLOODLUST_PIN_HOME" cargo +nightly-2026-11-10 install --path checker --all-features --locked
```

## Five-minute example

```rust
use std::time::Instant;

use bloodlust::{Counting, contract, prepare_thread};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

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

#[contract(effects(), budget(allocations = 4, bytes = 4096))]
fn copy_frame(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

fn main() {
    prepare_thread().expect("the counting allocator is installed");

    let _started = host_time();
    let mut pixels = [0; 4];
    draw(2, &mut pixels);
    assert_eq!(copy_frame(&pixels), [87, 7, 3, 255]);
}
```

`draw` panics if it ever allocates. `copy_frame` panics after the copy if it took more than its budget. To get the value and the numbers instead of a panic, call [`check`](examples/frame_budget.rs).

### Resources that must end

The closure has to return the receipt that only `finish` and `abort` produce. Forgetting one, or leaving with `?`, does not compile.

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

## Check the services

The command compares the contracts in the source with a reviewed list, so nobody can remove or relax one unnoticed. Create the list once, review it and commit it.

```sh
cargo bloodlust inventory --manifest-path Cargo.toml -p my-app --bin my-app --out expect.json
```

This repository has a complete example. Run this in its root.

```sh
cargo bloodlust check --manifest-path fixtures/Cargo.toml -p frame-demo \
  --bin frame-demo --release --expect fixtures/frame-demo/expect.json \
  --json target/frame-demo-report.json
```

After the output of the build, it prints this and exits with status 0.

```text
bloodlust: package `frame-demo`, bin `frame-demo`, release profile, features []
pass crate::draw
pass crate::host_time
pass crate::copy_frame
  note: the allocation budget is only checked when the code runs
assumes: panic-machinery, allocator-internals, meter-instrumentation
result: pass, all 3 contracts hold
```

## Read a call path

Suppose that `shade` starts to read the clock. Stable Rust still builds the program. The check exits with status 1.

```text
FAIL crate::draw
  BL101: can use the undeclared service `clock`, in 1 place
    crate::draw
      calls frame_demo::shade at frame-demo/src/main.rs:13:17
      calls std::time::Instant::now at frame-demo/src/main.rs:20:20
      reaches std::time::Instant::now in generated code [clock::instant-now]
    help: move the call to the caller and pass its result in, or declare `clock` and update the expectation file
```

Read it from the contract down to the operation. The last line with a file of your own is the place to change. Then do the work before the frame and pass the result in.

- A clock read becomes a time or sample argument
- A file read becomes bytes that were loaded earlier, as in [`frame-renderer`](fixtures/frame-renderer/src/main.rs)
- An allocation becomes a buffer that the caller reuses

Declare the service only when the function is really meant to use it.

## Allocators and threads

The final executable wraps the allocator that it already uses, exactly once. A library never installs one.

```rust,ignore
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);
static HEAP: Counting<System> = Counting::new(System);
```

Every thread that enters a budget calls `prepare_thread()` first, including each worker. Without it, the call panics before the body runs. Code that uses only `effects(...)` or `linear` needs neither.

## Use it in CI

Run `cargo bloodlust check` for every target and feature set that has contracts, with its own expectation file. Treat every status except 0 as a failure. Status 1 is a finding, status 2 means that nothing was judged.

[`ci.yml`](.github/workflows/ci.yml) shows how to install the compiler and run the checks. It calls the same recipes as local work.

```sh
just stable       # library, examples and documentation
just checker      # command, and the static check of all example consumers
just downstream   # example consumers at run time
just accept       # everything, including format, lint and Miri
```

## What a result means

| Answer | Meaning |
|---|---|
| **Type guarantee** | Safe code cannot leave `linear::run` normally without a finish or an abort |
| **Static finding** | The function can reach an operation that its contract excludes. A pass holds for the build that was checked, under listed assumptions |
| **Runtime result** | What one call requested on one thread. It notices excess afterwards and prevents nothing |
| **Unknown** | The checker could not follow a call. This is not a pass |
| **Unsupported** | The code uses a form that the checker does not handle. This is not a pass |

Bloodlust does not show that a function is deterministic, free of panics, free of blocking or isolated from other threads. It is not a security boundary, and it does not reproduce the Blood language in Rust.

## More

- Examples: [`frame_budget`](examples/frame_budget.rs), [`system_allocator`](examples/system_allocator.rs) and [`scoped_encoder`](examples/scoped_encoder.rs). Run one with `cargo run --example frame_budget`
- [Command reference](docs/cli.md): options, exit status, files and setup errors
- [Rules and limits](docs/rules-and-limits.md): every known operation, assumptions, unsupported code, troubleshooting and licenses
- [Architecture](docs/architecture.md): how the parts work together
- [Performance](docs/performance.md): measured overhead
- [Pin upgrade](docs/pin-upgrade.md): moving the checker to another compiler
