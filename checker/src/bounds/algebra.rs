/// Result of counting events, with evidence for repetition and missing information
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value<W, U> {
    /// Upper bound in events
    Finite(u64),
    /// A loop or recursive descent can add more events
    Repeated(W),
    /// The count does not fit in a u64
    Overflow,
    /// At least one reachable operation can hide events
    Unknown(U),
}

impl<W, U> Value<W, U> {
    /// Only a completed normal call has both the static and the guarded guarantee
    pub(super) fn guarded(self, limit: u64) -> Self {
        match self {
            Self::Finite(proven) => Self::Finite(proven.min(limit)),
            Self::Repeated(_) | Self::Overflow => Self::Finite(limit),
            Self::Unknown(reason) => Self::Unknown(reason),
        }
    }

    pub(super) fn add(self, other: Self) -> Self {
        self.combine(other, u64::checked_add)
    }

    pub(super) fn choice(self, other: Self) -> Self {
        self.combine(other, |a, b| Some(a.max(b)))
    }

    fn combine(self, other: Self, finite: impl FnOnce(u64, u64) -> Option<u64>) -> Self {
        match (self, other) {
            (Self::Unknown(reason), _) | (_, Self::Unknown(reason)) => Self::Unknown(reason),
            (Self::Repeated(cycle), _) | (_, Self::Repeated(cycle)) => Self::Repeated(cycle),
            (Self::Overflow, _) | (_, Self::Overflow) => Self::Overflow,
            (Self::Finite(a), Self::Finite(b)) => finite(a, b).map_or(Self::Overflow, Self::Finite),
        }
    }

    pub(super) fn positive(&self) -> bool {
        !matches!(self, Self::Finite(0))
    }
}

/// Internal children of a single alternative, retaining a witness link
pub(super) enum Internal<L> {
    None,
    One(L),
    Two(L),
}

impl<L> Internal<L> {
    pub fn include(self, link: L) -> Self {
        match self {
            Self::None => Self::One(link),
            Self::One(first) => Self::Two(first),
            Self::Two(_) => unreachable!("at most a callee and a continuation"),
        }
    }
}

/// Partial maximum and a link that can repeat work if the maximum is positive
pub(super) struct Component<W, U, L> {
    best: Value<W, U>,
    growth: Option<L>,
}

impl<W, U, L> Component<W, U, L> {
    pub fn new() -> Self {
        Self {
            best: Value::Finite(0),
            growth: None,
        }
    }

    pub fn include(self, context: Value<W, U>, internal: Internal<L>) -> Self {
        let growth = match internal {
            Internal::One(link) if context.positive() => Some(link),
            // the other child can finish with the maximum of the entire component
            Internal::Two(link) => Some(link),
            _ => self.growth,
        };
        Self {
            best: self.best.choice(context),
            growth,
        }
    }

    pub fn finish(self, witness: impl FnOnce(L) -> W) -> Value<W, U> {
        match (self.best, self.growth) {
            (Value::Unknown(reason), _) => Value::Unknown(reason),
            (Value::Finite(0), _) => Value::Finite(0),
            (_, Some(link)) => Value::Repeated(witness(link)),
            (best, None) => best,
        }
    }
}
