# Limit work with Steps

Choose a unit of work, such as inspecting one item, reading one byte or
visiting one node. Pass `&mut Steps<'_>` through the call chain. Call `tick()?`
**before** the work. That way, an error leaves the next item ready for a retry.

```rust
use bloodlust::{Steps, StepsExhausted};

fn find_zero(input: &mut &[u8], steps: &mut Steps<'_>) -> Result<bool, StepsExhausted> {
    while let Some((&byte, tail)) = input.split_first() {
        steps.tick()?;
        *input = tail;
        if byte == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

let mut input: &[u8] = &[2, 1, 0, 5];
let mut steps = Steps::new(2);
assert_eq!(find_zero(&mut input, &mut steps), Err(StepsExhausted));
assert_eq!(input, [0, 5]);
assert_eq!((steps.used(), steps.remaining()), (2, 0));
assert!(find_zero(&mut input, &mut Steps::new(1))?);
assert_eq!(input, [5]);
# Ok::<(), StepsExhausted>(())
```

Run [the example](../examples/steps.rs) with `cargo run --example steps`. The
parser retries a short preview with the rest of the request budget. The search
resumes where it stopped. The tree walk retries from the root, with one budget
for both branches.

## Charges and loans

- `Steps::new(limit)` starts with a `u64` limit, including zero. The sum of
  `used()` and `remaining()` always equals that limit.
- `tick()` spends one step. `tick_n(n)` spends all `n` steps or returns
  `Err(StepsExhausted)` without spending any. Zero always succeeds.
- `steps.lend(4, |part| parse(input, part))` lets the parser spend up to four
  steps, or fewer if fewer remain. The loan starts with zero used. The parent
  cannot be used during the call. It pays exactly what the parser spent, even
  on error or panic unwinding. Loans can nest.
- A failed charge leaves earlier work in place. For a retry, keep a cursor
  or work on immutable input. An error does not undo writes to other data.

A [Scratch](scratch-memory.md) limit controls storage separately. For example,
charge a step before a fallible push. If the push fails, the step still counts.
If the tick fails and you return with `?`, the vector stays as it was.

## What the types enforce

A budget has no reset, `Clone`, `Copy` or `Default`. Its counters are private.
A loan has a unique lifetime. Safe Rust cannot substitute a new budget or a
second loan, retain the loan, or forget the guard that charges its parent.

Use `&mut Steps<'_>` in a helper's signature. The helper must accept any
budget lifetime. Rust cannot shorten the lifetime in `Steps<'static>` to
match an arbitrary one because `Steps` is invariant in that lifetime.
So the helper cannot replace its argument with a fresh budget.

With `&mut Steps<'static>`, the type matches the result of `Steps::new`.
Even a helper that only borrows the budget can then replace it.

```rust
use bloodlust::Steps;

fn replace(steps: &mut Steps<'static>) {
    *steps = Steps::new(9);
}

let mut steps = Steps::new(0);
replace(&mut steps);
assert_eq!(steps.remaining(), 9);
```

The library counts successful charges. It cannot stop a loop that ignores an
error, charges zero or skips the call. A step has no fixed duration or
instruction count. A recursive call still needs stack space.

## What a loop check must establish

1. Identify the selected Bloodlust package and the inherent methods of
   `bloodlust::steps::Steps` by definition, even through aliases. Count
   `tick` once, or `tick_n` when its amount is proven positive. Do not count
   the implementation of `tick` again. Neither `lend` nor inspecting a
   counter spends a step.
2. Credit only the path proven to have received `Ok(())` from **that call**
   on **that iteration**. For `?`, this is the `Continue` arm of
   `Try::branch` on the returned `Result`. A normal return from the call
   alone is insufficient. Discarding the result, using a previous success,
   catching an error and continuing, or unwinding cannot establish progress.
   Every cycle through loops, calls, recursion or cleanup must cross a
   successful charge. Between charges, list any library calls accepted
   because a reviewed rule bounds them by their input.
3. Trace the charged value to the caller's budget. The only public source
   of an independent budget is `Steps::new`. It is not a constant function.
   Both `new` and `lend` use the private constructor `Steps::full`. Only the
   callback argument of `lend` inherits the parent's budget. Follow the
   callback and any helpers, including their captures.
4. Track the value across moves, reborrows, assignments and calls. A new
   budget in checked code is a finding. A second argument, a static or
   thread-local store, a lazy initializer or a returned budget needs its
   own origin. A tick on another budget gives no credit to this one.
   A variable name or a matching type is insufficient.
   `mem::take` needs `Default`, but taking an `Option<Steps>`, swapping
   containers, `mem::swap`, `mem::replace` and direct writes can all change
   which budget a variable holds. Treat raw construction (for example,
   a transmute) or an unapproved replacement as untrusted. If an
   alias, pointer write, opaque call or join leaves the origin or success
   path unknown, it cannot establish a bound.

## Cost in a parser

In the example's ASCII word scan, one tick per byte added a median **0.143 ns
per byte** across 20 pairs of runs. The 95% bootstrap interval for the paired
difference was 0.082 to 0.187 ns. The median percentage increase was 51%.
For each pair, we calculated `100 × (checked time / plain time − 1)`,
then took the median of those 20 percentages.
The release build inlined the tick. The loop tested
for exhaustion, decremented a register and stored the new balance.

Each process ran 512 warm-up scans, then parsed 16,383 ASCII letters and a space 4,096
times on one core of a shared Ryzen 9 9950X with Rust 1.101.0. Both variants
returned the same word. The checked run spent exactly 67,108,864 steps.
Pair order alternated. The plain scan took a median 0.292 ns per byte
(range 0.198 to 0.391). The checked scan took 0.408 (0.307 to 0.596).
For 20 pairs of plain scans, the interval for the difference was −0.019 to
0.022 ns. These figures apply to this input and build. When a whole record
is one unit, charge once per record.

## Verify the accounting

Run `just prove-steps` with Kani 0.68.0 and CBMC 6.11.0. Ordinary builds
and tests need neither tool. The [proofs](../src/steps/proofs.rs) use the
[production code](../src/steps.rs). Each starts with a new budget or with
an arbitrary valid balance and checks one operation, including arithmetic
overflow checks. No loop or recursion bound is needed.

| Operation | Property for all `u64` inputs | Faults the proof detects |
|---|---|---|
| New budget | Nothing spent, full limit available | Start empty or report zero remaining |
| Single tick | Spend exactly one if possible, otherwise change nothing | Charge zero |
| Batch | Accept exactly the requests that fit, leave refusals unchanged | Clear the balance on failure or subtract without checking |
| Loan | Grant the smaller of the cap and the balance, charge only use on success or error | Ignore the parent limit or bill the full loan |

Any prior sequence has a total spend between zero and the limit. One batch
reaches every such balance. The same argument covers any total spent in a
loan, including nested loans. The proofs compare the charge with a wider
sum and require that used plus remaining equals the original limit.
The recipe requires all four proofs, nine reachable cases and the expected
failed checks for seven separate changes to temporary copies.

The proofs assume the compiler, standard library, verifier and Rust's
borrowing and drop rules. Kani checks the guard's arithmetic. Rust runs
that same guard on unwind. [The unwind test](../tests/steps.rs) checks a
panic in two nested loans, also under Miri. The accounting proof makes no
claim that a program chose the right unit or charged every loop.
