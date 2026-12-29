//! The same callback can run a different number of times in each implementation

use bl::contract;

/// Chooses how often to run a supplied operation
pub trait Run {
    /// Runs the operation zero or more times
    fn run(&self, f: impl FnMut());
}

struct Once;
impl Run for Once {
    fn run(&self, mut f: impl FnMut()) {
        f();
    }
}

struct Twice;
impl Run for Twice {
    fn run(&self, mut f: impl FnMut()) {
        f();
        f();
    }
}

/// The receiver can repeat both the copy and the heap request
#[contract(effects(), steps, budget(allocations = 2, copies = 1, runtime))]
pub fn through<R: Run>(r: &R, output: &mut [u8], input: &[u8]) {
    r.run(|| {
        output.copy_from_slice(input);
        drop(std::hint::black_box(Box::new(input.len())));
    });
}

/// A known receiver runs one copy
#[contract(effects(), steps, budget(copies = 1))]
pub fn once(output: &mut [u8], input: &[u8]) {
    through(&Once, output, input);
}

/// A second copy breaks the limit
#[contract(effects(), steps, budget(copies = 1))]
pub fn twice(output: &mut [u8], input: &[u8]) {
    through(&Twice, output, input);
}

/// Merely borrowing the receiver needs no assumption about its implementation
#[contract(effects(), steps, no_copy)]
pub fn borrow<R: Run>(r: &R) -> &R {
    r
}
