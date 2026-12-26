//! Ignoring the outcome or a receipt is reported as unused

#![deny(unused_must_use)]

mod support;

use support::encode;

fn main() {}

fn ignore_outcome() {
    #[cfg(not(feature = "broken"))]
    let _ = encode(|open| open.finish());
    #[cfg(feature = "broken")]
    encode(|open| open.finish()); //~ unused `Outcome` that must be used
}

fn ignore_receipt() {
    let _ = encode(|open| {
        #[cfg(not(feature = "broken"))]
        return open.finish();
        #[cfg(feature = "broken")]
        {
            open.finish(); //~ unused `Closed` that must be used
            unreachable!()
        }
    });
}
