//! Counts requests in front of the system allocator instead of mimalloc

use std::{alloc::System, error::Error};

use bl::{Counting, Limits, Run, check, contract, prepare_counting};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

#[contract(effects(), budget(allocations = 1, bytes = 64, runtime))]
fn copy(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

fn main() -> Result<(), Box<dyn Error>> {
    prepare_counting()?;

    let input = [7; 48];
    assert_eq!(copy(&input), input);

    match check(Limits::NONE, || copy(&input))? {
        Run::Exceeded { value, usage, .. } => {
            assert_eq!(value, input);
            assert_eq!((usage.requests(), usage.bytes()), (1, 48));
        }
        other => panic!("one request must go over a limit of zero, got {other:?}"),
    }

    println!("counted 1 request of 48 bytes through the system allocator");
    Ok(())
}
