//! Counts distinct sensor IDs common to two batches without requesting heap storage
//!
//! Run with `cargo run --example scratch_intersection`

use std::{error::Error, mem::MaybeUninit};

use bloodlust::{Counting, Scratch, ScratchFull, ScratchVecExt, contract, prepare_counting};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

#[contract(effects(), no_alloc(runtime))]
fn intersection(scratch: &Scratch<'_>, left: &[u8], right: &[u8]) -> Result<usize, ScratchFull> {
    let mut matches = Vec::new_in(scratch);
    for &id in left {
        if right.contains(&id) && !matches.contains(&id) {
            matches.try_push(id)?;
        }
    }
    Ok(matches.len())
}

fn main() -> Result<(), Box<dyn Error>> {
    prepare_counting()?;
    let mut bytes = [MaybeUninit::uninit(); 8];
    let scratch = Scratch::new(&mut bytes);
    let left = [1, 2, 3, 2, 7];
    let right = [2, 7, 3, 8];

    let small = scratch.scope_with_limit(2)?;
    assert_eq!(intersection(&small, &left, &right), Err(ScratchFull));
    drop(small);

    let count = intersection(&scratch, &left, &right)?;
    assert_eq!((count, scratch.peak()), (3, 3));
    println!(
        "{count} shared sensor IDs, peak scratch use of {} bytes",
        scratch.peak()
    );
    Ok(())
}
