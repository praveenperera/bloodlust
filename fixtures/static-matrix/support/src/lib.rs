//! Dependency without contracts, whose functions reach the host behind harmless names

use std::{io, time::Instant};

/// Reads a file one call further down
#[inline(never)]
pub fn settings(path: &str) -> io::Result<Vec<u8>> {
    load(path)
}

fn load(path: &str) -> io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// Reads the clock one call further down
#[inline(never)]
pub fn phase() -> Instant {
    current()
}

fn current() -> Instant {
    Instant::now()
}

/// Same function under another path
pub mod prelude {
    pub use super::phase as frame_origin;
}

/// Expands to a clock read in the crate that uses it
#[macro_export]
macro_rules! stamp {
    () => {
        ::std::time::Instant::now()
    };
}

/// Trait whose default method reads the clock
pub trait Animate {
    /// Returns when the animation started
    fn start(&self) -> Instant {
        Instant::now()
    }
}
