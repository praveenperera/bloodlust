//! Byte transformations with a positive, a zero and a measured budget

use bl::{Limits, Run, SetupError, check, contract};

/// Limits of [`copy_bytes`], for callers that need a result instead of a panic
pub const COPY_LIMITS: Limits = Limits::both(4, 4096);

/// Copies the input, and panics when that takes more than its budget
#[contract(effects(), budget(allocations = 4, bytes = 4096, runtime))]
pub fn copy_bytes(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

/// Copies the input, and returns the copy even when that takes more than [`COPY_LIMITS`]
///
/// # Errors
///
/// Fails without copying when the thread is not prepared
pub fn try_copy_bytes(input: &[u8]) -> Result<Run<Vec<u8>>, SetupError> {
    check(COPY_LIMITS, || input.to_vec())
}

/// Inverts the input into storage of the caller, and returns how many bytes fit
#[contract(effects(), no_alloc(runtime))]
pub fn invert_into(input: &[u8], output: &mut [u8]) -> usize {
    let mut written = 0;
    for (target, source) in output.iter_mut().zip(input) {
        *target = !source;
        written += 1;
    }

    written
}

/// Measures the heap use of a dependency that has no contract
///
/// # Errors
///
/// Fails without calling the dependency when the thread is not prepared
pub fn measured_histogram(limits: Limits, input: &[u8]) -> Result<Run<Vec<u32>>, SetupError> {
    check(limits, || transform_dep::histogram(input))
}
