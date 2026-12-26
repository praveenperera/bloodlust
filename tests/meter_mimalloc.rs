//! Runs the scope cases on mimalloc

use bloodlust::Counting;
use mimalloc::MiMalloc;

#[path = "meter/scopes.rs"]
mod scopes;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);
