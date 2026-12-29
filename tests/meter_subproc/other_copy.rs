//! Installs the allocator of one copy of the runtime and prepares both copies

use std::alloc::System;

use bloodlust::{Limits, SetupError};

#[global_allocator]
static HEAP: other_bloodlust::Counting<System> = other_bloodlust::Counting::new(System);

fn main() {
    assert_eq!(other_bloodlust::prepare_counting(), Ok(()));

    // the other copy counts in its own thread local, so this one must not trust it
    assert_eq!(bloodlust::prepare_counting(), Err(SetupError::ProbeFailed));
    assert_eq!(
        bloodlust::check(Limits::requests(9), || ()),
        Err(SetupError::Unprepared)
    );

    println!("copies are separate");
}
