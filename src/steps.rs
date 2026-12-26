//! Recoverable limits on explicit units of work

#![forbid(unsafe_code)]

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    marker::PhantomData,
};

/// The request exceeded the remaining work budget
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepsExhausted;

impl Display for StepsExhausted {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("step budget exhausted")
    }
}

impl Error for StepsExhausted {}

/// A fixed budget for work such as reading a token or visiting a node
///
/// Call [`tick`](Self::tick) before the work and propagate the error. A failed
/// request spends nothing. Earlier charges and changes to your data stand
///
/// ```
/// use bloodlust::{Steps, StepsExhausted};
///
/// fn skip_spaces(input: &mut &str, steps: &mut Steps<'_>) -> Result<(), StepsExhausted> {
///     while let Some(rest) = input.strip_prefix(' ') {
///         steps.tick()?;
///         *input = rest;
///     }
///     Ok(())
/// }
///
/// let mut input = "   word";
/// assert_eq!(skip_spaces(&mut input, &mut Steps::new(2)), Err(StepsExhausted));
/// assert_eq!(input, " word");
/// skip_spaces(&mut input, &mut Steps::new(1))?;
/// assert_eq!(input, "word");
/// # Ok::<(), StepsExhausted>(())
/// ```
///
/// Give a helper `&mut Steps<'_>` so it accepts both a full budget and a
/// [lent part](Self::lend). The helper must work for any lifetime. Since
/// `Steps` is invariant in that lifetime, it cannot assign a fresh
/// `Steps<'static>` from [`new`](Self::new) to the caller's variable
///
/// A helper that takes `&mut Steps<'static>` can replace the caller's
/// budget with a fresh one because the lifetimes already match
#[derive(Debug)]
pub struct Steps<'id> {
    limit: u64,
    remaining: u64,
    // invariance prevents a fresh budget from taking the place of a loan
    scope: PhantomData<fn(&'id ()) -> &'id ()>,
}

impl Steps<'static> {
    /// Creates a fresh budget with all `limit` steps available
    pub fn new(limit: u64) -> Self {
        Self::full(limit)
    }
}

impl Steps<'_> {
    fn full(limit: u64) -> Self {
        Self {
            limit,
            remaining: limit,
            scope: PhantomData,
        }
    }

    /// Spends one step or returns [`StepsExhausted`] without changing the budget
    #[inline]
    pub fn tick(&mut self) -> Result<(), StepsExhausted> {
        self.tick_n(1)
    }

    /// Spends exactly `amount` steps or none if too few remain
    ///
    /// A request for zero always succeeds, even after exhaustion
    #[inline]
    pub fn tick_n(&mut self, amount: u64) -> Result<(), StepsExhausted> {
        self.remaining = self.remaining.checked_sub(amount).ok_or(StepsExhausted)?;
        Ok(())
    }

    /// Returns the total spent here and in all completed loans
    pub fn used(&self) -> u64 {
        self.limit - self.remaining
    }

    /// Returns the number of steps still available
    pub fn remaining(&self) -> u64 {
        self.remaining
    }

    /// Runs `body` with at most `cap` of the remaining steps
    ///
    /// The loan starts with zero used. Only what it spends is charged to this
    /// budget, including on error or unwind. Loans can nest
    ///
    /// ```
    /// use bloodlust::{Steps, StepsExhausted};
    ///
    /// let mut steps = Steps::new(10);
    /// let result = steps.lend(4, |part| {
    ///     part.tick_n(3)?;
    ///     part.tick_n(2)
    /// });
    /// assert_eq!(result, Err(StepsExhausted));
    /// assert_eq!(steps.remaining(), 7);
    /// ```
    ///
    /// Each loan has a distinct lifetime. Replacing it would lose the charge
    ///
    /// ```compile_fail
    /// use bloodlust::Steps;
    /// Steps::new(3).lend(2, |part| *part = Steps::new(100));
    /// ```
    pub fn lend<R>(&mut self, cap: u64, body: impl for<'id> FnOnce(&mut Steps<'id>) -> R) -> R {
        let mut loan = Loan {
            part: Steps::full(cap.min(self.remaining)),
            remaining: &mut self.remaining,
        };
        body(&mut loan.part)
    }
}

// the caller can forget its reference but never owns the guard
struct Loan<'a, 'id> {
    part: Steps<'id>,
    remaining: &'a mut u64,
}

impl Drop for Loan<'_, '_> {
    fn drop(&mut self) {
        // the parent stays exclusively borrowed for the whole loan
        *self.remaining -= self.part.used();
    }
}
