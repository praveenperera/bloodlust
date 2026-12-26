//! Variant on the allocator of the operating system, without a wrapper and without contracts

use std::alloc::System;

use bloodlust_measure::{
    storage,
    worker::{Accounting, serve},
};
use color_eyre::eyre::Result;

#[global_allocator]
static HEAP: System = System;

fn main() -> Result<()> {
    serve(Accounting::Absent, &storage::tasks())
}
