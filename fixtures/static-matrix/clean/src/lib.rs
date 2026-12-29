//! Contracts that hold, each next to a broken neighbor in `matrix-effects`

use std::{fs::File, ops::Add, time::Instant};

use bl::contract;
use matrix_support::Animate;

/// Animation that was given its start
pub struct Scheduled(pub Instant);

impl Animate for Scheduled {
    fn start(&self) -> Instant {
        self.0
    }
}

/// Sum without a hidden operation
pub struct Length(pub u32);

impl Add for Length {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl From<u32> for Length {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

/// Names of the standard library on functions that do nothing of the kind
pub mod time {
    /// Returns its argument
    pub fn now(value: u32) -> u32 {
        value
    }

    /// Returns the first byte
    pub fn read(bytes: &[u8]) -> u8 {
        bytes[0]
    }
}

/// Replaces the default method that reads the clock
#[contract(effects(), no_alloc(runtime))]
pub fn overridden_method(animation: &Scheduled) -> Instant {
    animation.start()
}

/// Calls a closure without effects
#[contract(effects(), no_alloc(runtime))]
pub fn invoked_closure(value: u32) -> u32 {
    let double = |value: u32| value * 2;
    double(value)
}

/// Uses an operator and a conversion without effects
#[contract(effects(), no_alloc(runtime))]
pub fn operator_and_conversion(value: u32) -> u32 {
    operator(Length(1), value)
}

fn operator(length: Length, value: u32) -> u32 {
    (length + Length::from(value)).0
}

/// Calls itself in a cycle that reaches nothing
#[contract(effects(), no_alloc(runtime))]
pub fn recursion_without_sink(value: u32) -> bool {
    is_even(value)
}

fn is_even(value: u32) -> bool {
    value == 0 || is_odd(value - 1)
}

fn is_odd(value: u32) -> bool {
    value != 0 && is_even(value - 1)
}

/// Declares the clock that it reads
#[contract(effects(clock))]
pub fn permitted_clock() -> Instant {
    Instant::now()
}

/// Declares the service of the file that it closes
#[contract(effects(fs), no_alloc(runtime))]
pub fn closed_file(file: File) {
    drop(file);
}

/// Calls functions that only sound like host operations
#[contract(effects(), no_alloc(runtime))]
pub fn harmless_names(bytes: &[u8]) -> u32 {
    time::now(3) + u32::from(time::read(bytes))
}

/// Drops a borrowed value, which runs nothing
#[contract(effects(), no_alloc(runtime))]
pub fn borrowed_parameter(values: &[u32]) -> usize {
    values.len()
}

/// Phase that the build script got from the function that [`shared_dependency`] calls
pub const BUILD_PHASE: &str = env!("BUILD_PHASE");

/// Calls a contract of a crate that the build script uses too
#[contract(effects(), no_alloc(runtime))]
pub fn shared_dependency() -> u64 {
    clock_control::fixed()
}

/// Initializes each value without a service, even on the first call
#[contract(effects(), no_alloc(runtime))]
pub fn first_use() -> u32 {
    use std::sync::{LazyLock, Once, OnceLock};
    static START: Once = Once::new();
    static VALUE: OnceLock<u32> = OnceLock::new();
    static OTHER: LazyLock<u32> = LazyLock::new(|| 2);
    thread_local! {
        static INITIAL: u32 = u32::from(3_u8);
        static FIXED: u32 = const { 4 };
    }
    START.call_once(|| {});
    VALUE.get_or_init(|| 1) + *OTHER + INITIAL.with(|x| *x) + FIXED.with(|x| *x)
}

/// Allows the caller to handle a panic payload
#[contract(effects())]
pub fn caught_sum(a: u32, b: u32) -> std::thread::Result<u32> {
    std::panic::catch_unwind(|| a.checked_add(b).unwrap())
}

/// No storage is needed for the elements or the box
#[contract(effects(), no_alloc(runtime))]
pub fn no_storage(v: &mut Vec<()>) -> Box<()> {
    v.push(());
    Box::new(())
}

/// Computes a carry and rotates a register
#[contract(effects(), no_alloc(runtime))]
pub fn rotate_sum(a: u64, b: u64) -> (u64, u8) {
    let mut sum = 0;
    let carry = core::arch::x86_64::_addcarry_u64(0, a, b, &mut sum);
    unsafe { core::arch::asm!("rol {}, 1", inout(reg) sum, options(pure, nomem)) }
    (sum, carry)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{BUILD_PHASE, Length, Scheduled, is_even, operator, time};
    use matrix_support::Animate;

    #[test]
    fn helpers_compute_what_they_claim() {
        let start = Instant::now();
        assert_eq!(Scheduled(start).start(), start);
        assert_eq!(operator(Length(1), 41), 42);
        assert_eq!([is_even(4), is_even(7)], [true, false]);
        assert_eq!(BUILD_PHASE, clock_control::fixed().to_string());
        assert_eq!(time::now(3) + u32::from(time::read(b"a")), 100);
    }
}
