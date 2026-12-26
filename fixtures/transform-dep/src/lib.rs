//! Dependency that knows nothing about budgets

/// Counts each byte value, in one table on the heap
#[inline(never)]
pub fn histogram(input: &[u8]) -> Vec<u32> {
    let mut counts = vec![0; 256];
    for byte in input {
        counts[usize::from(*byte)] += 1;
    }

    counts
}
