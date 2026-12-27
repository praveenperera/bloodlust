//! One generic helper, used with a fixed clock and with the clock of the host
//!
//! [`forbidden`] and [`ambient`] break their contracts on purpose. Stable Rust accepts both, and
//! only `cargo bloodlust check` finds them

use std::time::Instant;

pub use crate::host::HostClock;
pub mod dispatch;
pub mod limits;

/// Source of a time value
pub trait Clock {
    /// Returns the current value
    fn tick(&self) -> u64;
}

/// Clock that never moves
pub struct Fixed(pub u64);

impl Clock for Fixed {
    fn tick(&self) -> u64 {
        self.0
    }
}

mod host {
    use std::time::Instant;

    use super::Clock;

    /// Clock of the host, which only this application can construct
    pub struct HostClock(Instant);

    impl HostClock {
        pub(super) fn start() -> Self {
            Self(Instant::now())
        }
    }

    impl Clock for HostClock {
        fn tick(&self) -> u64 {
            self.0.elapsed().as_secs()
        }
    }
}

/// Reads any clock
#[bl::contract(effects())]
pub fn sample<C: Clock>(clock: &C) -> u64 {
    clock.tick()
}

/// Lends the host clock for one call
pub fn with_host_clock<T>(body: impl FnOnce(&HostClock) -> T) -> T {
    body(&HostClock::start())
}

/// Holds, because this instance of [`sample`] never reaches the host
#[bl::contract(effects())]
pub fn fixed() -> u64 {
    sample(&Fixed(42))
}

/// Breaks its contract through the same helper that [`fixed`] uses
#[bl::contract(effects())]
pub fn forbidden(clock: &HostClock) -> u64 {
    sample(clock)
}

/// Holds, because it declares the clock
#[bl::contract(effects(clock))]
pub fn permitted(clock: &HostClock) -> u64 {
    sample(clock)
}

/// Breaks its contract without any adapter, which no trait bound could prevent
#[bl::contract(effects())]
pub fn ambient() -> Instant {
    Instant::now()
}
