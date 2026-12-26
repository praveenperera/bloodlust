//! Runs the adapter and scope cases on the system allocator

#![cfg(feature = "budget")]

use std::alloc::System;

use bloodlust::Counting;

#[path = "meter/adapter.rs"]
mod adapter;
#[path = "meter/scopes.rs"]
mod scopes;

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);
