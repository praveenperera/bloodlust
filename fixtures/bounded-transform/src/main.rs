//! Copies the requested number of bytes under a fixed budget

use std::{env, error::Error};

use bl::{Counting, prepare_counting};
use bounded_transform::copy_bytes;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

fn main() -> Result<(), Box<dyn Error>> {
    prepare_counting()?;

    let length = env::args().nth(1).map_or(Ok(16), |text| text.parse())?;
    let input = vec![7; length];
    let copy = copy_bytes(&input);
    assert_eq!(copy, input);

    println!("copied {length} bytes");
    Ok(())
}
