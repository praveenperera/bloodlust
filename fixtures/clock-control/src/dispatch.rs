//! A service can come from a parameter, from a known implementation or from hidden dispatch

use std::time::Instant;

use bl::contract;

use super::Clock;

/// Clock with a build-time offset
pub struct Offset<C, const N: u64>(pub C);

impl<C: Clock, const N: u64> Offset<C, N> {
    /// Calls through a bound on the implementation
    #[contract(effects())]
    pub fn tick(&self) -> u64 {
        self.0.tick() + N
    }

    /// Constructs a clock without reading it
    #[contract(effects())]
    pub const fn new(clock: C) -> Self {
        Self(clock)
    }
}

impl<C, const N: u64> Clock for Offset<C, N>
where
    C: Clock,
{
    /// Exposes the same operation through the trait
    #[contract(effects())]
    fn tick(&self) -> u64 {
        self.0.tick() + N
    }
}

/// Reads a clock without naming its type
#[contract(effects())]
pub fn borrowed(clock: &impl Clock) -> u64 {
    clock.tick()
}

/// Runs one operation inside a zero budget
#[contract(effects(), no_alloc(runtime))]
pub fn invoke<F: FnOnce() -> usize>(operation: F) -> usize {
    operation()
}

/// The implementation chosen here allocates
#[contract(effects(), no_alloc(runtime))]
pub fn allocating() -> usize {
    invoke(|| *std::hint::black_box(Box::new(7)))
}

/// The callback reads a clock
#[contract(effects())]
pub fn callback() -> usize {
    invoke(|| {
        let _ = Instant::now();
        5
    })
}

/// A service with an associated clock type
pub trait Provider {
    /// Clock used by this provider
    type Source: Clock;

    /// Returns a borrowed clock
    fn clock(&self) -> &Self::Source;
}

/// Names both operations in the signature
#[contract(effects())]
pub fn associated<P: Provider>(provider: &P) -> u64
where
    P::Source: Clock,
{
    provider.clock().tick()
}

/// Leaves the bound on the associated type implicit
#[contract(effects())]
pub fn implicit<P: Provider>(provider: &P) -> u64 {
    provider.clock().tick()
}

/// Inherits the clock interface
pub trait Alarm: Clock {}

/// Inherits the clock operation from the caller's alarm
#[contract(effects())]
pub fn inherited<C: Alarm>(clock: &C) -> u64 {
    clock.tick()
}

/// A trait with an ambient default
pub trait Stamp {
    /// Returns the time on the host
    fn stamp(&self) -> Instant {
        Instant::now()
    }
}

impl<T> Stamp for Offset<T, 0> {}

/// A known blanket implementation selects the default method
#[contract(effects())]
pub fn default_method<T>(clock: &Offset<T, 0>) -> Instant {
    clock.stamp()
}

/// Drops a value of the caller's type
#[contract(effects())]
pub fn discard<T>(value: T) {
    drop(value);
}

/// Reads the host clock on drop
pub struct Timer<T>(pub T);

impl<T> Drop for Timer<T> {
    fn drop(&mut self) {
        let _ = Instant::now();
    }
}

/// The wrapper has a destructor of its own
#[contract(effects())]
pub fn wrapped<T>(value: T) {
    discard(Timer(value));
}

/// A concrete caller must pay for the destructor
#[contract(effects())]
pub fn destroy() {
    discard(Timer(1));
}

/// Reads the host clock as well as the parameter
#[contract(effects())]
pub fn bypass<C: Clock>(clock: &C) -> (u64, Instant) {
    (clock.tick(), Instant::now())
}

fn hidden() -> Instant {
    Instant::now()
}

/// Hides the extra read behind a helper
#[contract(effects())]
pub fn indirect<C: Clock>(clock: &C) -> (u64, Instant) {
    (super::sample(clock), hidden())
}

/// Sorting also uses private specialization in the standard library
#[contract(effects())]
pub fn order<T: Ord>(items: &mut [T]) {
    items.sort_unstable();
}

/// A second module with the same function name
pub mod nested {
    use super::Clock;

    /// Reads a fixed number of clocks
    #[bl::contract(effects())]
    pub fn borrowed<C: Clock, const N: usize>(clocks: &[C; N]) -> u64 {
        clocks[0].tick()
    }
}

/// Clock with an associated reading type
pub trait Measure {
    /// Difference between two readings
    type Reading: Copy + std::ops::Sub<Output = u64>;

    /// Takes one reading
    fn now(&self) -> Self::Reading;
}

/// Uses the subtraction bound on the reading
#[contract(effects())]
pub fn elapsed<M: Measure>(clock: &M, start: M::Reading) -> u64 {
    clock.now() - start
}

/// Source that chooses the type of the returned reader
pub trait Input {
    /// Opens the reader
    fn open(&self) -> impl std::io::Read;
}

/// Reads from the caller's implementation and drops the reader
#[contract(effects())]
pub fn read<I: Input>(input: &I, out: &mut [u8]) -> std::io::Result<usize> {
    std::io::Read::read(&mut input.open(), out)
}

/// Hands a clock read to the caller's iterator
#[contract(effects())]
pub fn stamp_all<I: Iterator<Item = u8>>(items: I) {
    items.for_each(|_| {
        let _ = Instant::now();
    });
}

/// Iterates without a service or a heap allocation in the callback
#[contract(effects(), no_alloc(runtime))]
pub fn sum<I: Iterator<Item = u8>>(items: I) -> u32 {
    let mut total = 0;
    items.for_each(|item| total += u32::from(item));
    total
}
