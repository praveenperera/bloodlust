//! Dropping the handle leaves nothing to finish and nothing to return

mod support;

use support::encode;

fn main() {}

fn finish_after_drop() {
    let _ = encode(|open| {
        #[cfg(feature = "broken")]
        drop(open);
        open.finish() //~ use of moved value: `open`
    });
}

fn return_after_drop() {
    let _ = encode(|open| {
        #[cfg(not(feature = "broken"))]
        return open.finish();
        #[cfg(feature = "broken")]
        drop(open) //~ expected `Closed<'_, Encoder>`, found `()`
    });
}
