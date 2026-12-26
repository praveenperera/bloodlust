//! Rust accepts a scope that never returns, because the guarantee covers normal returns only
//!
//! One path that can return normally is enough to need a receipt again

mod support;

use core::mem::forget;
use std::process::exit;
use support::encode;

fn main() {}

fn panic_instead_of_returning() {
    let _ = encode(|_open| panic!("no receipt"));
}

fn exit_after_drop() {
    let _ = encode(|open| {
        drop(open);
        exit(1)
    });
}

fn loop_after_forget() {
    let _ = encode(|open| {
        forget(open);
        loop {}
    });
}

fn panic_on_some_paths(ready: bool) {
    let _ = encode(|open| {
        drop(open);
        match ready {
            false => panic!("no receipt"),
            #[cfg(not(feature = "broken"))]
            true => exit(1),
            #[cfg(feature = "broken")]
            true => (), //~ expected `Closed<'_, Encoder>`, found `()`
        }
    });
}
