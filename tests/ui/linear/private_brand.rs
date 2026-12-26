//! The type that ties a handle to its scope cannot be named outside the library

mod support;

#[cfg(feature = "broken")]
use bloodlust::linear::Brand; //~ struct `Brand` is private
use support::encode;

fn main() {
    let _ = encode(|open| open.finish());
}
