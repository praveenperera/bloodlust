//! Forgetting the handle is legal Rust but yields no receipt

mod support;

use core::mem::forget;
use support::encode;

fn main() {}

fn finish_after_forget() {
    let _ = encode(|open| {
        forget(String::new());
        #[cfg(feature = "broken")]
        forget(open);
        open.finish() //~ use of moved value: `open`
    });
}

fn return_after_forget() {
    let _ = encode(|open| {
        #[cfg(not(feature = "broken"))]
        return open.finish();
        #[cfg(feature = "broken")]
        forget(open) //~ expected `Closed<'_, Encoder>`, found `()`
    });
}
