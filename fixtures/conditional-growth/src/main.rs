//! Appends to a full buffer, which only allocates when there is something to append

use std::{env, error::Error};

use bl::{Counting, contract, prepare_counting};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

/// Breaks its contract only for some inputs, while the static check covers all of them
#[contract(effects(), no_alloc(runtime))]
fn append(output: &mut Vec<u8>, input: &[u8]) {
    for byte in input {
        output.push(*byte);
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    prepare_counting()?;

    let input = env::args().nth(1).unwrap_or_default().into_bytes();
    // no spare capacity, so the first appended byte has to grow it
    let mut output = Vec::new();
    append(&mut output, &input);
    assert_eq!(output, input);

    println!("appended {} bytes", output.len());
    Ok(())
}
