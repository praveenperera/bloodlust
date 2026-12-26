//! A scope cannot return unit in place of its receipt

mod support;

use support::encode;

fn main() {
    let _ = encode(|open| {
        #[cfg(not(feature = "broken"))]
        return open.finish();
        #[cfg(feature = "broken")]
        () //~ expected `Closed<'_, Encoder>`, found `()`
    });
}
