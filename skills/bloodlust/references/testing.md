# Testing

The checker covers services, heap requests, copies, charged work, waiting, panics, stack use, listed sources of variation and the end of a resource, each only where a contract or a `Duty` asks for it. `requires` and `ensures` check conditions on the calls that run. None of this says that a result is right for every input, that code can't race, or that a loop ends. Tests have to cover that.

## Test behavior

- Start with the failure that would hurt. For a bug, write the test that shows it before you fix it, with the same features and target
- Test visible behavior through the public API, and a private rule with a unit test. Skip tests of trivial wiring
- Assert an exact result that doesn't come from the code under test
- Cover the empty input, one item, the largest accepted input, one more than that, and malformed input
- Cover errors too. Assert the variant, and what the operation left behind. A writer that fails halfway finds more than one that always works
- Pass in the time and other services, so a test needs no sleep. For threads, force the order with a channel or a barrier
- In async tests, use Tokio's paused clock for timeouts and retries. Cancel at each wait, then assert which tasks still run and what was written
- For a lock-free structure or a protocol between threads, let Loom or Shuttle try many orders. Turmoil does the same kind of work for network faults. None of them shows that every order is safe in the whole program
- Compare an optimized function with a simple, slow one on many generated inputs. Use fuzzing or property tests for parsers
- Check that the test ran. A filter that matches nothing also succeeds

## Test both sides of a limit

A limit needs a test that just fits and one that just doesn't. This holds for `Steps`, for `Scratch`, and for a type that refuses large input. For a heap budget, see [Measure, then choose a limit](contracts.md#measure-then-choose-a-limit).

```rust
use bloodlust::{Steps, StepsExhausted, contract};

/// Moves `input` behind the first zero, for one step per byte
///
/// After an error, `input` starts at the first byte that was not examined
#[contract(effects(), steps)]
fn skip_zero(input: &mut &[u8], steps: &mut Steps<'_>) -> Result<bool, StepsExhausted> {
    while let Some((&byte, rest)) = input.split_first() {
        steps.tick()?;
        *input = rest;
        if byte == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn main() {
    let bytes: &[u8] = &[7, 0, 5];

    let mut input = bytes;
    assert_eq!(skip_zero(&mut input, &mut Steps::new(2)), Ok(true));
    assert_eq!(input, [5]);

    // one step less stops before the zero, and a new budget continues there
    let mut input = bytes;
    let stopped = skip_zero(&mut input, &mut Steps::new(1));
    assert_eq!(stopped, Err(StepsExhausted));
    assert_eq!(input, [0, 5]);
    assert_eq!(skip_zero(&mut input, &mut Steps::new(1)), Ok(true));
    assert_eq!(input, [5]);
}
```

Charge before you change anything, so an error leaves a state that the caller can continue from. Take `&mut Steps<'_>` from the caller, and create the budget where the request enters the program. A step has no fixed duration, so this limits work and not time.

## Unsafe code

- Keep it out unless safe code can't do the job, or is [measured](performance.md#measure-a-claim) to be too slow
- Put it in a small module behind a safe API. In a `SAFETY` comment, say how each precondition of the operation is met
- Run its tests under Miri, including growth, failure, a panic in the caller's code and cleanup. Miri needs a nightly toolchain and judges only the paths that a test runs
- The checker relies on the promises of unsafe code. A pass doesn't confirm them

## Proofs

Most code needs none. Consider one where a missed case is expensive and tests can't cover the inputs, such as offsets, limits, money and state changes.

- Kani checks all inputs within the bounds that you set. Use it for small functions without I/O, and report the bounds
- Verus and similar tools can prove a rule for any number of steps. They need written conditions and more upkeep
- Prove the function that ships, not a copy. State the expected result in another way than the code does, such as a sum in `u128` for a check in `u64`
- Keep these tools out of the ordinary build. Break the code once on purpose, and see the proof fail

## Before you finish

- Run the formatter, Clippy, the affected tests and then the whole suite, with the commands of the project
- Run [`cargo bloodlust check`](checking.md) when the change touches a contract or code that one reaches
- Read the diff for a weaker type, a lost error, a changed contract and a raised limit
- Report what you ran and what you couldn't. Without the checker, say that `effects(...)` is declared and unchecked
