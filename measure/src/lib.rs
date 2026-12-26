//! Workloads and worker processes of the overhead study
//!
//! Each program in `src/bin` is one variant. They run the same workloads and differ only in the
//! global allocator and in the contracts on otherwise identical functions. The harness in
//! `src/main.rs` starts them in balanced pairs

pub mod copy;
pub mod empty;
pub mod export;
pub mod frame;
pub mod stats;
pub mod steps;
pub mod storage;
pub mod worker;

/// Produces the fixed pseudorandom sequence behind every input
///
/// This is SplitMix64, so any element can be computed without the ones before it
pub const fn noise(seed: u64, index: u64) -> u64 {
    let mut value = seed.wrapping_add(index.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}
