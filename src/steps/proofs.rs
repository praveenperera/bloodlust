//! One transition from every valid balance, using the public implementation
//!
//! A prefix of any length spends some amount between zero and the limit.
//! One successful batch can reach every such state, including an empty budget.
//! The same argument applies to the total spent inside a loan

#[path = "../steps.rs"]
mod steps;

use steps::{Steps, StepsExhausted};

fn check_balance(steps: &Steps<'_>, limit: u64, spent: u128) {
    assert!(u128::from(steps.used()) == spent, "exact charge");
    assert!(steps.used() + steps.remaining() == limit, "conservation");
}

fn any_balance() -> (Steps<'static>, u64, u64) {
    let limit = kani::any();
    let spent = kani::any_where(|&n| n <= limit);
    let mut steps = Steps::new(limit);
    assert!(steps.tick_n(spent).is_ok(), "reachable prefix");
    check_balance(&steps, limit, spent.into());
    (steps, limit, spent)
}

#[kani::proof]
fn steps_new() {
    let limit = kani::any();
    let steps = Steps::new(limit);
    check_balance(&steps, limit, 0);
    kani::cover!(limit == u64::MAX, "largest budget");
}

#[kani::proof]
fn steps_tick() {
    let (mut steps, limit, spent) = any_balance();
    let result = steps.tick();
    let fits = spent < limit;
    assert!(result.is_ok() == fits, "single tick outcome");
    check_balance(&steps, limit, u128::from(spent) + u128::from(fits));
    kani::cover!(fits, "successful tick");
    kani::cover!(!fits, "refused tick");
}

#[kani::proof]
fn steps_batch() {
    let (mut steps, limit, spent) = any_balance();
    let amount: u64 = kani::any();
    let total = u128::from(spent) + u128::from(amount);
    let fits = total <= u128::from(limit);
    let result = steps.tick_n(amount);
    assert!(result.is_ok() == fits, "batch outcome");
    check_balance(&steps, limit, if fits { total } else { spent.into() });
    kani::cover!(
        amount == 0 && spent == limit,
        "empty request after exhaustion"
    );
    kani::cover!(amount != 0 && total == limit.into(), "exact fit");
    kani::cover!(total > u128::from(u64::MAX), "sum outside u64");
}

#[kani::proof]
fn steps_loan() {
    let (mut steps, limit, spent) = any_balance();
    let cap: u64 = kani::any();
    let available = limit - spent;
    let granted = if cap > available { available } else { cap };
    let charge = kani::any_where(|&n| n <= granted);
    let fail: bool = kani::any();
    let outcome = if fail { Err(StepsExhausted) } else { Ok(()) };
    let result = steps.lend(cap, |part| {
        assert!(
            part.remaining() == granted,
            "loan capped by parent and request"
        );
        check_balance(part, granted, 0);
        assert!(part.tick_n(charge).is_ok(), "loan spend");
        check_balance(part, granted, charge.into());
        outcome
    });
    assert!(result == outcome, "return callback outcome");
    check_balance(&steps, limit, u128::from(spent) + u128::from(charge));
    kani::cover!(cap > available && charge == available, "clamped loan spent");
    kani::cover!(charge < granted && !fail, "unused steps on success");
    kani::cover!(
        charge > 0 && charge < granted && fail,
        "unused steps on error"
    );
}
