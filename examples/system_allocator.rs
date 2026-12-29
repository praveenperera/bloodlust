//! Counts the requests of the standard system allocator instead of mimalloc
//!
//! Run it with `cargo run --example system_allocator`

use std::{alloc::System, error::Error};

use bloodlust::{Counting, Limits, Run, check, prepare_counting};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

fn main() -> Result<(), Box<dyn Error>> {
    prepare_counting()?;

    let words = ["draw", "copy", "export"];
    let joined = check(Limits::requests(1), || words.join(" "))?;
    let Run::Within { value, usage } = joined else {
        panic!("joining reserves the whole text at once, got {joined:?}");
    };
    assert_eq!(value, "draw copy export");
    assert_eq!((usage.requests(), usage.bytes()), (1, 16));
    println!(
        "joined {value:?} with {} request of {} bytes",
        usage.requests(),
        usage.bytes()
    );

    // freeing is neither charged nor refunded
    let freed = check(Limits::NONE, move || drop(value))?;
    let Run::Within { usage, .. } = freed else {
        panic!("freeing must not count as a request, got {freed:?}");
    };
    assert_eq!((usage.requests(), usage.bytes()), (0, 0));
    println!("freed it with {} requests", usage.requests());
    Ok(())
}
