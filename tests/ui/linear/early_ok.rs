//! `Ok` is not a receipt, even while the rest of the scope is correct

mod support;

use support::encode;

fn main() {
    let empty = std::env::args().count() > 1;

    let _ = encode(|open| {
        if empty {
            #[cfg(not(feature = "broken"))]
            return open.finish();
            #[cfg(feature = "broken")]
            return Ok(()); //~ expected `Closed<'_, Encoder>`, found `Result<
        }

        open.finish()
    });
}
