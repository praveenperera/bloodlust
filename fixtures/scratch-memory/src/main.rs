//! Compare borrowing the workspace with allocating it inside the contract

use std::{alloc::System, env, hint::black_box};

use bloodlust::{Counting, Limits, Run, check, contract, prepare_counting};
use scratch_memory::{Short, count_matches};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

const WORDS: &[&[u8]] = &[b"Rust", b"dust", b"RUBY"];

#[contract(effects(), no_alloc(runtime))]
fn count_with_heap() -> Result<usize, Short> {
    // keep the allocation observable even in a release build
    let mut space = black_box(vec![0; 6]);
    count_matches(&mut space, b"Ru", WORDS)
}

fn main() {
    prepare_counting().unwrap();
    match env::args().nth(1).as_deref() {
        Some("--heap") => {
            println!("{} matches", count_with_heap().unwrap());
            return;
        }
        Some(_) => panic!("usage: scratch-memory [--heap]"),
        None => {}
    }

    let mut space = [0; 6];
    let run = check(Limits::NONE, || count_matches(&mut space, b"Ru", WORDS)).unwrap();
    let Run::Within { value, usage } = run else {
        panic!("expected zero requests, got {run:?}");
    };
    let matches = value.unwrap();
    println!(
        "{matches} matches, {} requests, {} bytes",
        usage.requests(),
        usage.bytes()
    );
}
