//! `let _` is no terminal operation
//!
//! The wildcard does not move the handle, so the plain version can still finish it afterwards

mod support;

use support::encode;

fn main() {}

fn return_after_wildcard() {
    let _ = encode(|open| {
        let _ = open;
        #[cfg(not(feature = "broken"))]
        return open.finish();
        #[cfg(feature = "broken")]
        () //~ expected `Closed<'_, Encoder>`, found `()`
    });
}

fn finish_after_named_discard() {
    let _ = encode(|open| {
        #[cfg(feature = "broken")]
        let _discarded = open;
        open.finish() //~ use of moved value: `open`
    });
}
