//! Contracts next to libraries that use derives, exported macros and build scripts

use std::time::Instant;

use serde::Deserialize;
use thiserror::Error;

/// Header read from the wire
#[derive(Deserialize)]
pub struct Header {
    size: u32,
}

/// Message too large for the receiver
#[derive(Debug, Error)]
#[error("the message exceeds the limit by {0} bytes")]
pub struct TooLarge(u32);

/// Compares the header with the receiver's limit
#[bl::contract(effects(), no_alloc)]
pub fn check_size(header: &Header, limit: u32) -> Result<(), TooLarge> {
    if header.size > limit {
        Err(TooLarge(header.size - limit))
    } else {
        Ok(())
    }
}

/// Reads an undeclared clock
#[bl::contract(effects())]
pub fn received_at() -> Instant {
    Instant::now()
}
